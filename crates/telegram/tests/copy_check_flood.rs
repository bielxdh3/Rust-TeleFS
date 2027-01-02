//! Copying in files that are already on Telegram, through the real adapter: each one asks
//! `get_messages` whether its original is still there.

use std::sync::Arc;
use std::time::Duration;
use telefs_core::volume::{Volume, VolumeConfig};
use telefs_telegram::error::TgError;
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use telefs_telegram::testing::FakeTransport;
use tokio_util::sync::CancellationToken;

type Vol = Volume<TelegramStorage<FakeTransport>>;

fn drive() -> (tempfile::TempDir, Arc<FakeTransport>, Vol) {
    let dir = tempfile::tempdir().unwrap();
    let t = Arc::new(FakeTransport::new());
    let channel = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let storage = Arc::new(TelegramStorage::new(
        t.clone(),
        channel,
        StorageConfig::default(),
        CancellationToken::new(),
    ));
    let volume = Volume::open(&dir.path().join("vol"), storage, VolumeConfig::default()).unwrap();
    volume.set_bundle_limit(1 << 20);
    (dir, t, volume)
}

async fn put(v: &Vol, path: &str, i: u32) {
    let mut data = [7; 200];
    data[..4].copy_from_slice(&i.to_le_bytes());
    let h = v.create(path).unwrap();
    v.write(h, 0, &data).await.unwrap();
    v.close(h).unwrap();
}

fn delete(v: &Vol, count: u32) {
    for i in 0..count {
        v.delete(&format!("/f{i}")).unwrap();
    }
}

/// Upload passes one after another, as the agent runs them.
fn uploading(v: &Vol) -> tokio::task::JoinHandle<()> {
    let v = v.clone();
    tokio::spawn(async move {
        loop {
            v.run_uploads(2).await.unwrap();
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
}

/// A flood wait on the question about copies holds the copies, not the new files, however
/// many copies are waiting by then.
#[tokio::test(start_paused = true)]
async fn a_flood_wait_on_copy_checks_does_not_stop_new_files() {
    const COPIES: u32 = 100;
    let (_dir, t, v) = drive();
    for i in 0..COPIES {
        put(&v, &format!("/f{i}"), i).await;
    }
    v.run_uploads(1).await.unwrap();
    delete(&v, COPIES);
    t.fail_next(
        "get_messages",
        1,
        TgError::rpc(420, "FLOOD_WAIT", Some(120)),
    );

    let passes = uploading(&v);
    // one after another, as Explorer writes them
    for i in 0..COPIES {
        put(&v, &format!("/f{i}"), i).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let sent = t.calls("send_document");
    for i in COPIES..COPIES + 3 {
        put(&v, &format!("/new{i}"), i).await;
    }
    tokio::time::sleep(Duration::from_secs(20)).await;
    let (during_flood, asked) = (t.calls("send_document") - sent, t.calls("get_messages"));
    tokio::time::sleep(Duration::from_secs(150)).await;
    passes.abort();

    assert_eq!(asked, 1, "the flood wait is still on");
    assert!(during_flood > 0, "new files are sent during the flood wait");
    assert_eq!(v.stats().unwrap().queue.pending_bytes, 0);
    // the request sent again after the wait: everyone waiting has the same original document
    assert_eq!(t.calls("get_messages"), 2);
}

/// Copies whose originals are each a message of their own share requests.
#[tokio::test(start_paused = true)]
async fn copies_arriving_one_at_a_time_share_few_requests() {
    const COPIES: u32 = 30;
    let (_dir, t, v) = drive();
    for i in 0..COPIES {
        put(&v, &format!("/f{i}"), i).await;
        v.run_uploads(1).await.unwrap();
    }
    delete(&v, COPIES);
    let (sent, asked) = (t.calls("send_document"), t.calls("get_messages"));

    let passes = uploading(&v);
    for i in 0..COPIES {
        put(&v, &format!("/f{i}"), i).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    tokio::time::sleep(Duration::from_secs(20)).await;
    passes.abort();

    assert_eq!(v.stats().unwrap().queue.pending_bytes, 0);
    assert_eq!(t.calls("send_document"), sent, "nothing is sent again");
    let asked = t.calls("get_messages") - asked;
    assert!(asked <= 4, "{asked} requests to check {COPIES} copies");
}
