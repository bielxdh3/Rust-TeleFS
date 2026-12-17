//! Volumes that share one RAM budget: together they never hold more RAM than its limit, and a
//! writer refused for RAM that another volume holds waits for that volume's uploads.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use telefs_core::cache::RamBudget;
use telefs_core::error::{CoreError, Result};
use telefs_core::queue::QueueConfig;
use telefs_core::storage::{MemoryStorage, Op};
use telefs_core::volume::{UploadOutcome, Volume, VolumeConfig};
use tokio::task::JoinHandle;

const MIB: u64 = 1 << 20;
/// The shared budget. Either volume could take all of it on its own.
const LIMIT: u64 = 3 * MIB;
/// Longest a test waits for a writer that the held uploads keep back.
const PATIENCE: Duration = Duration::from_secs(20);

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

/// A volume whose remote holds every upload until its gate opens.
fn held_volume(root: &Path, budget: &Arc<RamBudget>) -> (Vol, Arc<MemoryStorage>) {
    let storage = Arc::new(MemoryStorage::new());
    storage.close_gate(Op::Put);
    let vol = Volume::open(root, storage.clone(), config(budget)).unwrap();
    (vol, storage)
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
