//! The real disk space the cache directory occupies stays bounded while a file far larger than
//! the write queue is written (measured on the file system, not from the app's accounting).

use std::sync::Arc;
use std::time::Duration;
use telefs_core::queue::QueueConfig;
use telefs_core::storage::{MemoryStorage, Op};
use telefs_core::volume::{UploadOutcome, Volume, VolumeConfig};

const BLOCK: u64 = 64 << 10;
const QUEUE: u64 = 512 << 10;

fn byte(pos: u64) -> u8 {
    ((pos * 31 + pos / 251) % 251) as u8
}

fn chunk(at: u64, len: usize) -> Vec<u8> {
    (at..at + len as u64).map(byte).collect()
}

/// Bytes the files of `dir` really occupy on disk, `None` where the platform cannot tell.
fn on_disk(dir: &std::path::Path) -> Option<u64> {
    use telefs_core::cache::SparseFiles;
    let files = telefs_sparse::PlatformFiles;
    let mut total = 0;
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        if e.file_type().ok()?.is_file() {
            let f = std::fs::File::open(e.path()).ok()?;
            total += files.allocated_size(&f).ok()??;
        }
    }
    Some(total)
}

/// Write `total` bytes through the volume; returns the peak space occupied by the cache.
async fn run(total: u64) -> Option<u64> {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("cache");
    let storage = Arc::new(MemoryStorage::new());
    let cfg = VolumeConfig {
        cache_limit: 64 << 20,
        staging_limit: Some(QUEUE),
        part_size: 1 << 30,
        block_size: BLOCK,
        cache_dir: Some(cache.clone()),
        sparse: Some(telefs_sparse::platform()),
        queue: QueueConfig {
            retry_base: Duration::ZERO,
            max_attempts: 4,
        },
        ..VolumeConfig::default()
    };
    let vol = Volume::open(&dir.path().join("vol"), storage.clone(), cfg).unwrap();
    let h = vol.create("/big.bin").unwrap();
    let (mut at, mut peak) = (0u64, Some(0u64));
    while at < total {
        let len = (100 << 10).min(total - at) as usize;
        vol.write(h, at, &chunk(at, len)).await.unwrap();
        at += len as u64;
        peak = peak.zip(on_disk(&cache)).map(|(p, now)| p.max(now));
    }
    assert!(
        storage.calls(Op::Put) > 0,
        "parts were uploaded while the file was still being written"
    );
    vol.flush(h).unwrap();
    vol.close(h).unwrap();
    for r in vol.run_uploads(2).await.unwrap() {
        assert_eq!(r.outcome, UploadOutcome::Confirmed);
    }
    // what came out of the remote is what went in
    let h = vol.open_file("/big.bin").unwrap();
    let mut at = 0u64;
    while at < total {
        let len = (1 << 20).min(total - at) as usize;
        assert!(
            vol.read(h, at, len).await.unwrap() == chunk(at, len),
            "differs at {at}"
        );
        at += len as u64;
    }
    peak
}

#[tokio::test]
async fn disk_space_follows_the_queue_not_the_file() {
    let Some(small) = run(4 << 20).await else {
        eprintln!("this platform cannot report allocated sizes: skipped");
        return;
    };
    let big = run(32 << 20).await.unwrap();
    eprintln!("peak space on disk: 4 MiB file {small} bytes, 32 MiB file {big} bytes");
    let bound = QUEUE + 2 * BLOCK;
    assert!(
        small <= bound,
        "4 MiB file peaked at {small} bytes on disk (bound {bound})"
    );
    assert!(
        big <= bound,
        "32 MiB file peaked at {big} bytes on disk (bound {bound})"
    );
    assert!(
        big < (32 << 20) / 8,
        "a 32 MiB file used {big} bytes: that is proportional to the file"
    );
}
