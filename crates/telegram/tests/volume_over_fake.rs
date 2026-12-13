//! The core volume running on TelegramStorage over the in-memory fake Telegram.

use std::sync::Arc;
use std::time::Duration;
use telefs_core::queue::QueueConfig;
use telefs_core::volume::{UploadOutcome, Volume, VolumeConfig};
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use telefs_telegram::testing::FakeTransport;
use tokio_util::sync::CancellationToken;

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 % 251) as u8).collect()
}

fn cfg() -> VolumeConfig {
    VolumeConfig {
        part_size: 1_500_000,
        ..VolumeConfig::default()
    }
}

#[tokio::test]
async fn files_survive_a_cold_restart_through_the_telegram_storage() {
    let dir = tempfile::tempdir().unwrap();
    let t = Arc::new(FakeTransport::new());
    let ch = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let storage = Arc::new(TelegramStorage::new(
        t.clone(),
        ch,
        StorageConfig::default(),
        CancellationToken::new(),
    ));
    let root = dir.path().join("vol");
    let data = pattern(4_200_000);
    {
        let vol = Volume::open(&root, storage.clone(), cfg()).unwrap();
        let h = vol.create("/movie.bin").unwrap();
        vol.write(h, 0, &data).await.unwrap();
        vol.close(h).unwrap();
        let reports = vol.run_uploads(2).await.unwrap();
        assert!(
            reports
                .iter()
                .all(|r| r.outcome == UploadOutcome::Confirmed),
            "{reports:?}"
        );
    }
    assert_eq!(
        t.message_ids(ch.id).len(),
        3,
        "4.2 MB in parts of at most 1.5 MB"
    );
    std::fs::remove_dir_all(root.join("cache")).unwrap();
    let vol = Volume::open(&root, storage, cfg()).unwrap();
    let h = vol.open_file("/movie.bin").unwrap();
    assert_eq!(
        vol.read(h, 1_000_000, 100).await.unwrap(),
        data[1_000_000..1_000_100]
    );
    assert_eq!(vol.read(h, 0, 5_000_000).await.unwrap(), data);
    // every request Telegram saw respected the grid
    assert!(
        t.file_requests()
            .iter()
            .all(|(o, l, _)| o % 524_288 == 0 && *l == 524_288)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queue_cancellation_during_publish_reuses_the_accepted_document() {
    let dir = tempfile::tempdir().unwrap();
    let t = Arc::new(FakeTransport::new());
    let ch = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let storage = Arc::new(TelegramStorage::new(
        t.clone(),
        ch,
        StorageConfig::default(),
        CancellationToken::new(),
    ));
    let vol = Volume::open(&dir.path().join("vol"), storage, cfg()).unwrap();
    let h = vol.create("/file.bin").unwrap();
    let data = pattern(128);
    vol.write(h, 0, &data).await.unwrap();
    vol.flush(h).unwrap();
    vol.close(h).unwrap();

    t.set_send_document_response_delay(Duration::from_millis(500));
    let token = CancellationToken::new();
    let (worker_vol, worker_token) = (vol.clone(), token.clone());
    let worker =
        tokio::spawn(async move { worker_vol.process_next_cancellable(&worker_token).await });
    tokio::time::timeout(Duration::from_secs(2), async {
        while t.message_ids(ch.id).is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("fake Telegram accepted the document");

    token.cancel();
    let report = worker.await.unwrap().unwrap().unwrap();
    assert_eq!(report.outcome, UploadOutcome::Cancelled);
    assert_eq!(t.message_ids(ch.id).len(), 1);

    t.set_send_document_response_delay(Duration::ZERO);
    let resumed = vol.process_next().await.unwrap().unwrap();
    assert_eq!(resumed.outcome, UploadOutcome::Confirmed);
    assert_eq!(
        t.message_ids(ch.id).len(),
        1,
        "retry must reuse the remote reference accepted before cancellation"
    );
    assert_eq!(vol.stat("/file.bin").unwrap().version, 1);
}

#[tokio::test]
async fn lost_response_and_duplicate_retry_keep_one_document_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let t = Arc::new(FakeTransport::new());
    let ch = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let storage = Arc::new(TelegramStorage::new(
        t.clone(),
        ch,
        StorageConfig::default(),
        CancellationToken::new(),
    ));
    let root = dir.path().join("vol");
    let volume_cfg = VolumeConfig {
        queue: QueueConfig {
            retry_base: Duration::ZERO,
            ..QueueConfig::default()
        },
        ..cfg()
    };
    let vol = Volume::open(&root, storage.clone(), volume_cfg.clone()).unwrap();
    let h = vol.create("/file.bin").unwrap();
    let data = pattern(128);
    vol.write(h, 0, &data).await.unwrap();
    vol.flush(h).unwrap();
    vol.close(h).unwrap();

    t.lose_next_send_document_response();
    t.duplicate_reused_random_ids();
    t.hide_next_marker_searches(1);
    assert_eq!(
        vol.process_next().await.unwrap().unwrap().outcome,
        UploadOutcome::Retry,
        "a temporarily unsearchable accepted publication stays queued"
    );
    assert_eq!(t.message_ids(ch.id).len(), 1);
    drop(vol);

    let vol = Volume::open(&root, storage, volume_cfg).unwrap();
    assert_eq!(
        vol.process_next().await.unwrap().unwrap().outcome,
        UploadOutcome::Confirmed
    );
    assert_eq!(
        t.message_ids(ch.id).len(),
        1,
        "the durable job identity reconciles the accepted message after restart"
    );
    assert_eq!(t.calls("find_document_by_marker"), 2);
    assert_eq!(
        t.document_bytes(ch.id, t.message_ids(ch.id)[0]).unwrap(),
        data
    );
}
