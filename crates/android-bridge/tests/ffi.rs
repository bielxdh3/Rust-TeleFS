//! The surface the generated Kotlin bindings call, run on the host over the in-memory storage.

use std::collections::HashMap;
use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, Mutex, mpsc};
use std::task::{Context, Poll, Waker};
use std::time::Duration;
use telefs_android_bridge::drives::{Device, DriveRecord, Registry};
use telefs_android_bridge::facade;
use telefs_android_bridge::ffi::{
    AndroidBackend, AndroidSecretStore, BridgeError, Cancellation, Drive, DriveKeyStore,
    DriveRegistry, LocalFile, LoginState, NodeKind, StoreError, TransferProgress, UploadState,
    bridge_version,
};
use telefs_core::catalog::ROOT_ID;
use telefs_core::crypto::{KdfParams, KeyStore, MemoryKeyStore, create_key};
use telefs_core::storage::MemoryStorage;
use telefs_core::volume::{Volume, VolumeConfig};
use telefs_telegram::secrets::{ApiCreds, KEY_API_CREDS};
use telefs_telegram::testing::FakeTransport;

fn drive(dir: &std::path::Path) -> Arc<Drive> {
    let config = VolumeConfig {
        disk_free_reserve_percent: 0,
        ..VolumeConfig::default()
    };
    let volume = Volume::open(dir, Arc::new(MemoryStorage::new()), config).unwrap();
    Drive::wrap(facade::Drive::new(volume))
}

fn code<T>(result: Result<T, BridgeError>) -> String {
    match result {
        Ok(_) => panic!("expected an error"),
        Err(BridgeError::Failed { code, .. }) => code,
    }
}

fn device() -> Device {
    Device {
        total_memory_bytes: 2 * (1 << 30),
        free_storage_bytes: 16 * (1 << 30),
        boot_count: Some(1),
    }
}

fn record(fake: &FakeTransport, id: &str, encrypted: bool) -> DriveRecord {
    let channel = fake.seed_channel(id, "telefs-volume:1:bridge").channel;
    DriveRecord {
        id: id.into(),
        name: format!("Drive {id}"),
        channel_id: channel.id,
        access_hash: channel.access_hash,
        encrypted,
        password_removed: false,
    }
}

#[derive(Default)]
struct FakeSecretStore(Mutex<HashMap<String, Vec<u8>>>);

impl AndroidSecretStore for FakeSecretStore {
    fn get(&self, key: String) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(self.0.lock().unwrap().get(&key).cloned())
    }

    fn put(&self, key: String, value: Vec<u8>) -> Result<(), StoreError> {
        self.0.lock().unwrap().insert(key, value);
        Ok(())
    }

    fn remove(&self, key: String) -> Result<(), StoreError> {
        self.0.lock().unwrap().remove(&key);
        Ok(())
    }
}

#[derive(Default)]
struct FakeDriveKeyStore(Mutex<HashMap<String, Vec<u8>>>);

impl DriveKeyStore for FakeDriveKeyStore {
    fn load(&self, drive_id: String) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(self.0.lock().unwrap().get(&drive_id).cloned())
    }

    fn save(&self, drive_id: String, blob: Vec<u8>) -> Result<(), StoreError> {
        self.0.lock().unwrap().insert(drive_id, blob);
        Ok(())
    }
}

#[test]
fn the_version_is_the_crate_version() {
    assert_eq!(bridge_version(), env!("CARGO_PKG_VERSION"));
}

#[test]
fn the_exported_registry_adds_lists_and_opens_a_drive() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let expected = record(&fake, "aa", false);
    let registry = DriveRegistry::wrap(Registry::new(dir.path(), fake, device()));

    registry.add(expected.clone()).unwrap();
    assert_eq!(registry.drives().unwrap(), [expected]);

    let drive = registry.open("aa".into(), Cancellation::new()).unwrap();
    assert_eq!(
        drive.mkdir(ROOT_ID, "photos".into()).unwrap().name,
        "photos"
    );
}

#[test]
fn the_exported_registry_opens_an_encrypted_drive_through_the_app_key_store() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let registry = DriveRegistry::wrap(Registry::new(dir.path(), fake.clone(), device()));
    registry.add(record(&fake, "secret", true)).unwrap();

    let wrapped = MemoryKeyStore::new();
    create_key(
        &wrapped,
        "password",
        KdfParams {
            memory_kib: 64,
            iterations: 1,
            parallelism: 1,
        },
    )
    .unwrap();
    let key_store = Arc::new(FakeDriveKeyStore::default());
    key_store
        .save("secret".into(), wrapped.load().unwrap().unwrap())
        .unwrap();

    let drive = registry
        .open_encrypted(
            "secret".into(),
            "password".into(),
            key_store,
            Cancellation::new(),
        )
        .unwrap();
    assert_eq!(
        drive.mkdir(ROOT_ID, "private".into()).unwrap().name,
        "private"
    );
}

#[test]
fn the_telegram_backend_constructs_login_and_drives_without_connecting() {
    let dir = tempfile::tempdir().unwrap();
    let creds = ApiCreds {
        api_id: 1234,
        api_hash: "0123456789abcdef0123456789abcdef".into(),
    };
    let secrets = Arc::new(FakeSecretStore::default());
    secrets
        .put(KEY_API_CREDS.into(), serde_json::to_vec(&creds).unwrap())
        .unwrap();

    let backend =
        AndroidBackend::new(dir.path().to_string_lossy().into_owned(), device(), secrets).unwrap();

    assert_eq!(backend.login().state(), LoginState::LoggedOut);
    assert!(backend.drives().drives().unwrap().is_empty());

    let fake = Arc::new(FakeTransport::new());
    let record = record(&fake, "registered", false);
    backend.drives().add(record.clone()).unwrap();
    assert_eq!(backend.drives().drives().unwrap(), [record]);
}

#[tokio::test]
async fn a_file_is_created_written_listed_and_read_through_the_exported_objects() {
    let dir = tempfile::tempdir().unwrap();
    let drive = drive(dir.path());
    let folder = drive.mkdir(ROOT_ID, "in".into()).unwrap();
    assert_eq!(
        (folder.kind, folder.parent),
        (NodeKind::Folder, Some(ROOT_ID))
    );

    let cancel = Cancellation::new();
    let file = drive.create_file(folder.id, "a".into()).unwrap();
    file.write_at(0, b"hello".to_vec(), cancel.clone())
        .await
        .unwrap();
    file.truncate(4, cancel.clone()).await.unwrap();
    file.sync_local().unwrap();
    let id = file.stat().unwrap().id;
    file.close_file().unwrap();
    file.close_file().unwrap();

    let node = drive.stat(id).unwrap();
    assert_eq!((node.name.as_str(), node.size), ("a", 4));
    assert_eq!(node.kind, NodeKind::File);
    assert_eq!(drive.list_children(folder.id, 0, 10).unwrap(), [node]);

    let file = drive.open(id).unwrap();
    assert_eq!(file.read_at(1, 100, cancel.clone()).await.unwrap(), b"ell");
    cancel.cancel();
    assert_eq!(code(file.read_at(0, 1, cancel).await), "cancelled");

    let renamed = drive.rename(id, ROOT_ID, "b".into()).unwrap();
    assert_eq!(renamed.parent, Some(ROOT_ID));
    drive.delete(id).unwrap();
    assert_eq!(code(drive.stat(id)), "not_found");
}

#[tokio::test]
async fn uploads_are_listed_and_controlled_through_the_exported_objects() {
    let dir = tempfile::tempdir().unwrap();
    let drive = drive(dir.path());
    let file = drive.create_file(ROOT_ID, "a".into()).unwrap();
    file.write_at(0, b"hello".to_vec(), Cancellation::new())
        .await
        .unwrap();
    file.close_file().unwrap();

    let upload = drive.uploads(0).unwrap().remove(0);
    assert_eq!((upload.name.as_str(), upload.size), ("a", 5));
    assert_eq!(upload.state, UploadState::Queued);
    let publication = upload.publication_id;
    // Bytes that are no publication identity match nothing.
    assert!(!drive.pause_upload(upload.id, vec![1]).unwrap());
    assert!(drive.pause_upload(upload.id, publication.clone()).unwrap());
    assert_eq!(drive.uploads(0).unwrap()[0].state, UploadState::Paused);
    assert!(drive.resume_upload(upload.id, publication.clone()).unwrap());
    assert_eq!(code(drive.resolve_unverified(upload.id, true)), "not_found");
    assert!(drive.cancel_upload(upload.id, publication).unwrap());
    assert!(drive.uploads(0).unwrap().is_empty());
}

#[test]
fn a_folder_tree_is_deleted_through_the_exported_object() {
    let dir = tempfile::tempdir().unwrap();
    let drive = drive(dir.path());
    let top = drive.mkdir(ROOT_ID, "top".into()).unwrap();
    drive.mkdir(top.id, "inner".into()).unwrap();

    let cancel = Cancellation::new();
    cancel.cancel();
    assert_eq!(code(drive.delete_tree(top.id, cancel)), "cancelled");
    drive.delete_tree(top.id, Cancellation::new()).unwrap();
    assert_eq!(code(drive.stat(top.id)), "not_found");
}

struct Quiet;

impl TransferProgress for Quiet {
    fn on_progress(&self, _done: u64, _total: u64) {}
}

/// Kotlin polls a `suspend` call on the caller's thread, so a poll must not wait for the disk
/// or the catalog. This polls `call` once on a thread of its own, frees what it needs with
/// `release`, and finishes it. Returns whether that first poll came back before the release.
fn poll_then_release<F>(
    call: impl FnOnce() -> F + Send + 'static,
    release: impl FnOnce(),
) -> (bool, F::Output)
where
    F: Future,
    F::Output: Send + 'static,
{
    let (polled, first) = mpsc::channel();
    let caller = std::thread::spawn(move || {
        let mut call = pin!(call());
        let poll = call.as_mut().poll(&mut Context::from_waker(Waker::noop()));
        let _ = polled.send(());
        match poll {
            Poll::Ready(output) => output,
            Poll::Pending => tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(call),
        }
    });
    let returned = first.recv_timeout(Duration::from_secs(3)).is_ok();
    release();
    (returned, caller.join().unwrap())
}

#[test]
fn an_export_does_not_query_the_catalog_on_the_callers_thread() {
    let dir = tempfile::tempdir().unwrap();
    let volume = Volume::open(
        dir.path(),
        Arc::new(MemoryStorage::new()),
        VolumeConfig {
            disk_free_reserve_percent: 0,
            ..VolumeConfig::default()
        },
    )
    .unwrap();
    let drive = Drive::wrap(facade::Drive::new(volume.clone()));
    let handle = volume.create("/a").unwrap();
    let id = volume.stat("/a").unwrap().id;
    // A file still being created has nothing to export yet.
    volume.close(handle).unwrap();
    let handle = volume.open_id(id).unwrap();

    // Another writer holds the database, so a write of the volume waits with its connection.
    // It is one statement: SQLite waits for those, and not for a transaction that read first.
    let other = rusqlite::Connection::open(dir.path().join("catalog.db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let writer = std::thread::spawn(move || volume.set_times(handle, Some(1), None, None));
    std::thread::sleep(Duration::from_millis(500));
    assert!(!writer.is_finished(), "the connection is not held");

    let path = dir.path().join("out").to_str().unwrap().to_owned();
    let exporting = drive.clone();
    let (returned, result) = poll_then_release(
        move || async move {
            let dest = LocalFile::Path { path };
            let cancel = Cancellation::new();
            exporting
                .export_file(id, dest, Arc::new(Quiet), cancel)
                .await
        },
        move || other.execute_batch("ROLLBACK").unwrap(),
    );
    writer.join().unwrap().unwrap();
    assert!(returned, "the first poll waited for the catalog");
    result.unwrap();
}

/// Opening a pipe for reading waits for its writer, which makes a slow `open` that lasts.
#[cfg(unix)]
#[test]
fn an_import_does_not_open_its_source_on_the_callers_thread() {
    use std::os::unix::ffi::OsStrExt;

    let dir = tempfile::tempdir().unwrap();
    let drive = drive(dir.path());
    let pipe = dir.path().join("pipe");
    let name = std::ffi::CString::new(pipe.as_os_str().as_bytes()).unwrap();
    // SAFETY: `name` is a NUL-terminated path that outlives the call.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);

    let path = pipe.to_str().unwrap().to_owned();
    let (returned, result) = poll_then_release(
        move || async move {
            let source = LocalFile::Path { path };
            let cancel = Cancellation::new();
            drive
                .import_file(source, ROOT_ID, "a".into(), Arc::new(Quiet), cancel)
                .await
        },
        move || drop(std::fs::File::options().write(true).open(pipe).unwrap()),
    );
    assert!(returned, "the first poll waited for the source to open");
    assert_eq!(code(result), "needs_staging");
}
