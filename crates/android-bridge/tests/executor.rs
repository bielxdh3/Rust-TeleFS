//! The upload executor the Android service drives: one pass at a time, stop, next due time, pause
//! all and retry failed, over the Telegram storage with the fake transport.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use telefs_android_bridge::facade::{Drive, OpenFile};
use telefs_android_bridge::ffi;
use telefs_android_bridge::runtime::Cancellation;
use telefs_android_bridge::uploads::UploadState;
use telefs_core::catalog::ROOT_ID;
use telefs_core::storage::{Fault, MemoryStorage, Op};
use telefs_core::volume::{Volume, VolumeConfig};
use telefs_telegram::error::TgError;
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use telefs_telegram::testing::FakeTransport;
use tokio_util::sync::CancellationToken;

type Storage = TelegramStorage<FakeTransport>;

struct Fx {
    _dir: tempfile::TempDir,
    fake: Arc<FakeTransport>,
    drive: Drive<Storage>,
}

fn config() -> VolumeConfig {
    VolumeConfig {
        part_size: 2048,
        block_size: 256,
        disk_free_reserve_percent: 0,
        ..VolumeConfig::default()
    }
}

fn fx_with(config: VolumeConfig) -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let channel = fake.seed_channel("vol", "telefs-volume:1:bridge").channel;
    let storage = TelegramStorage::new(
        fake.clone(),
        channel,
        StorageConfig::default(),
        CancellationToken::new(),
    );
    let volume = Volume::open(dir.path(), Arc::new(storage), config).unwrap();
    Fx {
        _dir: dir,
        fake,
        drive: Drive::new(volume),
    }
}

/// A file of 600 bytes, written and still open.
async fn written_file(drive: &Drive<Storage>, name: &str) -> OpenFile<Storage> {
    let file = drive.create_file(ROOT_ID, name).unwrap();
    file.write_at(0, vec![7; 600], &Cancellation::new())
        .await
        .unwrap();
    file
}

/// The same file, closed and so queued for upload.
async fn queued_file(drive: &Drive<Storage>, name: &str) {
    written_file(drive, name).await.close().unwrap();
}

fn states(drive: &Drive<Storage>) -> Vec<UploadState> {
    let uploads = drive.uploads(0).unwrap();
    uploads.into_iter().map(|upload| upload.state).collect()
}

fn now_ms() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    i64::try_from(since.as_millis()).unwrap()
}

async fn send(drive: &Drive<Storage>) -> bool {
    drive
        .run_uploads(|| true, &Cancellation::new())
        .await
        .unwrap()
}

#[tokio::test]
async fn a_pass_sends_what_is_queued() {
    let fx = fx_with(config());
    queued_file(&fx.drive, "a").await;
    queued_file(&fx.drive, "b").await;

    assert!(send(&fx.drive).await);

    assert_eq!(states(&fx.drive), [UploadState::Confirmed; 2]);
}

#[tokio::test]
async fn nothing_is_sent_while_the_caller_holds_the_uploads() {
    let fx = fx_with(config());
    queued_file(&fx.drive, "a").await;

    let sent = fx.drive.run_uploads(|| false, &Cancellation::new()).await;

    assert!(!sent.unwrap());
    assert_eq!(fx.fake.calls("send_document"), 0);
    assert_eq!(states(&fx.drive), [UploadState::Queued]);
}

#[tokio::test]
async fn a_cancelled_pass_claims_nothing() {
    let fx = fx_with(config());
    queued_file(&fx.drive, "a").await;
    let cancel = Cancellation::new();
    cancel.cancel();

    fx.drive.run_uploads(|| true, &cancel).await.unwrap();

    assert_eq!(fx.fake.calls("send_document"), 0);
    assert_eq!(states(&fx.drive), [UploadState::Queued]);
}

#[tokio::test]
async fn the_next_due_time_is_that_of_a_job_that_can_be_sent() {
    let fx = fx_with(config());
    assert_eq!(fx.drive.next_upload_due().unwrap(), None);

    let file = written_file(&fx.drive, "a").await;
    // Still open: there is nothing to come back for yet.
    assert_eq!(fx.drive.next_upload_due().unwrap(), None);
    file.close().unwrap();
    assert!(fx.drive.next_upload_due().unwrap().unwrap() <= now_ms());

    assert_eq!(fx.drive.pause_all_uploads().unwrap(), 1);
    assert_eq!(states(&fx.drive), [UploadState::Paused]);
    assert_eq!(fx.drive.next_upload_due().unwrap(), None);
    send(&fx.drive).await;
    assert_eq!(states(&fx.drive), [UploadState::Paused]);
}

#[tokio::test]
async fn an_upload_backing_off_is_due_later() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(MemoryStorage::new());
    let mut config = config();
    config.queue.retry_base = std::time::Duration::from_secs(3600);
    let volume = Volume::open(dir.path(), storage.clone(), config).unwrap();
    let drive = Drive::new(volume);
    let file = drive.create_file(ROOT_ID, "a").unwrap();
    file.write_at(0, vec![7; 600], &Cancellation::new())
        .await
        .unwrap();
    file.close().unwrap();
    storage.fail_next(Op::Put, 1, Fault::Transient);
    let before = now_ms();

    drive
        .run_uploads(|| true, &Cancellation::new())
        .await
        .unwrap();

    assert!(drive.next_upload_due().unwrap().unwrap() >= before + 3_600_000);
}

#[tokio::test]
async fn failed_uploads_wait_until_they_are_retried() {
    let fx = fx_with(config());
    queued_file(&fx.drive, "a").await;
    fx.fake
        .fail_next("send_document", 1, TgError::rpc(400, "MEDIA_INVALID", None));
    send(&fx.drive).await;
    assert_eq!(states(&fx.drive), [UploadState::Failed]);
    assert_eq!(fx.drive.next_upload_due().unwrap(), None);

    assert_eq!(fx.drive.retry_failed_uploads().unwrap(), 1);

    assert!(fx.drive.next_upload_due().unwrap().unwrap() <= now_ms());
    send(&fx.drive).await;
    assert_eq!(states(&fx.drive), [UploadState::Confirmed]);
}

#[tokio::test]
async fn stopping_reports_the_edits_that_exist_only_in_memory() {
    let fx = fx_with(VolumeConfig {
        memory_staging: true,
        ..config()
    });
    queued_file(&fx.drive, "a").await;

    // They are not copied to disk behind the user's back: the service has to go on sending.
    assert_eq!(fx.drive.stop_uploads().await.unwrap(), 1);
    assert_eq!(fx.drive.stop_uploads().await.unwrap(), 1);

    send(&fx.drive).await;
    assert_eq!(fx.drive.stop_uploads().await.unwrap(), 0);
}

#[tokio::test]
async fn stopping_a_disk_backed_drive_loses_nothing() {
    let fx = fx_with(config());
    queued_file(&fx.drive, "a").await;

    assert_eq!(fx.drive.stop_uploads().await.unwrap(), 0);

    assert_eq!(states(&fx.drive), [UploadState::Queued]);
}

/// The PC resumes one paused upload at a time; this is that, for every paused one.
#[tokio::test]
async fn resume_all_queues_the_paused_uploads_and_no_others() {
    let fx = fx_with(config());
    queued_file(&fx.drive, "a").await;
    fx.fake
        .fail_next("send_document", 1, TgError::rpc(400, "MEDIA_INVALID", None));
    send(&fx.drive).await;
    queued_file(&fx.drive, "b").await;
    queued_file(&fx.drive, "c").await;
    assert_eq!(fx.drive.pause_all_uploads().unwrap(), 2);

    assert_eq!(fx.drive.resume_all_uploads().unwrap(), 2);
    assert_eq!(fx.drive.resume_all_uploads().unwrap(), 0);

    send(&fx.drive).await;
    // The failed one was not paused: it waits for `retry_failed_uploads`.
    let mut left = states(&fx.drive);
    left.retain(|state| *state != UploadState::Confirmed);
    assert_eq!(left, [UploadState::Failed]);
}

/// `stop_uploads` does not put a paused upload that exists only in memory on disk: it holds the
/// process until the upload is resumed and sent.
#[tokio::test]
async fn resume_all_frees_what_a_stop_left_paused_in_memory() {
    let fx = fx_with(VolumeConfig {
        memory_staging: true,
        ..config()
    });
    queued_file(&fx.drive, "a").await;
    fx.drive.pause_all_uploads().unwrap();
    assert_eq!(fx.drive.stop_uploads().await.unwrap(), 1);

    assert_eq!(fx.drive.resume_all_uploads().unwrap(), 1);

    assert!(fx.drive.next_upload_due().unwrap().unwrap() <= now_ms());
    send(&fx.drive).await;
    assert_eq!(fx.drive.stop_uploads().await.unwrap(), 0);
}

struct Gate(bool);

impl ffi::UploadGate for Gate {
    fn may_send(&self) -> bool {
        self.0
    }
}

#[tokio::test]
async fn the_executor_is_driven_through_the_exported_object() {
    let dir = tempfile::tempdir().unwrap();
    let volume = Volume::open(dir.path(), Arc::new(MemoryStorage::new()), config()).unwrap();
    let drive = ffi::Drive::wrap(Drive::new(volume));
    let cancel = ffi::Cancellation::new();
    let file = drive.create_file(ROOT_ID, "a".into()).unwrap();
    file.write_at(0, b"hello".to_vec(), cancel.clone())
        .await
        .unwrap();
    file.close_file().unwrap();

    assert!(drive.next_upload_due().unwrap().is_some());
    assert_eq!(drive.pause_all_uploads().unwrap(), 1);
    assert_eq!(drive.resume_all_uploads().unwrap(), 1);
    assert_eq!(drive.pause_all_uploads().unwrap(), 1);
    let upload = drive.uploads(0).unwrap().remove(0);
    assert!(
        drive
            .resume_upload(upload.id, upload.publication_id)
            .unwrap()
    );
    let held = drive.run_uploads(Arc::new(Gate(false)), cancel.clone());
    assert!(!held.await.unwrap());
    let sent = drive.run_uploads(Arc::new(Gate(true)), cancel);
    assert!(sent.await.unwrap());
    assert_eq!(drive.retry_failed_uploads().unwrap(), 0);
    assert_eq!(drive.stop_uploads().await.unwrap(), 0);
}
