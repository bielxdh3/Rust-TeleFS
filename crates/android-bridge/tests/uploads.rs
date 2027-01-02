//! The upload list and controls of the notification, over the Telegram storage with the fake
//! transport.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use telefs_android_bridge::error::{BridgeError, ErrorCode};
use telefs_android_bridge::facade::{Drive, OpenFile};
use telefs_android_bridge::runtime::Cancellation;
use telefs_android_bridge::uploads::{Upload, UploadState};
use telefs_core::catalog::{NodeId, ROOT_ID};
use telefs_core::volume::{Volume, VolumeConfig};
use telefs_telegram::error::TgError;
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use telefs_telegram::testing::FakeTransport;
use tokio_util::sync::CancellationToken;

type Storage = TelegramStorage<FakeTransport>;

struct Fx {
    _dir: tempfile::TempDir,
    fake: Arc<FakeTransport>,
    volume: Volume<Storage>,
    drive: Drive<Storage>,
}

fn open(dir: &Path, fake: Arc<FakeTransport>, config: VolumeConfig) -> Volume<Storage> {
    let channel = fake.seed_channel("vol", "telefs-volume:1:bridge").channel;
    let storage = TelegramStorage::new(
        fake,
        channel,
        StorageConfig::default(),
        CancellationToken::new(),
    );
    Volume::open(dir, Arc::new(storage), config).unwrap()
}

fn fx_with(config: VolumeConfig) -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let volume = open(dir.path(), fake.clone(), config);
    Fx {
        _dir: dir,
        fake,
        drive: Drive::new(volume.clone()),
        volume,
    }
}

fn config() -> VolumeConfig {
    VolumeConfig {
        part_size: 2048,
        block_size: 256,
        disk_free_reserve_percent: 0,
        ..VolumeConfig::default()
    }
}

/// A file of 600 bytes, written and queued for upload.
async fn queued_file(fx: &Fx) -> NodeId {
    let file = fx.drive.create_file(ROOT_ID, "a").unwrap();
    let id = file.stat().unwrap().id;
    file.write_at(0, vec![7; 600], &Cancellation::new())
        .await
        .unwrap();
    file.close().unwrap();
    id
}

fn only(drive: &Drive<Storage>) -> Upload {
    let mut uploads = drive.uploads(0).unwrap();
    assert_eq!(uploads.len(), 1);
    uploads.remove(0)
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
async fn an_upload_is_listed_with_its_progress() {
    let fx = fx_with(config());
    let id = queued_file(&fx).await;

    let upload = only(&fx.drive);
    assert_eq!((upload.id, upload.name.as_str()), (id, "a"));
    assert_eq!((upload.size, upload.bytes_sent), (600, 0));
    assert_eq!(upload.state, UploadState::Queued);

    fx.volume.run_uploads(1).await.unwrap();
    let done = only(&fx.drive);
    assert_eq!((done.bytes_sent, done.state), (600, UploadState::Confirmed));
    assert_eq!(done.publication_id, upload.publication_id);
    // A file confirmed before the given day is left out.
    assert!(fx.drive.uploads(i64::MAX).unwrap().is_empty());
}

#[tokio::test]
async fn a_paused_upload_waits_until_it_is_resumed() {
    let fx = fx_with(config());
    let id = queued_file(&fx).await;
    let publication = only(&fx.drive).publication_id;

    assert!(!fx.drive.pause_upload(id, [0; 16]).unwrap());
    assert!(fx.drive.pause_upload(id, publication).unwrap());
    assert_eq!(only(&fx.drive).state, UploadState::Paused);
    fx.volume.run_uploads(1).await.unwrap();
    assert_eq!(only(&fx.drive).state, UploadState::Paused);

    assert!(fx.drive.resume_upload(id, publication).unwrap());
    assert_eq!(only(&fx.drive).state, UploadState::Queued);
    fx.volume.run_uploads(1).await.unwrap();
    assert_eq!(only(&fx.drive).state, UploadState::Confirmed);
}

#[tokio::test]
async fn cancelling_an_upload_removes_the_file() {
    let fx = fx_with(config());
    let id = queued_file(&fx).await;
    let publication = only(&fx.drive).publication_id;

    assert!(!fx.drive.cancel_upload(id, [0; 16]).unwrap());
    fx.volume.set_write_blocked(true);
    assert_eq!(
        code(fx.drive.cancel_upload(id, publication)),
        ErrorCode::ReadOnly
    );
    fx.volume.set_write_blocked(false);

    assert!(fx.drive.cancel_upload(id, publication).unwrap());
    assert_eq!(code(fx.drive.stat(id)), ErrorCode::NotFound);
    assert!(fx.drive.uploads(0).unwrap().is_empty());
    assert!(!fx.drive.cancel_upload(id, publication).unwrap());
}

#[tokio::test]
async fn a_confirmed_upload_cannot_be_cancelled() {
    let fx = fx_with(config());
    let id = queued_file(&fx).await;
    let publication = only(&fx.drive).publication_id;
    fx.volume.run_uploads(1).await.unwrap();

    assert!(!fx.drive.cancel_upload(id, publication).unwrap());
    assert_eq!(fx.drive.stat(id).unwrap().size, 600);
}

#[tokio::test]
async fn an_upload_is_cancelled_while_it_is_being_sent() {
    let fx = fx_with(config());
    let id = queued_file(&fx).await;
    fx.fake.close_gate("save_file_part");
    fx.fake.close_gate("send_document");

    let ((), _) = tokio::join!(
        async {
            wait_until(|| only(&fx.drive).state == UploadState::Sending).await;
            let publication = only(&fx.drive).publication_id;
            assert!(fx.drive.cancel_upload(id, publication).unwrap());
            fx.fake.open_gate("save_file_part");
            fx.fake.open_gate("send_document");
        },
        fx.volume.run_uploads(1)
    );
    assert_eq!(code(fx.drive.stat(id)), ErrorCode::NotFound);
    assert!(fx.drive.uploads(0).unwrap().is_empty());
}

/// A file whose write was cancelled half way, so its data waits for the user's decision.
async fn unverified_file() -> (Fx, OpenFile<Storage>, NodeId) {
    // A 4 KiB RAM buffer and a remote that takes no part: the write is left waiting.
    let fx = fx_with(VolumeConfig {
        memory_staging: true,
        staging_limit: Some(4096),
        ..config()
    });
    fx.fake.close_gate("save_file_part");
    fx.fake.close_gate("send_document");
    let file = fx.drive.create_file(ROOT_ID, "a").unwrap();
    let id = file.stat().unwrap().id;
    let cancel = Cancellation::new();
    let (result, ()) = tokio::join!(file.write_at(0, vec![7; 8192], &cancel), async {
        wait_until(|| file.stat().unwrap().size == 4096).await;
        cancel.cancel();
    });
    assert_eq!(code(result), ErrorCode::Cancelled);
    (fx, file, id)
}

#[tokio::test]
async fn unverified_data_is_kept_or_discarded_as_the_user_decides() {
    for keep in [true, false] {
        let (fx, _file, id) = unverified_file().await;
        assert_eq!(only(&fx.drive).state, UploadState::Unverified);

        fx.drive.resolve_unverified(id, keep).unwrap();

        if keep {
            assert_eq!(only(&fx.drive).state, UploadState::Queued);
            assert_eq!(fx.drive.stat(id).unwrap().size, 4096);
        } else {
            assert!(fx.drive.uploads(0).unwrap().is_empty());
            assert_eq!(fx.drive.stat(id).unwrap().size, 0);
        }
    }
}

#[tokio::test]
async fn only_unverified_data_can_be_resolved() {
    let fx = fx_with(config());
    let id = queued_file(&fx).await;

    for keep in [true, false] {
        assert_eq!(
            code(fx.drive.resolve_unverified(id, keep)),
            ErrorCode::NotFound
        );
    }
    assert_eq!(only(&fx.drive).state, UploadState::Queued);
}

#[tokio::test]
async fn a_failed_upload_is_resumed_and_completes() {
    let fx = fx_with(config());
    let id = queued_file(&fx).await;
    let publication = only(&fx.drive).publication_id;
    fx.fake
        .fail_next("send_document", 1, TgError::rpc(400, "MEDIA_INVALID", None));

    fx.volume.run_uploads(1).await.unwrap();
    assert_eq!(only(&fx.drive).state, UploadState::Failed);

    assert!(!fx.drive.resume_upload(id, [0; 16]).unwrap());
    assert!(fx.drive.resume_upload(id, publication).unwrap());
    assert_eq!(only(&fx.drive).state, UploadState::Queued);
    fx.volume.run_uploads(1).await.unwrap();
    assert_eq!(only(&fx.drive).state, UploadState::Confirmed);
}

#[tokio::test]
async fn a_cancelled_upload_cannot_be_resumed() {
    let fx = fx_with(config());
    let id = queued_file(&fx).await;
    let publication = only(&fx.drive).publication_id;
    assert!(fx.drive.cancel_upload(id, publication).unwrap());

    assert!(!fx.drive.resume_upload(id, publication).unwrap());
    assert!(fx.drive.uploads(0).unwrap().is_empty());
}

#[tokio::test]
async fn edits_only_in_memory_are_counted_until_they_are_sent() {
    let fx = fx_with(VolumeConfig {
        memory_staging: true,
        staging_limit: Some(4096),
        ..config()
    });
    assert_eq!(fx.drive.ram_only_uploads().unwrap(), 0);
    let id = queued_file(&fx).await;
    let publication = only(&fx.drive).publication_id;
    assert_eq!(fx.drive.ram_only_uploads().unwrap(), 1);
    assert!(fx.drive.pause_upload(id, publication).unwrap());
    assert_eq!(fx.drive.ram_only_uploads().unwrap(), 1);

    assert!(fx.drive.resume_upload(id, publication).unwrap());
    fx.volume.run_uploads(1).await.unwrap();
    assert_eq!(fx.drive.ram_only_uploads().unwrap(), 0);
}
