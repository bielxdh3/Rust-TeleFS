//! Importing a local file into a drive folder and exporting a drive file to one, over the
//! Telegram storage with the fake transport.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use telefs_android_bridge::error::{BridgeError, ErrorCode};
use telefs_android_bridge::facade::Drive;
use telefs_android_bridge::ffi;
use telefs_android_bridge::runtime::Cancellation;
use telefs_android_bridge::transfer::Progress;
use telefs_core::catalog::{NodeId, ROOT_ID};
use telefs_core::volume::{Volume, VolumeConfig};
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
    drive: Arc<Drive<Storage>>,
    folder: NodeId,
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
    let config = VolumeConfig {
        part_size: 1 << 19,
        block_size: 1 << 16,
        disk_free_reserve_percent: 0,
        ..VolumeConfig::default()
    };
    let volume = Volume::open(&dir.path().join("vol"), Arc::new(storage), config).unwrap();
    let drive = Drive::new(volume.clone());
    let folder = drive.mkdir(ROOT_ID, "in").unwrap().id;
    Fx {
        dir,
        fake,
        volume,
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
