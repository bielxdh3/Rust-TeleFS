//! Importing a local file into a drive folder and exporting a drive file to one, over the
//! Telegram storage with the fake transport.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use telefs_android_bridge::error::{BridgeError, ErrorCode};
use telefs_android_bridge::facade::Drive;
use telefs_android_bridge::ffi;
use telefs_android_bridge::runtime::Cancellation;
use telefs_android_bridge::transfer::Progress;
use telefs_core::catalog::{NodeId, ROOT_ID};
use telefs_core::volume::{ImportOptions, Volume, VolumeConfig};
use telefs_telegram::error::TgError;
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use telefs_telegram::testing::FakeTransport;
use tokio_util::sync::CancellationToken;

type Storage = TelegramStorage<FakeTransport>;

/// Larger than one read of the drive, so a copy takes several steps.
const BIG: usize = (5 << 20) / 2;

struct Fx {
    dir: tempfile::TempDir,
    fake: Arc<FakeTransport>,
    volume: Volume<Storage>,
    storage: Arc<Storage>,
    drive: Arc<Drive<Storage>>,
    folder: NodeId,
}

fn config() -> VolumeConfig {
    VolumeConfig {
        part_size: 1 << 19,
        block_size: 1 << 16,
        disk_free_reserve_percent: 0,
        ..VolumeConfig::default()
    }
}

fn fx() -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let channel = fake.seed_channel("vol", "telefs-volume:1:bridge").channel;
    let storage = TelegramStorage::new(
        fake.clone(),
        channel,
        StorageConfig::default(),
        CancellationToken::new(),
    );
    let storage = Arc::new(storage);
    let volume = Volume::open(&dir.path().join("vol"), storage.clone(), config()).unwrap();
    let drive = Drive::new(volume.clone());
    let folder = drive.mkdir(ROOT_ID, "in").unwrap().id;
    Fx {
        dir,
        fake,
        volume,
        storage,
        drive: Arc::new(drive),
        folder,
    }
}

impl Fx {
    fn local(&self, name: &str, data: &[u8]) -> PathBuf {
        let path = self.dir.path().join(name);
        std::fs::write(&path, data).unwrap();
        path
    }

    /// An empty folder to export into.
    fn out(&self) -> PathBuf {
        let path = self.dir.path().join("out");
        std::fs::create_dir(&path).unwrap();
        path
    }

    fn names(&self) -> Vec<String> {
        let page = self.drive.list_children(self.folder, 0, 100).unwrap();
        page.into_iter().map(|n| n.name).collect()
    }

    async fn import(&self, source: &Path, name: &str) -> Result<NodeId, BridgeError> {
        let source = File::open(source).unwrap();
        let node = self
            .drive
            .import_file(source, self.folder, name, quiet(), &Cancellation::new())
            .await?;
        Ok(node.id)
    }

    /// A drive file of `data` that is only on the remote.
    async fn remote_file(&self, data: &[u8]) -> NodeId {
        let id = self.import(&self.local("src", data), "f").await.unwrap();
        self.volume.clear_read_cache().unwrap();
        id
    }
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 % 251) as u8).collect()
}

fn quiet() -> Progress {
    Arc::new(|_, _| {})
}

type Seen = Arc<Mutex<Vec<(u64, u64)>>>;

fn recording() -> (Seen, Progress) {
    let seen = Seen::default();
    let into = seen.clone();
    (
        seen,
        Arc::new(move |done, total| into.lock().unwrap().push((done, total))),
    )
}

fn assert_steps_to(seen: &Seen, total: usize) {
    let seen = seen.lock().unwrap();
    assert!(seen.len() > 1, "progress came in steps: {seen:?}");
    assert!(seen.windows(2).all(|w| w[0].0 < w[1].0), "{seen:?}");
    assert!(seen.iter().all(|s| s.1 == total as u64), "{seen:?}");
    assert_eq!(seen.last().unwrap().0, total as u64);
}

fn code<T>(result: Result<T, BridgeError>) -> ErrorCode {
    match result {
        Ok(_) => panic!("expected an error"),
        Err(error) => error.code,
    }
}

fn files_in(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect()
}

fn refused() -> TgError {
    TgError::rpc(400, "MEDIA_INVALID", None)
}

#[tokio::test]
async fn an_imported_file_lands_in_the_folder_and_reads_back() {
    let fx = fx();
    let data = pattern(BIG);
    let source = File::open(fx.local("movie", &data)).unwrap();
    let (seen, progress) = recording();
    let node = fx
        .drive
        .import_file(
            source,
            fx.folder,
            "movie.bin",
            progress,
            &Cancellation::new(),
        )
        .await
        .unwrap();

    assert_eq!((node.parent, node.size), (Some(fx.folder), BIG as u64));
    assert_eq!(fx.names(), ["movie.bin"]);
    assert_steps_to(&seen, BIG);
    fx.volume.clear_read_cache().unwrap();
    let out = fx.out().join("copy");
    fx.drive
        .export_path(node.id, &out, quiet(), &Cancellation::new())
        .await
        .unwrap();
    assert!(std::fs::read(out).unwrap() == data);
}

#[tokio::test]
async fn an_import_never_replaces_a_file() {
    let fx = fx();
    let first = fx.import(&fx.local("a", b"first"), "n").await.unwrap();
    assert_eq!(
        code(fx.import(&fx.local("b", b"second!"), "n").await),
        ErrorCode::AlreadyExists
    );
    assert_eq!(fx.drive.stat(first).unwrap().size, 5);
    assert_eq!(
        code(fx.import(&fx.local("c", b"x"), "a/b").await),
        ErrorCode::InvalidName
    );
}

#[tokio::test]
async fn a_failed_import_leaves_no_file() {
    let fx = fx();
    fx.fake.fail_next("send_document", 100, refused());
    let source = fx.local("a", &pattern(BIG));
    assert!(fx.import(&source, "n").await.is_err());
    assert!(fx.names().is_empty());
    assert!(fx.drive.uploads(0).unwrap().is_empty());
}

#[tokio::test]
async fn a_cancelled_import_leaves_no_file() {
    let fx = fx();
    let source = File::open(fx.local("a", &pattern(BIG))).unwrap();
    let (reached, release) = fx.fake.pause_next_call("send_document");
    let cancel = Cancellation::new();
    let (drive, folder, token) = (fx.drive.clone(), fx.folder, cancel.clone());
    let mut task = tokio::spawn(async move {
        drive
            .import_file(source, folder, "n", quiet(), &token)
            .await
    });
    tokio::select! {
        () = reached.notified() => {}
        ended = &mut task => panic!("ended before sending: {ended:?}"),
    }
    cancel.cancel();
    assert_eq!(code(task.await.unwrap()), ErrorCode::Cancelled);
    release.notify_one();
    assert!(fx.names().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn a_pipe_cannot_be_imported_and_leaves_no_file() {
    let fx = fx();
    let (reader, _writer) = std::io::pipe().unwrap();
    let source = File::from(std::os::fd::OwnedFd::from(reader));
    let result = fx
        .drive
        .import_file(source, fx.folder, "n", quiet(), &Cancellation::new())
        .await;
    assert_eq!(code(result), ErrorCode::NeedsStaging);
    assert!(fx.names().is_empty());
}

#[tokio::test]
async fn an_export_to_a_file_reports_progress_and_cuts_what_was_there() {
    let fx = fx();
    let data = pattern(BIG);
    let id = fx.remote_file(&data).await;
    // A document the picker did not truncate: longer than what goes into it.
    let out = fx.local("doc", &vec![7; BIG + 100]);
    let dest = File::options().write(true).open(&out).unwrap();
    let (seen, progress) = recording();
    fx.drive
        .export_file(id, dest, progress, &Cancellation::new())
        .await
        .unwrap();
    assert!(std::fs::read(out).unwrap() == data);
    assert_steps_to(&seen, BIG);
}

#[tokio::test]
async fn a_cancelled_export_leaves_the_file_empty_and_no_file_by_path() {
    let fx = fx();
    let id = fx.remote_file(&pattern(BIG)).await;
    let out = fx.out();
    for by_path in [false, true] {
        // Cancelled by the first step, so something was already written.
        let cancel = Cancellation::new();
        let token = cancel.clone();
        let progress: Progress = Arc::new(move |_, _| token.cancel());
        let path = out.join("copy");
        let result = if by_path {
            fx.drive.export_path(id, &path, progress, &cancel).await
        } else {
            let dest = File::create(&path).unwrap();
            fx.drive.export_file(id, dest, progress, &cancel).await
        };
        assert_eq!(code(result), ErrorCode::Cancelled);
        if by_path {
            assert!(files_in(&out).is_empty(), "{:?}", files_in(&out));
        } else {
            assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
            std::fs::remove_file(path).unwrap();
        }
    }
}

#[tokio::test]
async fn a_failed_export_leaves_no_file() {
    let fx = fx();
    let id = fx.remote_file(&pattern(BIG)).await;
    fx.fake.fail_next("get_file", 1000, refused());
    let out = fx.out();
    let result = fx
        .drive
        .export_path(id, &out.join("copy"), quiet(), &Cancellation::new())
        .await;
    assert!(result.is_err());
    assert!(files_in(&out).is_empty(), "{:?}", files_in(&out));
}

#[tokio::test]
async fn an_export_by_path_does_not_overwrite_and_a_folder_is_not_a_file() {
    let fx = fx();
    let id = fx.import(&fx.local("a", b"new"), "n").await.unwrap();
    let kept = fx.local("kept", b"old");
    let cancel = Cancellation::new();
    assert_eq!(
        code(fx.drive.export_path(id, &kept, quiet(), &cancel).await),
        ErrorCode::AlreadyExists
    );
    assert_eq!(std::fs::read(&kept).unwrap(), b"old");
    let out = fx.out();
    let folder = fx
        .drive
        .export_path(fx.folder, &out.join("copy"), quiet(), &cancel)
        .await;
    assert_eq!(code(folder), ErrorCode::IsADirectory);
    assert!(files_in(&out).is_empty());
}

struct Quiet;

impl ffi::TransferProgress for Quiet {
    fn on_progress(&self, _done: u64, _total: u64) {}
}

fn failure<T>(result: Result<T, ffi::BridgeError>) -> String {
    match result {
        Ok(_) => panic!("expected an error"),
        Err(ffi::BridgeError::Failed { code, .. }) => code,
    }
}

#[tokio::test]
async fn the_app_imports_and_exports_by_path_and_a_bad_descriptor_is_refused() {
    let fx = fx();
    let source = fx.local("a", b"hello");
    let out = fx.out().join("copy");
    let drive = ffi::Drive::wrap(Drive::new(fx.volume.clone()));
    let path = |p: &Path| ffi::LocalFile::Path {
        path: p.to_str().unwrap().to_owned(),
    };
    let node = drive
        .import_file(
            path(&source),
            fx.folder,
            "n".to_owned(),
            Arc::new(Quiet),
            ffi::Cancellation::new(),
        )
        .await
        .unwrap();
    drive
        .export_file(
            node.id,
            path(&out),
            Arc::new(Quiet),
            ffi::Cancellation::new(),
        )
        .await
        .unwrap();
    assert_eq!(std::fs::read(out).unwrap(), b"hello");

    let bad = drive
        .export_file(
            node.id,
            ffi::LocalFile::Descriptor { fd: -1 },
            Arc::new(Quiet),
            ffi::Cancellation::new(),
        )
        .await;
    assert_eq!(failure(bad), "bad_handle");
}

/// An import of `BIG` bytes as `n`, stopped inside its first send.
async fn held_import(fx: &Fx) -> tokio::task::JoinHandle<Result<(), BridgeError>> {
    let source = File::open(fx.local("held", &pattern(BIG))).unwrap();
    let (reached, _release) = fx.fake.pause_next_call("send_document");
    let (drive, folder) = (fx.drive.clone(), fx.folder);
    let mut task = tokio::spawn(async move {
        drive
            .import_file(source, folder, "n", quiet(), &Cancellation::new())
            .await
            .map(drop)
    });
    tokio::select! {
        () = reached.notified() => {}
        ended = &mut task => panic!("ended before sending: {ended:?}"),
    }
    task
}

/// Fails the test instead of hanging it.
async fn ends<T>(what: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(20), what)
        .await
        .expect("the call never returned")
}

#[tokio::test]
async fn an_import_killed_with_the_process_is_gone_on_reopen_and_can_be_retried() {
    let fx = fx();
    let source = fx.local("a", &pattern(BIG));
    let (reached, _release) = fx.fake.pause_next_call("send_document");
    let (volume, folder, file) = (fx.volume.clone(), fx.folder, File::open(&source).unwrap());
    let task = tokio::spawn(async move {
        volume
            .import_open(file, folder, "n", &ImportOptions::default())
            .await
    });
    reached.notified().await;
    task.abort(); // the process goes away mid-part, so nothing cleans up
    let _ = task.await;
    let Fx {
        dir,
        volume,
        storage,
        drive,
        folder,
        ..
    } = fx;
    drop((volume, drive));

    let volume = Volume::open(&dir.path().join("vol"), storage, config()).unwrap();
    assert!(volume.list_id(folder).unwrap().is_empty());
    volume
        .import_open(
            File::open(&source).unwrap(),
            folder,
            "n",
            &ImportOptions::default(),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn a_file_that_is_still_being_imported_cannot_be_exported() {
    let fx = fx();
    let task = held_import(&fx).await;
    let id = fx.drive.list_children(fx.folder, 0, 10).unwrap()[0].id;
    let cancel = Cancellation::new();

    let document = fx.local("doc", b"old");
    let dest = File::options().write(true).open(&document).unwrap();
    let result = fx.drive.export_file(id, dest, quiet(), &cancel).await;
    assert_eq!(result.map_err(|e| e.code.as_str()), Err("incomplete"));
    assert_eq!(std::fs::read(document).unwrap(), b"old");

    let out = fx.out();
    let result = fx
        .drive
        .export_path(id, &out.join("copy"), quiet(), &cancel)
        .await;
    assert_eq!(result.map_err(|e| e.code.as_str()), Err("incomplete"));
    assert!(files_in(&out).is_empty(), "{:?}", files_in(&out));
    task.abort();
}

#[tokio::test]
async fn a_file_created_during_the_download_is_not_overwritten() {
    let fx = fx();
    let id = fx.remote_file(&pattern(BIG)).await;
    let out = fx.out();
    let path = out.join("copy");
    let theirs = path.clone();
    let progress: Progress = Arc::new(move |_, _| std::fs::write(&theirs, b"theirs").unwrap());
    let result = fx
        .drive
        .export_path(id, &path, progress, &Cancellation::new())
        .await;
    assert_eq!(code(result), ErrorCode::AlreadyExists);
    assert_eq!(std::fs::read(&path).unwrap(), b"theirs");
    assert_eq!(files_in(&out), ["copy"]);
}

#[tokio::test]
async fn a_progress_callback_that_panics_does_not_leave_a_copy_half_done() {
    let fx = fx();
    let data = pattern(BIG);
    let broken: Progress = Arc::new(|_, _| panic!("the app's callback failed"));
    let source = File::open(fx.local("a", &data)).unwrap();
    let node = fx
        .drive
        .import_file(source, fx.folder, "n", broken.clone(), &Cancellation::new())
        .await
        .unwrap();
    fx.volume.clear_read_cache().unwrap();
    let out = fx.out();
    fx.drive
        .export_path(node.id, &out.join("copy"), broken, &Cancellation::new())
        .await
        .unwrap();
    assert_eq!(files_in(&out), ["copy"]);
    assert!(std::fs::read(out.join("copy")).unwrap() == data);
}

#[tokio::test]
async fn an_export_by_path_removes_what_a_killed_one_left() {
    let fx = fx();
    let id = fx.remote_file(b"data").await;
    let out = fx.out();
    // Left by a process that was killed, one of them under the same process id as this one.
    for name in [
        format!(".telefs-{}-0.part", std::process::id()),
        ".telefs-999-3.part".to_owned(),
    ] {
        std::fs::write(out.join(name), b"half").unwrap();
    }
    std::fs::write(out.join("mine.part"), b"keep").unwrap();
    fx.drive
        .export_path(id, &out.join("copy"), quiet(), &Cancellation::new())
        .await
        .unwrap();
    let mut left = files_in(&out);
    left.sort();
    assert_eq!(left, ["copy", "mine.part"]);
}

#[tokio::test]
async fn deleting_a_file_stops_its_import() {
    let fx = fx();
    let task = held_import(&fx).await;
    let id = fx.drive.list_children(fx.folder, 0, 10).unwrap()[0].id;
    fx.drive.delete(id).unwrap();
    // The send is never released: only the delete can end it.
    assert_eq!(code(ends(task).await.unwrap()), ErrorCode::NotFound);
    assert!(fx.names().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn a_cancel_ends_an_export_into_a_pipe_nobody_reads() {
    use std::io::Read;
    let fx = fx();
    let id = fx.remote_file(&pattern(BIG)).await;
    let (mut reader, writer) = std::io::pipe().unwrap();
    let dest = File::from(std::os::fd::OwnedFd::from(writer));
    let cancel = Cancellation::new();
    let (drive, token) = (fx.drive.clone(), cancel.clone());
    let task = tokio::spawn(async move { drive.export_file(id, dest, quiet(), &token).await });
    // The first byte shows the copy is writing; far more than the pipe holds is still to come.
    let mut reader = tokio::task::spawn_blocking(move || {
        reader.read_exact(&mut [0]).unwrap();
        reader
    })
    .await
    .unwrap();
    cancel.cancel();
    assert_eq!(code(ends(task).await.unwrap()), ErrorCode::Cancelled);
    // The descriptor was closed: the pipe ends with only what it already held.
    let mut held = Vec::new();
    reader.read_to_end(&mut held).unwrap();
    assert!(held.len() < 1 << 19, "{}", held.len());
}

#[tokio::test]
async fn an_export_removes_only_the_dead_copies_it_can_prove_are_its_own() {
    let fx = fx();
    let id = fx.remote_file(b"content").await;
    let out = fx.out();
    // Someone else's file, and a copy another process is still writing.
    std::fs::write(out.join(".telefs-notes.part"), b"keep").unwrap();
    std::fs::write(out.join(".telefs-999-4.part"), b"half").unwrap();
    let writer = std::fs::File::open(out.join(".telefs-999-4.part")).unwrap();
    // The mark of a live writer: a lock on unix, the open handle itself on Windows.
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: `flock` only acts on a descriptor `writer` keeps open.
        assert_eq!(unsafe { libc::flock(writer.as_raw_fd(), libc::LOCK_EX) }, 0);
    }
    fx.drive
        .export_path(id, &out.join("copy"), quiet(), &Cancellation::new())
        .await
        .unwrap();
    drop(writer);
    let mut left = files_in(&out);
    left.sort();
    assert_eq!(left, [".telefs-999-4.part", ".telefs-notes.part", "copy"]);
}
