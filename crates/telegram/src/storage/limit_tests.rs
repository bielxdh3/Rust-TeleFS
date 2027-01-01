use super::*;
use crate::limiter::SpeedLimits;
use crate::testing::FakeTransport;
use tokio::time::Instant;

const CHUNK: u64 = PART_SIZE;

struct Rig {
    t: Arc<FakeTransport>,
    limits: Arc<SpeedLimits>,
    cancel: CancellationToken,
}

impl Rig {
    fn new() -> Self {
        Self {
            t: Arc::new(FakeTransport::new()),
            limits: Arc::default(),
            cancel: CancellationToken::new(),
        }
    }

    fn drive(&self, name: &str) -> TelegramStorage<FakeTransport> {
        let channel = self.t.seed_channel(name, "telefs-volume:1:abc").channel;
        let cfg = StorageConfig {
            speed_limits: Some(self.limits.clone()),
            ..StorageConfig::default()
        };
        TelegramStorage::new(self.t.clone(), channel, cfg, self.cancel.clone())
    }
}

async fn put(s: &TelegramStorage<FakeTransport>, chunks: u64) -> RemoteRef {
    let data = vec![7u8; (chunks * CHUNK) as usize];
    s.put_part(data.len() as u64, &data[..]).await.unwrap()
}

/// Whole seconds since `start`; timers round up by a millisecond.
fn secs(start: Instant) -> u64 {
    start.elapsed().as_secs()
}

#[tokio::test(start_paused = true)]
async fn sending_keeps_the_chosen_rate() {
    let rig = Rig::new();
    let s = rig.drive("a");
    rig.limits.upload.set_bytes_per_sec(CHUNK);
    let start = Instant::now();
    put(&s, 8).await;
    // the first chunk goes at once, each of the other seven a second later
    assert_eq!(secs(start), 7);
}

#[tokio::test(start_paused = true)]
async fn downloading_keeps_the_chosen_rate() {
    let rig = Rig::new();
    let s = rig.drive("a");
    let remote = put(&s, 8).await;
    rig.limits.download.set_bytes_per_sec(CHUNK);
    let start = Instant::now();
    let len = 8 * CHUNK;
    assert_eq!(
        s.get_range(&remote, 0, len).await.unwrap().len() as u64,
        len
    );
    // getFile moves the same 512 KiB grid, so it paces like sending
    assert_eq!(secs(start), 7);
}

#[tokio::test(start_paused = true)]
async fn all_drives_share_one_limit() {
    let rig = Rig::new();
    let (a, b) = (rig.drive("a"), rig.drive("b"));
    rig.limits.upload.set_bytes_per_sec(CHUNK);
    let start = Instant::now();
    tokio::join!(put(&a, 4), put(&b, 4));
    assert_eq!(secs(start), 7);
}

#[tokio::test(start_paused = true)]
async fn an_idle_time_earns_no_burst() {
    let rig = Rig::new();
    let s = rig.drive("a");
    rig.limits.upload.set_bytes_per_sec(CHUNK);
    put(&s, 1).await;
    tokio::time::sleep(Duration::from_secs(100)).await;
    let start = Instant::now();
    put(&s, 4).await;
    assert_eq!(secs(start), 3);
}

/// Far below one chunk per second: a chunk waits longer than its timeout and than the
/// operation's whole deadline, and neither may notice.
#[tokio::test(start_paused = true)]
async fn a_chosen_wait_is_never_a_timeout_or_a_retry() {
    let rig = Rig::new();
    let s = rig.drive("a");
    rig.limits.upload.set_bytes_per_sec(1024);
    rig.limits.download.set_bytes_per_sec(1024);
    let start = Instant::now();
    let remote = put(&s, 3).await;
    assert_eq!(secs(start), 1024);
    let start = Instant::now();
    s.get_range(&remote, 0, CHUNK).await.unwrap();
    s.get_range(&remote, CHUNK, CHUNK).await.unwrap();
    assert_eq!(secs(start), 512);
    assert_eq!(rig.t.calls("save_file_part"), 3);
    assert_eq!(rig.t.calls("get_file"), 2);
    assert_eq!(rig.t.main_stalls(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_new_or_removed_limit_reaches_a_chunk_already_waiting() {
    for (rate, expected) in [(CHUNK, 10), (0, 10)] {
        let rig = Rig::new();
        let s = rig.drive("a");
        rig.limits.upload.set_bytes_per_sec(1);
        let start = Instant::now();
        let change = async {
            tokio::time::sleep(Duration::from_secs(10)).await;
            rig.limits.upload.set_bytes_per_sec(rate);
        };
        tokio::join!(put(&s, 2), change);
        assert_eq!(secs(start), expected, "new rate {rate}");
    }
}

#[tokio::test(start_paused = true)]
async fn cancelling_ends_a_wait_at_once() {
    for download in [false, true] {
        let rig = Rig::new();
        let s = rig.drive("a");
        let remote = put(&s, 4).await;
        let limit = if download {
            &rig.limits.download
        } else {
            &rig.limits.upload
        };
        limit.set_bytes_per_sec(1);
        let start = Instant::now();
        let work = async {
            if download {
                s.get_range(&remote, 0, 4 * CHUNK).await.map(|_| ())
            } else {
                let data = vec![1u8; (2 * CHUNK) as usize];
                s.put_part(data.len() as u64, &data[..]).await.map(|_| ())
            }
        };
        let stop = async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            rig.cancel.cancel();
        };
        let (result, ()) = tokio::join!(work, stop);
        assert!(result.unwrap_err().transient, "download {download}");
        assert_eq!(secs(start), 5, "download {download}");
    }
}

/// A file part waiting for its turn must not hold back the file list: catalog snapshots are
/// neither limited nor kept behind the parts that are.
#[tokio::test(start_paused = true)]
async fn the_catalog_is_not_limited() {
    let rig = Rig::new();
    let s = rig.drive("a");
    rig.limits.upload.set_bytes_per_sec(1);
    rig.limits.download.set_bytes_per_sec(1);
    let waiting = {
        let s = s.clone();
        tokio::spawn(async move { put(&s, 16).await })
    };
    tokio::time::sleep(Duration::from_secs(1)).await;
    let start = Instant::now();
    let snapshot = vec![3u8; (2 * CHUNK) as usize];
    let (message, _) = s
        .put_tagged("snapshot", snapshot.len() as u64, &snapshot[..])
        .await
        .unwrap();
    assert_eq!(
        s.read_range(message.id, 0, 2 * CHUNK).await.unwrap(),
        snapshot
    );
    assert_eq!(secs(start), 0);
    waiting.abort();
}

/// A timer wakes on a tick, a millisecond here and about 15 on Windows: what a wait overshot
/// must not be lost, or a high limit runs far below the number chosen.
#[tokio::test(start_paused = true)]
async fn a_late_timer_does_not_lower_the_rate() {
    let limit = crate::limiter::RateLimiter::default();
    // 3 bytes at 2000 a second: one grant every 1.5 ms
    limit.set_bytes_per_sec(2000);
    let start = Instant::now();
    for _ in 0..101 {
        limit.take(3).await;
    }
    let taken = start.elapsed();
    assert!(taken >= Duration::from_millis(150), "{taken:?}");
    assert!(taken < Duration::from_millis(160), "{taken:?}");
}

/// The volume's attempt budget counts time without progress, not the wait for the person's limit:
/// eight chunks, one every thousand seconds, take about two budgets.
#[tokio::test(start_paused = true)]
async fn a_file_held_back_past_the_attempt_budget_is_still_sent() {
    use telefs_core::volume::{UploadOutcome, Volume, VolumeConfig};
    let rig = Rig::new();
    let dir = tempfile::tempdir().unwrap();
    let vol = Volume::open(
        dir.path(),
        Arc::new(rig.drive("a")),
        VolumeConfig::default(),
    )
    .unwrap();
    let h = vol.create("/slow.bin").unwrap();
    vol.write(h, 0, &vec![7; 8 * CHUNK as usize]).await.unwrap();
    vol.close(h).unwrap();
    rig.limits.upload.set_bytes_per_sec(CHUNK / 1000);

    let start = Instant::now();
    let report = vol.process_next().await.unwrap().unwrap();

    assert!(start.elapsed() > telefs_core::queue::ATTEMPT_BUDGET);
    assert_eq!(report.outcome, UploadOutcome::Confirmed);
    assert_eq!(rig.t.calls("save_file_part"), 8);
}
