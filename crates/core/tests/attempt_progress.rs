//! The attempt budget is time without progress. An upload that keeps moving is never cut, however
//! long it takes (a slow line or a speed limit, a wait for its turn, a slow read-back), and one
//! that stops moving still is.

mod common;

use common::*;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use telefs_core::error::StorageError;
use telefs_core::queue::ATTEMPT_BUDGET;
use telefs_core::storage::{Fault, MemoryStorage, Op, RemoteRef, RemoteStorage, UploadId};
use telefs_core::volume::{UploadOutcome, Volume, VolumeConfig};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::time::Instant;

const MIB: u64 = 1 << 20;
/// A part starting with this byte is taken and never answered.
const HANGS: u8 = b'!';

/// A remote that takes bytes 100 at a time at a steady, slow pace, as a slow line or a speed
/// limit does.
#[derive(Default)]
struct SlowLine {
    inner: MemoryStorage,
    /// Seconds each 100 bytes sent takes.
    send_secs: AtomicU64,
    /// Seconds each read takes.
    read_secs: AtomicU64,
    /// The next part sent is refused.
    refuses: AtomicBool,
    /// Lookups of a part sent earlier are never answered.
    deaf: AtomicBool,
}

impl SlowLine {
    async fn pace(secs: &AtomicU64) {
        let secs = secs.load(Ordering::SeqCst);
        if secs > 0 {
            tokio::time::sleep(Duration::from_secs(secs)).await;
        }
    }
}

impl RemoteStorage for SlowLine {
    fn same_destination(&self, _a: Option<&str>, _b: Option<&str>) -> bool {
        true
    }

    async fn put_part<R: AsyncRead + Send + Unpin>(
        &self,
        len: u64,
        mut data: R,
    ) -> Result<RemoteRef, StorageError> {
        if self.refuses.swap(false, Ordering::SeqCst) {
            return Err(StorageError::transient("refused"));
        }
        let mut sent = Vec::new();
        let mut chunk = [0; 100];
        loop {
            let n = data
                .read(&mut chunk)
                .await
                .map_err(|e| StorageError::transient(e.to_string()))?;
            if n == 0 {
                break;
            }
            if sent.is_empty() && chunk[0] == HANGS {
                std::future::pending::<()>().await;
            }
            Self::pace(&self.send_secs).await;
            sent.extend_from_slice(&chunk[..n]);
        }
        self.inner.put_part(len, sent.as_slice()).await
    }

    async fn resolve_part_upload(&self, _id: UploadId) -> Result<Option<RemoteRef>, StorageError> {
        if self.deaf.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        Ok(None)
    }

    async fn get_range(
        &self,
        r: &RemoteRef,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>, StorageError> {
        Self::pace(&self.read_secs).await;
        self.inner.get_range(r, offset, len).await
    }

    async fn delete(&self, r: &RemoteRef) -> Result<(), StorageError> {
        self.inner.delete(r).await
    }
}

fn open(dir: &Path, send_secs: u64, cfg: VolumeConfig) -> (Volume<SlowLine>, Arc<SlowLine>) {
    let storage = Arc::new(SlowLine::default());
    storage.send_secs.store(send_secs, Ordering::SeqCst);
    let vol = Volume::open(dir, storage.clone(), cfg).unwrap();
    (vol, storage)
}

async fn put_file<S: RemoteStorage>(vol: &Volume<S>, path: &str, data: &[u8]) {
    let h = vol.create(path).unwrap();
    vol.write(h, 0, data).await.unwrap();
    vol.close(h).unwrap();
}

/// 5000 bytes at 100 bytes per 120 s: 100 minutes for one part.
#[tokio::test(start_paused = true)]
async fn a_part_slower_than_the_budget_is_sent_in_one_attempt() {
    let dir = tempfile::tempdir().unwrap();
    let (vol, _) = open(dir.path(), 120, config(10_000, MIB));
    put_file(&vol, "/slow.bin", &[7; 5000]).await;

    let start = Instant::now();
    let report = vol.process_next().await.unwrap().unwrap();

    assert!(start.elapsed() > ATTEMPT_BUDGET);
    assert_eq!(report.outcome, UploadOutcome::Confirmed);
}

/// One upload slot: the second file waits more than a budget while the first moves.
#[tokio::test(start_paused = true)]
async fn waiting_for_a_turn_behind_a_moving_upload_costs_no_budget() {
    let mut cfg = config(10_000, MIB);
    cfg.max_remote_concurrency = 1;
    let dir = tempfile::tempdir().unwrap();
    let (vol, _) = open(dir.path(), 150, cfg);
    put_file(&vol, "/a.bin", &[7; 3000]).await;
    put_file(&vol, "/b.bin", &[8; 3000]).await;

    let reports = vol.run_uploads(2).await.unwrap();

    assert_eq!(reports.len(), 2, "{reports:?}");
    assert!(
        reports
            .iter()
            .all(|r| r.outcome == UploadOutcome::Confirmed),
        "{reports:?}"
    );
}

/// What another upload moves does not keep a hung one alive.
#[tokio::test(start_paused = true)]
async fn a_stuck_upload_is_cut_while_another_one_moves() {
    let dir = tempfile::tempdir().unwrap();
    let (vol, _) = open(dir.path(), 400, config(10_000, MIB));
    // the larger file is claimed first
    put_file(&vol, "/moving.bin", &[7; 3000]).await;
    put_file(&vol, "/stuck.bin", &[HANGS; 1000]).await;

    let start = Instant::now();
    let (moving, stuck) = tokio::join!(
        async {
            let report = vol.process_next().await.unwrap().unwrap();
            (report, start.elapsed())
        },
        async {
            let report = vol.process_next().await.unwrap().unwrap();
            (report, start.elapsed())
        }
    );

    assert_eq!(stuck.0.outcome, UploadOutcome::Retry);
    assert!(stuck.1 < ATTEMPT_BUDGET * 2, "cut only after {:?}", stuck.1);
    assert_eq!(moving.0.outcome, UploadOutcome::Confirmed);
    assert!(stuck.1 < moving.1, "the moving upload was still going");
}

/// A job asking the remote about its earlier send is not waiting for a turn.
#[tokio::test(start_paused = true)]
async fn a_lookup_that_never_answers_is_cut_while_another_upload_moves() {
    let dir = tempfile::tempdir().unwrap();
    let (vol, storage) = open(dir.path(), 400, config(10_000, MIB));
    storage.refuses.store(true, Ordering::SeqCst);
    put_file(&vol, "/asked.bin", &[9; 1000]).await;
    let first = vol.process_next().await.unwrap().unwrap();
    assert_eq!(first.outcome, UploadOutcome::Retry);
    storage.deaf.store(true, Ordering::SeqCst);
    // the larger file is claimed first
    put_file(&vol, "/moving.bin", &[7; 3000]).await;

    let start = Instant::now();
    let (moving, asked) = tokio::join!(vol.process_next(), async {
        let report = vol.process_next().await.unwrap().unwrap();
        (report, start.elapsed())
    });

    assert_eq!(asked.0.outcome, UploadOutcome::Retry);
    assert!(asked.1 < ATTEMPT_BUDGET * 2, "cut only after {:?}", asked.1);
    assert_eq!(moving.unwrap().unwrap().outcome, UploadOutcome::Confirmed);
}

/// Nine failures, more than the four attempts allowed, but a part is confirmed between them.
#[tokio::test]
async fn confirmed_parts_start_the_attempts_over() {
    let mut cfg = config(1000, MIB);
    cfg.max_remote_concurrency = 1;
    let fx = Fx::with_config(cfg);
    for n in 1..10 {
        fx.storage.fail_nth(Op::Put, 2 * n, Fault::Transient);
    }
    fx.put_file("/flaky.bin", &pattern(10_000)).await;

    let mut outcome = UploadOutcome::Retry;
    for _ in 0..10 {
        outcome = fx.vol.process_next().await.unwrap().unwrap().outcome;
        if outcome != UploadOutcome::Retry {
            break;
        }
    }

    assert_eq!(outcome, UploadOutcome::Confirmed);
}

/// With upload checking on, each part is read back, and that is paced by the limit too.
#[tokio::test(start_paused = true)]
async fn reading_a_part_back_slowly_is_progress() {
    let mut cfg = config(16 * MIB, 64 * MIB);
    cfg.block_size = MIB;
    let dir = tempfile::tempdir().unwrap();
    let (vol, storage) = open(dir.path(), 0, cfg);
    vol.set_verify_uploads(true);
    // read back 4 MiB at a time: three reads
    storage.read_secs.store(2000, Ordering::SeqCst);
    put_file(&vol, "/checked.bin", &vec![7; 12 * MIB as usize]).await;

    let start = Instant::now();
    let report = vol.process_next().await.unwrap().unwrap();

    assert!(start.elapsed() > ATTEMPT_BUDGET);
    assert_eq!(report.outcome, UploadOutcome::Confirmed);
}

/// A document of small files on a slow line.
#[tokio::test(start_paused = true)]
async fn a_bundle_slower_than_the_budget_is_sent() {
    let dir = tempfile::tempdir().unwrap();
    let (vol, storage) = open(dir.path(), 200, config(32 * MIB, MIB));
    vol.set_bundle_limit(MIB);
    for byte in 1..=3 {
        put_file(&vol, &format!("/f{byte}"), &[byte; 1000]).await;
    }

    let start = Instant::now();
    let reports = vol.run_uploads(1).await.unwrap();

    assert!(start.elapsed() > ATTEMPT_BUDGET);
    assert_eq!(reports.len(), 3, "{reports:?}");
    assert!(
        reports
            .iter()
            .all(|r| r.outcome == UploadOutcome::Confirmed),
        "{reports:?}"
    );
    assert_eq!(storage.inner.calls(Op::Put), 1);
}

/// The rewrite of a mostly dead document is an upload too: cut every time, it never happens.
#[tokio::test(start_paused = true)]
async fn a_slow_compaction_finishes() {
    let dir = tempfile::tempdir().unwrap();
    let (vol, storage) = open(dir.path(), 0, config(32 * MIB, MIB));
    vol.set_bundle_limit(MIB);
    for byte in 1..=8 {
        put_file(&vol, &format!("/f{byte}"), &[byte; 1000]).await;
    }
    vol.run_uploads(1).await.unwrap();
    for byte in 1..=7 {
        vol.delete(&format!("/f{byte}")).unwrap();
    }
    vol.purge_tombstones().unwrap();
    // 1000 bytes are left: 100 minutes to send
    storage.send_secs.store(600, Ordering::SeqCst);

    vol.process_deletions(10).await.unwrap();

    assert_eq!(
        storage.inner.calls(Op::Put),
        2,
        "the survivor was sent again"
    );
}
