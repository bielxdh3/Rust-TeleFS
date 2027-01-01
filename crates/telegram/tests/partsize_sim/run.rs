//! One simulated copy: the real volume and storage over [`SimTransport`], on a paused clock.

use crate::net::{CHUNK, MIB, Net, SimTransport};
use std::sync::Arc;
use std::time::Duration;
use telefs_core::cache::RamBudget;
use telefs_core::queue::QueueConfig;
use telefs_core::volume::{Volume, VolumeConfig};
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// What the agent runs with.
const UPLOAD_JOBS: usize = 8;
const UPLOAD_PARALLELISM: usize = 32;
const DEFAULT_BUFFER: u64 = 1024 * MIB;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The RAM buffer at its default size.
    Today,
    /// At most 4 parts in RAM, as a direct upload will have.
    FourParts,
}

#[derive(Clone, Copy, Debug)]
pub struct Work {
    pub name: &'static str,
    pub files: u64,
    pub file_mib: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Report {
    /// From the first write until every file is published, in seconds, to 0.1 s.
    pub secs: f64,
    pub waits: u64,
    pub wait_secs: f64,
    pub messages: u64,
    pub requests: u64,
    /// Peak of the write buffer plus peak of the chunk copies being sent: an upper bound.
    pub ram_mib: u64,
    /// Chunk bytes sent more than once.
    pub resent_mib: u64,
}

fn tenths(d: Duration) -> f64 {
    (d.as_secs_f64() * 10.0).round() / 10.0
}

/// Copy `work` into a new drive with parts of `part_mib`, on a runtime of its own.
pub fn run(net: Net, work: Work, part_mib: u64, mode: Mode, seed: u64) -> Report {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .unwrap();
    runtime.block_on(async {
        // a month of virtual time: reached only if the copy stops moving
        tokio::time::timeout(
            Duration::from_secs(30 * 24 * 3600),
            copy(net, work, part_mib, mode, seed),
        )
        .await
        .unwrap_or_else(|_| panic!("stuck: {work:?} {part_mib} MiB {mode:?} {net:?}"))
    })
}

async fn copy(net: Net, work: Work, part_mib: u64, mode: Mode, seed: u64) -> Report {
    let dir = tempfile::tempdir().unwrap();
    let t = Arc::new(SimTransport::new(net, seed));
    let channel = t.fake.seed_channel("vol", "telefs-volume:1:sim").channel;
    let part = part_mib * MIB;
    let staging = match mode {
        Mode::Today => DEFAULT_BUFFER,
        Mode::FourParts => 4 * part,
    };
    let ram = RamBudget::with_upload_headroom(staging, 2 * UPLOAD_PARALLELISM as u64 * CHUNK);
    let storage = Arc::new(TelegramStorage::new(
        t.clone(),
        channel,
        StorageConfig {
            upload_parallelism: UPLOAD_PARALLELISM,
            upload_ram_budget: Some(ram.clone()),
            ..StorageConfig::default()
        },
        CancellationToken::new(),
    ));
    let volume = Volume::open(
        &dir.path().join("vol"),
        storage,
        VolumeConfig {
            cache_limit: 8 << 30,
            memory_staging: true,
            staging_limit: Some(staging),
            ram_budget: Some(ram.clone()),
            // the queue's clock is the wall clock, which stands still here: retry at once
            queue: QueueConfig {
                retry_base: Duration::ZERO,
                max_attempts: u32::MAX,
            },
            disk_free_reserve_percent: 0,
            ..VolumeConfig::default()
        },
    )
    .unwrap();
    volume.set_verify_uploads(true);
    volume.set_part_size(part);

    let started = Instant::now();
    let copied = CancellationToken::new();
    let uploader = {
        let (volume, copied) = (volume.clone(), copied.clone());
        tokio::spawn(async move {
            loop {
                let all_written = copied.is_cancelled();
                volume.run_uploads(UPLOAD_JOBS).await.unwrap();
                let q = volume.stats().unwrap().queue;
                if all_written && q.staged + q.queued + q.uploading == 0 {
                    assert_eq!(q.failed + q.unverified, 0, "a file was not uploaded: {q:?}");
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
    };
    let mut data = vec![0u8; MIB as usize];
    for file in 0..work.files {
        let h = volume.create(&format!("/file-{file}")).unwrap();
        for i in 0..work.file_mib {
            // distinct bytes, so that nothing is deduplicated
            data[..8].copy_from_slice(&(file << 32 | i).to_le_bytes());
            volume.write(h, i * MIB, &data).await.unwrap();
            volume.start_ready_parts(h, i * MIB, MIB).await.unwrap();
        }
        volume.close(h).unwrap();
    }
    copied.cancel();
    uploader.await.unwrap();

    let (waits, waited) = t.waits();
    let calls: u64 = ["get_message", "get_messages", "find_document_by_marker"]
        .iter()
        .map(|op| t.fake.calls(op))
        .sum();
    Report {
        secs: tenths(started.elapsed()),
        waits,
        wait_secs: tenths(waited),
        messages: t.messages(),
        requests: t.chunk_requests() + t.publish_attempts() + calls,
        ram_mib: (volume.write_buffer_stats().1 + ram.peak_upload_used()) / MIB,
        resent_mib: t.fake.resent_upload_copies() * CHUNK / MIB,
    }
}
