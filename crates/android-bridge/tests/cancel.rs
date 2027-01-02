//! Opening a drive, the bridge's own runtime, and cancelling one read, write or truncate, over
//! the Telegram storage with the fake transport.

use std::future::Future;
use std::path::Path;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake};
use std::time::{Duration, Instant};
use telefs_android_bridge::error::{BridgeError, ErrorCode};
use telefs_android_bridge::facade::{Drive, OpenFile};
use telefs_android_bridge::runtime::Cancellation;
use telefs_core::catalog::{NodeId, ROOT_ID};
use telefs_core::crypto::{KdfParams, MasterKey, MemoryKeyStore, create_key};
use telefs_core::volume::{Volume, VolumeConfig};
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use telefs_telegram::testing::FakeTransport;
use tokio_util::sync::CancellationToken;

type Storage = TelegramStorage<FakeTransport>;

fn remote() -> (Arc<FakeTransport>, Arc<Storage>) {
    let fake = Arc::new(FakeTransport::new());
    let channel = fake.seed_channel("vol", "telefs-volume:1:bridge").channel;
    let storage = TelegramStorage::new(
        fake.clone(),
        channel,
        StorageConfig::default(),
        CancellationToken::new(),
    );
    (fake, Arc::new(storage))
}

fn config() -> VolumeConfig {
    VolumeConfig {
        part_size: 2048,
        block_size: 256,
        disk_free_reserve_percent: 0,
        ..VolumeConfig::default()
    }
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 % 251) as u8).collect()
}

async fn new_file(drive: &Drive<Storage>, name: &str, data: &[u8]) -> NodeId {
    let file = drive.create_file(ROOT_ID, name).unwrap();
    let id = file.stat().unwrap().id;
    file.write_at(0, data.to_vec(), &Cancellation::new())
        .await
        .unwrap();
    file.close().unwrap();
    id
}

async fn content(file: &OpenFile<Storage>) -> Vec<u8> {
    file.read_at(0, 1 << 16, &Cancellation::new())
        .await
        .unwrap()
}

/// Upload everything and forget the local copy, so the next read has to ask the remote.
async fn upload_and_forget(volume: &Volume<Storage>) {
    volume.run_uploads(2).await.unwrap();
    volume.clear_read_cache().unwrap();
}

/// A drive whose files "a" and "b" are only on the remote.
async fn cold_drive(dir: &Path) -> (Arc<FakeTransport>, Drive<Storage>, [NodeId; 2]) {
    let (fake, storage) = remote();
    let volume = Volume::open(dir, storage, config()).unwrap();
    let drive = Drive::new(volume.clone());
    let a = new_file(&drive, "a", &pattern(2000)).await;
    let b = new_file(&drive, "b", &pattern(1000)).await;
    upload_and_forget(&volume).await;
    (fake, drive, [a, b])
}

async fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !ready() {
        assert!(Instant::now() < deadline, "condition never became true");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

fn code<T>(result: Result<T, BridgeError>) -> ErrorCode {
    match result {
        Ok(_) => panic!("expected an error"),
        Err(error) => error.code,
    }
}

#[tokio::test]
async fn an_opened_drive_keeps_its_files_when_opened_again() {
    let dir = tempfile::tempdir().unwrap();
    let (_fake, storage) = remote();
    let drive = Drive::open_drive(dir.path(), storage.clone(), config(), None).unwrap();
    let id = new_file(&drive, "a", b"hello").await;
    drop(drive);

    let drive = Drive::open_drive(dir.path(), storage, config(), None).unwrap();
    assert_eq!(content(&drive.open(id).unwrap()).await, b"hello");
}

#[tokio::test]
async fn an_encrypted_drive_reads_only_when_opened_with_its_key() {
    let cost = KdfParams {
        memory_kib: 1024,
        iterations: 1,
        parallelism: 1,
    };
    let key: MasterKey = create_key(&MemoryKeyStore::new(), "password", cost).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (_fake, storage) = remote();
    let volume = Volume::open_encrypted(dir.path(), storage.clone(), config(), &key).unwrap();
    let id = new_file(&Drive::new(volume.clone()), "a", &pattern(2000)).await;
    upload_and_forget(&volume).await;
    drop(volume);

    let drive = Drive::open_drive(dir.path(), storage.clone(), config(), None).unwrap();
    let file = drive.open(id).unwrap();
    assert_eq!(
        code(file.read_at(0, 10, &Cancellation::new()).await),
        ErrorCode::KeyUnavailable
    );
    drop((file, drive));

    let drive = Drive::open_drive(dir.path(), storage, config(), Some(&key)).unwrap();
    assert_eq!(content(&drive.open(id).unwrap()).await, pattern(2000));
}

#[test]
fn calls_work_from_a_caller_that_has_no_tokio_runtime() {
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    fn block_on<F: Future>(future: F) -> F::Output {
        let mut future = pin!(future);
        let waker = Arc::new(Unpark(std::thread::current())).into();
        let mut context = Context::from_waker(&waker);
        loop {
            if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
                return output;
            }
            std::thread::park();
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let setup = tokio::runtime::Runtime::new().unwrap();
    let (_fake, drive, [a, _]) = setup.block_on(cold_drive(dir.path()));
    drop(setup);

    // The app's executor is not Tokio: the download has to run on the bridge's runtime.
    let file = drive.open(a).unwrap();
    assert_eq!(block_on(content(&file)), pattern(2000));
    let cancel = Cancellation::new();
    block_on(file.write_at(0, b"x".to_vec(), &cancel)).unwrap();
    block_on(file.truncate(1, &cancel)).unwrap();
    assert_eq!(block_on(content(&file)), b"x");
}

#[tokio::test]
async fn a_call_cancelled_before_it_starts_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (_fake, storage) = remote();
    let drive = Drive::new(Volume::open(dir.path(), storage, config()).unwrap());
    let id = new_file(&drive, "a", &pattern(600)).await;
    let file = drive.open(id).unwrap();

    let cancel = Cancellation::new();
    cancel.cancel();
    cancel.cancel();
    assert_eq!(
        code(file.read_at(0, 10, &cancel).await),
        ErrorCode::Cancelled
    );
    assert_eq!(
        code(file.write_at(0, vec![9; 10], &cancel).await),
        ErrorCode::Cancelled
    );
    assert_eq!(code(file.truncate(1, &cancel).await), ErrorCode::Cancelled);
    assert_eq!(content(&file).await, pattern(600));
}

#[tokio::test]
async fn truncate_cuts_and_extends_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let (_fake, storage) = remote();
    let volume = Volume::open(dir.path(), storage, config()).unwrap();
    let drive = Drive::new(volume.clone());
    let id = new_file(&drive, "a", b"hello").await;
    let file = drive.open(id).unwrap();
    let cancel = Cancellation::new();

    file.truncate(2, &cancel).await.unwrap();
    assert_eq!(content(&file).await, b"he");
    file.truncate(4, &cancel).await.unwrap();
    assert_eq!(content(&file).await, b"he\0\0");

    volume.set_write_blocked(true);
    assert_eq!(code(file.truncate(0, &cancel).await), ErrorCode::ReadOnly);
    volume.set_write_blocked(false);
    file.close().unwrap();
    assert_eq!(code(file.truncate(0, &cancel).await), ErrorCode::BadHandle);
}

#[tokio::test]
async fn a_stuck_read_is_cancelled_while_another_one_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, drive, [a, b]) = cold_drive(dir.path()).await;
    let (a, b) = (drive.open(a).unwrap(), drive.open(b).unwrap());
    fake.close_gate("get_file");

    let cancel = Cancellation::new();
    let other = Cancellation::new();
    let cancelled = async {
        let result = a.read_at(0, 2000, &cancel).await;
        // Only now may the remote answer: the cancelled read did not wait for it.
        fake.open_gate("get_file");
        result
    };
    let (cancelled, kept, ()) = tokio::join!(cancelled, b.read_at(0, 1000, &other), async {
        wait_until(|| fake.in_flight("get_file") >= 2).await;
        cancel.cancel();
    });
    assert_eq!(code(cancelled), ErrorCode::Cancelled);
    assert_eq!(kept.unwrap(), pattern(1000));
    assert_eq!(content(&a).await, pattern(2000));
}

#[tokio::test]
async fn a_write_or_truncate_stuck_on_the_remote_can_be_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, drive, [a, _]) = cold_drive(dir.path()).await;
    let file = drive.open(a).unwrap();
    fake.close_gate("get_file");

    for truncate in [false, true] {
        let cancel = Cancellation::new();
        let before = fake.calls("get_file");
        let operation = async {
            if truncate {
                file.truncate(100, &cancel).await
            } else {
                file.write_at(10, vec![9; 10], &cancel).await
            }
        };
        let (result, ()) = tokio::join!(operation, async {
            wait_until(|| fake.calls("get_file") > before).await;
            cancel.cancel();
        });
        assert_eq!(code(result), ErrorCode::Cancelled);
    }

    fake.open_gate("get_file");
    assert_eq!(content(&file).await, pattern(2000));
}

#[tokio::test]
async fn a_write_cancelled_part_way_is_held_as_unverified() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, storage) = remote();
    // A writer out of room sends parts out itself, so the remote has to take no part: only then
    // is it left waiting with half of its data applied.
    fake.close_gate("save_file_part");
    fake.close_gate("send_document");
    // A 4 KiB RAM buffer.
    let config = VolumeConfig {
        memory_staging: true,
        staging_limit: Some(4096),
        ..config()
    };
    let volume = Volume::open(dir.path(), storage, config).unwrap();
    let drive = Drive::new(volume.clone());
    let file = drive.create_file(ROOT_ID, "a").unwrap();

    let cancel = Cancellation::new();
    let (result, ()) = tokio::join!(file.write_at(0, pattern(8192), &cancel), async {
        wait_until(|| file.stat().unwrap().size == 4096).await;
        cancel.cancel();
    });
    assert_eq!(code(result), ErrorCode::Cancelled);
    assert_eq!(volume.unverified().unwrap().len(), 1);
    assert_eq!(content(&file).await, pattern(4096));
}
