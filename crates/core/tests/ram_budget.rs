//! Volumes that share one RAM budget: together they never hold more RAM than its limit, and a
//! writer refused for RAM that another volume holds waits for that volume's uploads.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use telefs_core::cache::RamBudget;
use telefs_core::error::{CoreError, Result};
use telefs_core::queue::QueueConfig;
use telefs_core::storage::{Fault, MemoryStorage, Op};
use telefs_core::volume::{UploadOutcome, Volume, VolumeConfig};
use tokio::task::JoinHandle;

const MIB: u64 = 1 << 20;
const SMALL_LIMIT: u64 = MIB;
const SMALL_PART: u64 = 256 << 10;
const SMALL_BLOCK: u64 = 64 << 10;
const SMALL_FILE: u64 = 32 << 10;
const SMALL_FILE_COUNT: usize = 224;
/// The shared budget. Either volume could take all of it on its own.
const LIMIT: u64 = 3 * MIB;
/// Longest a test waits for a writer that the held uploads keep back.
const PATIENCE: Duration = Duration::from_secs(20);
/// Longest the writers of a RAM pressure test may go without a new step (a remote put or a
/// closed file). A step is a few disk syncs, so a busy machine slows it but does not stop it.
const IDLE_LIMIT: Duration = Duration::from_secs(10);
/// Ceiling for writers that keep stepping and never end.
const RUN_LIMIT: Duration = Duration::from_secs(180);

type Vol = Volume<MemoryStorage>;

fn config(budget: &Arc<RamBudget>) -> VolumeConfig {
    VolumeConfig {
        cache_limit: 64 * MIB,
        staging_limit: Some(LIMIT),
        memory_staging: true,
        part_size: MIB,
        block_size: MIB,
        queue: QueueConfig {
            retry_base: Duration::ZERO,
            max_attempts: 4,
        },
        // a writer that waits for RAM gives up after this, so a regression fails in seconds
        stall_timeout: Duration::from_secs(10),
        ram_budget: Some(budget.clone()),
        ..VolumeConfig::default()
    }
}

fn small_config(budget: &Arc<RamBudget>) -> VolumeConfig {
    VolumeConfig {
        staging_limit: Some(SMALL_LIMIT),
        part_size: SMALL_PART,
        block_size: SMALL_BLOCK,
        ..config(budget)
    }
}

/// A volume whose remote holds every upload until its gate opens.
fn held_volume(root: &Path, budget: &Arc<RamBudget>) -> (Vol, Arc<MemoryStorage>) {
    let storage = Arc::new(MemoryStorage::new());
    storage.close_gate(Op::Put);
    let vol = Volume::open(root, storage.clone(), config(budget)).unwrap();
    (vol, storage)
}

fn small_volume(root: &Path, budget: &Arc<RamBudget>, storage: Arc<MemoryStorage>) -> Vol {
    Volume::open(root, storage, small_config(budget)).unwrap()
}

/// Run `work`, giving up (`None`) once `steps` stays unchanged for [`IDLE_LIMIT`].
async fn while_progressing<T>(steps: impl Fn() -> u64, work: impl Future<Output = T>) -> Option<T> {
    let mut work = std::pin::pin!(work);
    let started = Instant::now();
    let (mut seen, mut since) = (steps(), started);
    while since.elapsed() < IDLE_LIMIT && started.elapsed() < RUN_LIMIT {
        if let Ok(out) = tokio::time::timeout(Duration::from_millis(100), &mut work).await {
            return Some(out);
        }
        if steps() != seen {
            (seen, since) = (steps(), Instant::now());
        }
    }
    None
}

fn ram(vol: &Vol) -> u64 {
    vol.memory_staging_stats().0
}

/// Write `len` bytes of `fill` to a new file of `vol` and close it, so it is queued for upload,
/// in the background.
fn write_in_background(vol: &Vol, path: &str, fill: u8, len: u64) -> JoinHandle<Result<()>> {
    let handle = vol.create(path).unwrap();
    let vol = vol.clone();
    tokio::spawn(async move {
        vol.write(handle, 0, &vec![fill; len as usize]).await?;
        vol.close(handle)
    })
}

/// Let the held uploads of a volume go through, and wait until the queued files are confirmed.
async fn upload_all(vol: &Vol, storage: &MemoryStorage) {
    storage.open_gate(Op::Put);
    let reports = vol.run_uploads(2).await.unwrap();
    assert!(!reports.is_empty(), "a closed file is queued for upload");
    assert!(
        reports
            .iter()
            .all(|r| r.outcome == UploadOutcome::Confirmed)
    );
}

/// Upload whatever is still queued and wait until it is confirmed.
async fn drain(vol: &Vol) {
    let reports = vol.run_uploads(2).await.unwrap();
    assert!(
        reports
            .iter()
            .all(|r| r.outcome == UploadOutcome::Confirmed)
    );
}

#[tokio::test]
async fn two_volumes_writing_at_once_never_hold_more_ram_than_the_shared_budget() {
    let budget = RamBudget::new(LIMIT);
    let dir = tempfile::tempdir().unwrap();
    let (a, store_a) = held_volume(&dir.path().join("a"), &budget);
    let (b, store_b) = held_volume(&dir.path().join("b"), &budget);
    let writing_a = write_in_background(&a, "/a.bin", 1, 3 * MIB);
    let writing_b = write_in_background(&b, "/b.bin", 2, 3 * MIB);

    // Nothing leaves RAM while the uploads are held: sample what the two volumes hold together.
    let mut peak = 0;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(10)).await;
        peak = peak.max(ram(&a) + ram(&b));
    }
    assert!(
        peak <= LIMIT,
        "the two volumes held {peak} bytes of RAM together, above the shared budget of {LIMIT}"
    );

    // The held uploads go through, and each volume keeps uploading what it has closed, as the
    // agent's own upload loop does. A writer frees RAM by uploading its own complete parts too.
    store_a.open_gate(Op::Put);
    store_b.open_gate(Op::Put);
    let stop = Arc::new(AtomicBool::new(false));
    let uploaders: Vec<_> = [a.clone(), b.clone()]
        .into_iter()
        .map(|vol| {
            let stop = stop.clone();
            tokio::spawn(async move {
                while !stop.load(Ordering::Acquire) {
                    vol.run_uploads(2).await?;
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Ok::<(), CoreError>(())
            })
        })
        .collect();
    for writing in [writing_a, writing_b] {
        tokio::time::timeout(PATIENCE, writing)
            .await
            .expect("the write ends")
            .unwrap()
            .expect("the write succeeds once the uploads free RAM");
    }
    stop.store(true, Ordering::Release);
    for uploader in uploaders {
        uploader.await.unwrap().unwrap();
    }
    drain(&a).await;
    drain(&b).await;
    assert_eq!(budget.used(), 0, "every uploaded block gave its RAM back");
}

#[tokio::test]
async fn a_writer_refused_for_ram_another_volume_holds_waits_for_its_uploads() {
    let budget = RamBudget::new(LIMIT);
    let dir = tempfile::tempdir().unwrap();
    let (a, store_a) = held_volume(&dir.path().join("a"), &budget);
    let (b, store_b) = held_volume(&dir.path().join("b"), &budget);
    write_in_background(&a, "/a.bin", 1, LIMIT)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ram(&a), LIMIT, "A takes the whole budget, its uploads held");

    // Half a block: B has no complete part of its own that it could upload to make room.
    let writing_b = write_in_background(&b, "/b.bin", 2, MIB / 2);
    tokio::time::sleep(Duration::from_millis(300)).await;

    upload_all(&a, &store_a).await;
    assert_eq!(ram(&a), 0, "A's confirmed uploads gave its RAM back");
    let written = tokio::time::timeout(PATIENCE, writing_b)
        .await
        .expect("B's write ends")
        .unwrap();
    written.expect("B waits for A's uploads to free RAM instead of failing");
    upload_all(&b, &store_b).await;
    assert_eq!(budget.used(), 0);
}

/// The budget is not full, yet it cannot take what B writes: A's 2 MiB leave 1 MiB of the 3 MiB
/// budget, so B's 2 MiB must wait for A's uploads just as a writer facing a full budget does.
#[tokio::test]
async fn a_writer_short_of_the_shared_budget_waits_even_when_the_budget_is_not_full() {
    let budget = RamBudget::new(LIMIT);
    let dir = tempfile::tempdir().unwrap();
    let (a, store_a) = held_volume(&dir.path().join("a"), &budget);
    let (b, store_b) = held_volume(&dir.path().join("b"), &budget);
    write_in_background(&a, "/a.bin", 1, 2 * MIB)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        ram(&a),
        2 * MIB,
        "A holds 2 MiB of the 3 MiB budget, its uploads held"
    );

    let writing_b = write_in_background(&b, "/b.bin", 2, 2 * MIB);
    tokio::time::sleep(Duration::from_millis(300)).await;

    upload_all(&a, &store_a).await;
    assert_eq!(ram(&a), 0, "A's confirmed uploads gave its RAM back");
    tokio::time::timeout(PATIENCE, writing_b)
        .await
        .expect("B's write ends")
        .unwrap()
        .expect("B waits for A's uploads instead of failing with NoSpace");
    upload_all(&b, &store_b).await;
    assert_eq!(budget.used(), 0);
}

/// A write that makes a whole block resident takes that block's RAM, not only the bytes written:
/// B's 100 bytes make a 1 MiB block resident, and the 0.5 MiB left in the budget cannot take it.
/// B must wait for A's uploads, which free RAM, rather than fail with NoSpace.
#[tokio::test]
async fn a_small_write_that_makes_a_whole_block_resident_waits_for_that_blocks_ram() {
    let budget = RamBudget::new(LIMIT);
    let dir = tempfile::tempdir().unwrap();
    let (a, store_a) = held_volume(&dir.path().join("a"), &budget);
    let (b, store_b) = held_volume(&dir.path().join("b"), &budget);
    write_in_background(&a, "/a.bin", 1, 2 * MIB + MIB / 2)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        ram(&a),
        2 * MIB + MIB / 2,
        "A holds 2.5 MiB of the 3 MiB budget, its uploads held"
    );

    // One whole block long and not in RAM: the 100 bytes written make that block resident.
    let handle = b.create("/b.bin").unwrap();
    let writing_b = {
        let b = b.clone();
        tokio::spawn(async move {
            b.truncate(handle, MIB).await?;
            b.write(handle, 0, &[2u8; 100]).await?;
            b.close(handle)
        })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;

    upload_all(&a, &store_a).await;
    assert_eq!(ram(&a), 0, "A's confirmed uploads gave its RAM back");
    tokio::time::timeout(PATIENCE, writing_b)
        .await
        .expect("B's write ends")
        .unwrap()
        .expect("B waits for RAM for the whole block instead of failing with NoSpace");
    upload_all(&b, &store_b).await;
    assert_eq!(budget.used(), 0);
}

#[tokio::test]
async fn a_large_single_write_after_preallocation_streams_through_the_ram_budget() {
    let budget = RamBudget::new(LIMIT);
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(MemoryStorage::new());
    let vol = Volume::open(&dir.path().join("volume"), storage.clone(), config(&budget)).unwrap();
    let handle = vol.create("/large.bin").unwrap();
    let len = 7 * LIMIT;
    let data = vec![0x5a; len as usize];

    vol.truncate(handle, len).await.unwrap();
    assert_eq!(ram(&vol), 0, "pre-sizing must not reserve RAM");
    vol.write(handle, 0, &data)
        .await
        .expect("a large write is back-pressured until uploads free RAM");

    assert!(
        storage.calls(Op::Put) > 0,
        "writing starts uploads before close"
    );
    assert!(ram(&vol) <= LIMIT);
    assert!(
        vol.memory_staging_stats().1 <= LIMIT,
        "RAM peak exceeds the configured buffer"
    );
    assert_eq!(vol.stats().unwrap().storage.local_write_staging_bytes, 0);
    assert_eq!(vol.sync_counters().file_fsyncs, 0);

    vol.close(handle).unwrap();
    let reports = vol.run_uploads(2).await.unwrap();
    assert!(
        reports
            .iter()
            .all(|report| report.outcome == UploadOutcome::Confirmed)
    );
    let handle = vol.open_file("/large.bin").unwrap();
    assert_eq!(vol.read(handle, 0, data.len()).await.unwrap(), data);
}

#[tokio::test]
async fn a_slow_upload_can_take_longer_than_stall_timeout_without_failing_the_write() {
    let budget = RamBudget::new(LIMIT);
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(MemoryStorage::new());
    storage.set_throughput(8 * MIB);
    let mut cfg = config(&budget);
    cfg.stall_timeout = Duration::from_millis(10);
    cfg.max_remote_concurrency = 1;
    let vol = Volume::open(&dir.path().join("volume"), storage.clone(), cfg).unwrap();
    let handle = vol.create("/slow.bin").unwrap();
    let len = 7 * LIMIT;
    let data = vec![0x37; len as usize];
    vol.truncate(handle, len).await.unwrap();

    let started = std::time::Instant::now();
    vol.write(handle, 0, &data)
        .await
        .expect("progressing uploads must not be limited by total stall time");
    assert!(started.elapsed() > Duration::from_millis(10));
    assert!(ram(&vol) <= LIMIT);
    assert!(vol.memory_staging_stats().1 <= LIMIT);

    vol.close(handle).unwrap();
    let reports = vol.run_uploads(1).await.unwrap();
    assert!(
        reports
            .iter()
            .all(|report| report.outcome == UploadOutcome::Confirmed)
    );
    let handle = vol.open_file("/slow.bin").unwrap();
    assert_eq!(vol.read(handle, 0, data.len()).await.unwrap(), data);
}

#[tokio::test]
async fn a_writer_waits_through_a_temporary_network_outage_and_resumes() {
    let budget = RamBudget::new(LIMIT);
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(MemoryStorage::new());
    storage.close_gate(Op::Put);
    let mut cfg = config(&budget);
    cfg.stall_timeout = Duration::from_millis(10);
    let vol = Volume::open(&dir.path().join("volume"), storage.clone(), cfg).unwrap();
    let handle = vol.create("/recover.bin").unwrap();
    let len = 7 * LIMIT;
    let data = vec![0x68; len as usize];
    vol.truncate(handle, len).await.unwrap();

    let writer = {
        let vol = vol.clone();
        let write_data = data.clone();
        tokio::spawn(async move { vol.write(handle, 0, &write_data).await })
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while storage.calls(Op::Put) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("a complete part starts uploading before the buffer fills");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !writer.is_finished(),
        "the writer waits while the remote is down"
    );

    storage.open_gate(Op::Put);
    tokio::time::timeout(Duration::from_secs(10), writer)
        .await
        .expect("the write resumes when the network returns")
        .unwrap()
        .unwrap();
    assert!(ram(&vol) <= LIMIT);
    assert!(vol.memory_staging_stats().1 <= LIMIT);

    vol.close(handle).unwrap();
    let reports = vol.run_uploads(2).await.unwrap();
    assert!(
        reports
            .iter()
            .all(|report| report.outcome == UploadOutcome::Confirmed)
    );
    let handle = vol.open_file("/recover.bin").unwrap();
    assert_eq!(vol.read(handle, 0, data.len()).await.unwrap(), data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_large_writes_share_the_ram_limit_and_all_finish() {
    let budget = RamBudget::new(LIMIT);
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(MemoryStorage::new());
    let vol = Volume::open(&dir.path().join("volume"), storage.clone(), config(&budget)).unwrap();
    let len = 7 * LIMIT;
    let mut files = Vec::new();
    for i in 0..4u8 {
        let path = format!("/concurrent-{i}.bin");
        let handle = vol.create(&path).unwrap();
        let data = vec![0x20 + i; len as usize];
        vol.truncate(handle, len).await.unwrap();
        files.push((path, handle, data));
    }

    let writers: Vec<_> = files
        .iter()
        .map(|(_, handle, data)| {
            let vol = vol.clone();
            let handle = *handle;
            let data = data.clone();
            tokio::spawn(async move { vol.write(handle, 0, &data).await })
        })
        .collect();
    for writer in writers {
        tokio::time::timeout(Duration::from_secs(20), writer)
            .await
            .expect("each concurrent write eventually gets RAM room")
            .unwrap()
            .unwrap();
    }
    assert!(ram(&vol) <= LIMIT);
    assert!(vol.memory_staging_stats().1 <= LIMIT);

    for (_, handle, _) in &files {
        vol.close(*handle).unwrap();
    }
    let reports = vol.run_uploads(4).await.unwrap();
    assert!(
        reports
            .iter()
            .all(|report| report.outcome == UploadOutcome::Confirmed)
    );
    for (path, _, data) in files {
        let handle = vol.open_file(&path).unwrap();
        assert_eq!(
            vol.read(handle, 0, data.len()).await.unwrap(),
            data,
            "{path}"
        );
    }
}

// The clock is paused: it only moves when the writer is waiting on a timer, so the time asserted
// below does not depend on how fast this machine is.
#[tokio::test(start_paused = true)]
async fn queued_files_without_complete_parts_are_uploaded_to_make_room() {
    let budget = RamBudget::new(LIMIT);
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(MemoryStorage::new());
    let mut cfg = config(&budget);
    cfg.block_size = MIB / 2;
    cfg.stall_timeout = Duration::from_secs(30);
    let vol = Volume::open(&dir.path().join("volume"), storage.clone(), cfg).unwrap();

    let mut files = Vec::new();
    for i in 0..6 {
        let path = format!("/partial-{i}.bin");
        let handle = vol.create(&path).unwrap();
        let data = vec![i as u8; (MIB / 2) as usize];
        vol.write(handle, 0, &data).await.unwrap();
        vol.close(handle).unwrap();
        files.push((path, data));
    }
    assert_eq!(ram(&vol), LIMIT);
    let handle = vol.create("/blocked.bin").unwrap();
    let started = tokio::time::Instant::now();
    let data = vec![0xff; (MIB / 2) as usize];
    vol.write(handle, 0, &data)
        .await
        .expect("queued small files must be sent before returning NoSpace");

    assert_eq!(
        started.elapsed(),
        Duration::ZERO,
        "the writer sends the queued files itself instead of waiting"
    );
    assert_eq!(
        storage.calls(Op::Put),
        1,
        "the writer resumes as soon as one queued upload frees enough RAM"
    );
    assert!(ram(&vol) <= LIMIT);
    assert!(vol.memory_staging_stats().1 <= LIMIT);
    vol.close(handle).unwrap();
    let reports = vol.run_uploads(8).await.unwrap();
    assert!(
        reports
            .iter()
            .all(|report| report.outcome == UploadOutcome::Confirmed)
    );
    files.push(("/blocked.bin".to_owned(), data));
    for (path, expected) in files {
        let handle = vol.open_file(&path).unwrap();
        assert_eq!(vol.read(handle, 0, expected.len()).await.unwrap(), expected);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_overlapping_writes_to_one_file_remain_whole_operations() {
    let budget = RamBudget::new(LIMIT);
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(MemoryStorage::new());
    let vol = Volume::open(&dir.path().join("volume"), storage.clone(), config(&budget)).unwrap();
    let handle = vol.create("/overlap.bin").unwrap();
    let len = 7 * LIMIT;
    let first = vec![0x17; len as usize];
    let second = vec![0xa6; len as usize];
    vol.truncate(handle, len).await.unwrap();

    let ready = Arc::new(tokio::sync::Barrier::new(3));
    let writes: Vec<_> = [first.clone(), second.clone()]
        .into_iter()
        .map(|data| {
            let (vol, ready) = (vol.clone(), ready.clone());
            tokio::spawn(async move {
                ready.wait().await;
                vol.write(handle, 0, &data).await
            })
        })
        .collect();
    ready.wait().await;
    for write in writes {
        tokio::time::timeout(Duration::from_secs(20), write)
            .await
            .expect("the per-file writer finishes")
            .unwrap()
            .unwrap();
    }

    vol.close(handle).unwrap();
    let reports = vol.run_uploads(4).await.unwrap();
    assert!(
        reports
            .iter()
            .all(|report| report.outcome == UploadOutcome::Confirmed)
    );
    let handle = vol.open_file("/overlap.bin").unwrap();
    let got = vol.read(handle, 0, len as usize).await.unwrap();
    assert!(
        got == first || got == second,
        "overlapping writes were interleaved"
    );
    assert!(ram(&vol) <= LIMIT);
    assert!(vol.memory_staging_stats().1 <= LIMIT);
}

#[tokio::test]
async fn a_permanent_upload_failure_keeps_the_accepted_prefix_and_its_error_kind() {
    let budget = RamBudget::new(LIMIT);
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(MemoryStorage::new());
    storage.fail_next(Op::Put, 1, telefs_core::storage::Fault::Permanent);
    let vol = Volume::open(&dir.path().join("volume"), storage, config(&budget)).unwrap();
    let handle = vol.create("/failed.bin").unwrap();
    let len = 7 * LIMIT;
    let data = vec![0x4c; len as usize];
    vol.truncate(handle, len).await.unwrap();

    let error = vol.write(handle, 0, &data).await.unwrap_err();
    assert_eq!(
        error.kind(),
        telefs_core::error::ErrorKind::StoragePermanent
    );
    let mut expected = vec![0; len as usize];
    expected[..(3 * MIB) as usize].fill(0x4c);
    assert_eq!(vol.read(handle, 0, len as usize).await.unwrap(), expected);
    assert!(ram(&vol) <= LIMIT);
    assert!(vol.memory_staging_stats().1 <= LIMIT);
}

#[tokio::test]
async fn quiescing_cancels_a_buffer_wait_and_does_not_block_reads() {
    let budget = RamBudget::new(LIMIT);
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(MemoryStorage::new());
    storage.close_gate(Op::Put);
    let mut cfg = config(&budget);
    cfg.stall_timeout = Duration::from_millis(10);
    let vol = Volume::open(&dir.path().join("volume"), storage.clone(), cfg).unwrap();
    let handle = vol.create("/cancel.bin").unwrap();
    let len = 7 * LIMIT;
    let data = vec![0x73; len as usize];
    vol.truncate(handle, len).await.unwrap();
    let writing = {
        let vol = vol.clone();
        tokio::spawn(async move { vol.write(handle, 0, &data).await })
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while storage.calls(Op::Put) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the writer reaches upload backpressure");
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), vol.read(handle, len - 512, 512))
            .await
            .expect("a buffer wait does not hold the read path")
            .unwrap(),
        vec![0; 512]
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), vol.read(handle, 0, 512))
            .await
            .expect("a waiting write does not hold the read path")
            .unwrap(),
        vec![0x73; 512]
    );

    vol.quiesce();
    let error = tokio::time::timeout(Duration::from_secs(2), writing)
        .await
        .expect("quiesce releases the waiting write")
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind(), telefs_core::error::ErrorKind::Cancelled);
    assert!(
        ram(&vol) > 0,
        "unconfirmed partial write bytes remain in RAM"
    );
    storage.open_gate(Op::Put);
    vol.stop_part_uploads(Duration::from_secs(5)).await;
    assert!(ram(&vol) <= LIMIT);
    assert!(vol.memory_staging_stats().1 <= LIMIT);
    assert_eq!(vol.stats().unwrap().storage.local_write_staging_bytes, 0);
}

#[tokio::test]
async fn many_closed_small_files_are_uploaded_to_make_ram_room() {
    let budget = RamBudget::new(SMALL_LIMIT);
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(MemoryStorage::new());
    storage.fail_next(Op::Put, 6, Fault::Transient);
    let vol = small_volume(&dir.path().join("volume"), &budget, storage.clone());
    let mut files = Vec::new();

    for index in 0..SMALL_FILE_COUNT {
        let path = format!("/small-{index}.bin");
        let handle = vol.create(&path).unwrap();
        let data = vec![index as u8; SMALL_FILE as usize];
        vol.write(handle, 0, &data)
            .await
            .expect("closed small files must drain the RAM queue");
        vol.close(handle).unwrap();
        files.push((path, data));
    }

    assert!(
        storage.calls(Op::Put) > 0,
        "buffer pressure starts queued uploads"
    );
    assert!(ram(&vol) <= SMALL_LIMIT);
    assert!(vol.memory_staging_stats().1 <= SMALL_LIMIT);
    let reports = vol.run_uploads(8).await.unwrap();
    assert!(
        reports
            .iter()
            .all(|report| report.outcome == UploadOutcome::Confirmed)
    );
    for (path, expected) in files {
        let handle = vol.open_file(&path).unwrap();
        assert_eq!(vol.read(handle, 0, expected.len()).await.unwrap(), expected);
    }
    assert_eq!(vol.stats().unwrap().storage.local_write_staging_bytes, 0);
}

#[tokio::test]
async fn a_queued_small_file_uses_one_durable_attempt_commit_before_publish() {
    let budget = RamBudget::new(SMALL_LIMIT);
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(MemoryStorage::new());
    let vol = small_volume(&dir.path().join("volume"), &budget, storage);
    for index in 0..4 {
        let handle = vol.create(&format!("/small-{index}.bin")).unwrap();
        vol.write(handle, 0, &[index as u8; SMALL_FILE as usize])
            .await
            .unwrap();
        vol.close(handle).unwrap();
    }

    let before = vol.sync_counters();
    let reports = vol.run_uploads(4).await.unwrap();
    let after = vol.sync_counters();

    assert_eq!(reports.len(), 4);
    assert!(
        reports
            .iter()
            .all(|report| report.outcome == UploadOutcome::Confirmed)
    );
    assert_eq!(
        after.durable_commits - before.durable_commits,
        8,
        "each one-part upload needs one durable attempt record and one durable publish"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn several_writers_can_close_many_small_files_under_ram_pressure() {
    let budget = RamBudget::new(SMALL_LIMIT);
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(MemoryStorage::new());
    let vol = small_volume(&dir.path().join("volume"), &budget, storage.clone());
    let ready = Arc::new(tokio::sync::Barrier::new(5));
    let mut writers = tokio::task::JoinSet::new();
    let closed = Arc::new(AtomicU64::new(0));

    for worker in 0..4usize {
        let (vol, ready, closed) = (vol.clone(), ready.clone(), closed.clone());
        writers.spawn(async move {
            ready.wait().await;
            let mut files = Vec::new();
            for index in 0..(SMALL_FILE_COUNT / 4) {
                let path = format!("/small-{worker}-{index}.bin");
                let handle = vol.create(&path)?;
                let byte = (worker * 56 + index) as u8;
                let data = vec![byte; SMALL_FILE as usize];
                vol.write(handle, 0, &data).await?;
                vol.close(handle)?;
                closed.fetch_add(1, Ordering::Relaxed);
                files.push((path, data));
            }
            Ok::<_, CoreError>(files)
        });
    }
    ready.wait().await;

    let steps = || closed.load(Ordering::Relaxed) + storage.calls(Op::Put);
    let files = while_progressing(steps, async {
        let mut files = Vec::new();
        while let Some(outcome) = writers.join_next().await {
            files.extend(outcome.unwrap().unwrap());
        }
        files
    })
    .await
    .expect("concurrent small-file writers must make progress");
    assert_eq!(files.len(), SMALL_FILE_COUNT);
    assert!(storage.calls(Op::Put) > 0);
    assert!(ram(&vol) <= SMALL_LIMIT);
    assert!(vol.memory_staging_stats().1 <= SMALL_LIMIT);

    let reports = vol.run_uploads(8).await.unwrap();
    assert!(
        reports
            .iter()
            .all(|report| report.outcome == UploadOutcome::Confirmed)
    );
    for (path, expected) in files {
        let handle = vol.open_file(&path).unwrap();
        assert_eq!(vol.read(handle, 0, expected.len()).await.unwrap(), expected);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_volumes_do_not_deadlock_when_both_have_uploadable_parts() {
    let budget = RamBudget::new(SMALL_LIMIT);
    let dir = tempfile::tempdir().unwrap();
    let storage_a = Arc::new(MemoryStorage::new());
    let storage_b = Arc::new(MemoryStorage::new());
    let a = small_volume(&dir.path().join("a"), &budget, storage_a.clone());
    let b = small_volume(&dir.path().join("b"), &budget, storage_b.clone());
    let len = 7 * SMALL_LIMIT;
    let prefix = SMALL_LIMIT / 2;
    let data_a = vec![0x31; len as usize];
    let data_b = vec![0x72; len as usize];
    let ha = a.create("/large.bin").unwrap();
    let hb = b.create("/large.bin").unwrap();
    a.truncate(ha, len).await.unwrap();
    b.truncate(hb, len).await.unwrap();
    a.write(ha, 0, &data_a[..prefix as usize]).await.unwrap();
    b.write(hb, 0, &data_b[..prefix as usize]).await.unwrap();
    assert_eq!(budget.used(), SMALL_LIMIT);

    let barrier = Arc::new(tokio::sync::Barrier::new(3));
    let mut writers = tokio::task::JoinSet::new();
    for (vol, handle, data) in [
        (a.clone(), ha, data_a.clone()),
        (b.clone(), hb, data_b.clone()),
    ] {
        let barrier = barrier.clone();
        writers.spawn(async move {
            barrier.wait().await;
            vol.write(handle, prefix, &data[prefix as usize..]).await
        });
    }
    barrier.wait().await;
    let steps = || storage_a.calls(Op::Put) + storage_b.calls(Op::Put);
    let joined = while_progressing(steps, async {
        while let Some(result) = writers.join_next().await {
            result.unwrap().unwrap();
        }
    })
    .await;
    if joined.is_none() {
        a.quiesce();
        b.quiesce();
        writers.abort_all();
        while writers.join_next().await.is_some() {}
        a.stop_part_uploads(Duration::from_secs(1)).await;
        b.stop_part_uploads(Duration::from_secs(1)).await;
        panic!(
            "both volumes waited for the other to release shared RAM; puts a={} b={}, RAM a={} b={}, shared={}",
            storage_a.calls(Op::Put),
            storage_b.calls(Op::Put),
            ram(&a),
            ram(&b),
            budget.used()
        );
    }
    assert!(storage_a.calls(Op::Put) > 0 || storage_b.calls(Op::Put) > 0);
    assert!(budget.used() <= SMALL_LIMIT);
    assert!(a.memory_staging_stats().1 <= SMALL_LIMIT);
    assert!(b.memory_staging_stats().1 <= SMALL_LIMIT);

    a.close(ha).unwrap();
    b.close(hb).unwrap();
    let reports_a = a.run_uploads(4).await.unwrap();
    let reports_b = b.run_uploads(4).await.unwrap();
    assert!(
        reports_a
            .iter()
            .all(|report| report.outcome == UploadOutcome::Confirmed)
    );
    assert!(
        reports_b
            .iter()
            .all(|report| report.outcome == UploadOutcome::Confirmed)
    );
    let ha = a.open_file("/large.bin").unwrap();
    let hb = b.open_file("/large.bin").unwrap();
    assert_eq!(a.read(ha, 0, len as usize).await.unwrap(), data_a);
    assert_eq!(b.read(hb, 0, len as usize).await.unwrap(), data_b);
}

#[tokio::test]
async fn a_volume_spills_its_complete_parts_while_another_volume_holds_idle_ram() {
    let budget = RamBudget::new(SMALL_LIMIT);
    let dir = tempfile::tempdir().unwrap();
    let storage_a = Arc::new(MemoryStorage::new());
    let storage_b = Arc::new(MemoryStorage::new());
    let a = small_volume(&dir.path().join("a"), &budget, storage_a.clone());
    let b = small_volume(&dir.path().join("b"), &budget, storage_b.clone());
    let idle = a.create("/idle.bin").unwrap();
    a.truncate(idle, 8 * SMALL_PART).await.unwrap();
    for part in 0..8 {
        a.write(
            idle,
            part * SMALL_PART,
            &vec![part as u8; SMALL_BLOCK as usize],
        )
        .await
        .unwrap();
    }
    let len = 7 * SMALL_LIMIT;
    let prefix = SMALL_LIMIT / 2;
    let handle = b.create("/large.bin").unwrap();
    let expected = vec![0xb4; len as usize];
    b.truncate(handle, len).await.unwrap();
    b.write(handle, 0, &expected[..prefix as usize])
        .await
        .unwrap();
    assert_eq!(budget.used(), SMALL_LIMIT);
    assert_eq!(
        storage_a.calls(Op::Put),
        0,
        "the other file stays open and idle"
    );

    let suffix = expected.clone();
    let b_writer = b.clone();
    let mut write = tokio::spawn(async move {
        b_writer
            .write(handle, prefix, &suffix[prefix as usize..])
            .await
    });
    tokio::time::timeout(Duration::from_secs(3), &mut write)
        .await
        .expect("the writer spills its own complete parts despite the other holder")
        .unwrap()
        .unwrap();

    assert!(storage_b.calls(Op::Put) > 0);
    assert!(budget.used() <= SMALL_LIMIT);
    b.close(handle).unwrap();
    a.close(idle).unwrap();
    let reports_b = b.run_uploads(4).await.unwrap();
    let reports_a = a.run_uploads(4).await.unwrap();
    assert!(
        reports_a
            .iter()
            .all(|report| report.outcome == UploadOutcome::Confirmed)
    );
    assert!(
        reports_b
            .iter()
            .all(|report| report.outcome == UploadOutcome::Confirmed)
    );
    let handle = b.open_file("/large.bin").unwrap();
    assert_eq!(b.read(handle, 0, len as usize).await.unwrap(), expected);
}

#[tokio::test]
async fn a_full_shared_budget_of_incomplete_open_parts_waits_until_cancelled() {
    let budget = RamBudget::new(SMALL_LIMIT);
    let dir = tempfile::tempdir().unwrap();
    let storage_a = Arc::new(MemoryStorage::new());
    let storage_b = Arc::new(MemoryStorage::new());
    let a = small_volume(&dir.path().join("a"), &budget, storage_a.clone());
    let b = small_volume(&dir.path().join("b"), &budget, storage_b.clone());
    let idle = a.create("/incomplete.bin").unwrap();
    a.truncate(idle, 16 * SMALL_PART).await.unwrap();
    for part in 0..16 {
        a.write(
            idle,
            part * SMALL_PART,
            &vec![part as u8; SMALL_BLOCK as usize],
        )
        .await
        .unwrap();
    }
    assert_eq!(budget.used(), SMALL_LIMIT);
    assert_eq!(storage_a.calls(Op::Put) + storage_b.calls(Op::Put), 0);

    let handle = b.create("/blocked.bin").unwrap();
    let data = vec![0x2d; SMALL_BLOCK as usize];
    let b_writer = b.clone();
    let write = tokio::spawn(async move { b_writer.write(handle, 0, &data).await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !write.is_finished(),
        "no part can release the occupied budget"
    );
    b.quiesce();
    let error = tokio::time::timeout(Duration::from_secs(1), write)
        .await
        .expect("the unreleasable wait remains cancellable")
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind(), telefs_core::error::ErrorKind::Cancelled);
    assert_eq!(budget.used(), SMALL_LIMIT);
    a.close(idle).unwrap();
}
