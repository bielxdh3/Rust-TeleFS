use std::sync::Arc;
use std::time::{Duration, Instant};
use telefs_core::storage::MemoryStorage;
use telefs_core::volume::{UploadOutcome, Volume, VolumeConfig};

const COPY_BYTES: u64 = 64 << 20;
const CHUNK_BYTES: usize = 1 << 20;
const BUFFER_BYTES: u64 = 8 << 20;

struct ResultRow {
    name: &'static str,
    copy_time: Duration,
    total_time: Duration,
    peak_buffer_bytes: u64,
    local_staging_bytes: u64,
}

async fn measure(name: &'static str, memory_staging: bool) -> ResultRow {
    let directory = tempfile::tempdir().expect("temporary volume directory");
    let storage = Arc::new(MemoryStorage::new());
    let config = VolumeConfig {
        cache_limit: 128 << 20,
        staging_limit: Some(BUFFER_BYTES),
        memory_staging,
        part_size: CHUNK_BYTES as u64,
        block_size: CHUNK_BYTES as u64,
        max_remote_concurrency: 4,
        ..VolumeConfig::default()
    };
    let volume = Volume::open(directory.path(), storage, config).expect("open fake volume");
    let handle = volume
        .create("/benchmark.bin")
        .expect("create benchmark file");
    let chunk = vec![0x5a; CHUNK_BYTES];
    let started = Instant::now();
    for offset in (0..COPY_BYTES).step_by(CHUNK_BYTES) {
        volume
            .write(handle, offset, &chunk)
            .await
            .expect("write benchmark chunk");
    }
    let copy_time = started.elapsed();
    volume.close(handle).expect("close benchmark file");
    let reports = volume.run_uploads(4).await.expect("upload to fake backend");
    assert!(
        reports
            .iter()
            .all(|report| report.outcome == UploadOutcome::Confirmed),
        "fake backend should confirm the benchmark copy: {reports:?}"
    );
    let total_time = started.elapsed();
    let (_, peak_buffer_bytes) = volume.write_buffer_stats();
    let local_staging_bytes = volume
        .stats()
        .expect("volume diagnostics")
        .storage
        .local_write_staging_bytes;
    ResultRow {
        name,
        copy_time,
        total_time,
        peak_buffer_bytes,
        local_staging_bytes,
    }
}

#[tokio::main]
async fn main() {
    let safe = measure("Mais seguro", false).await;
    let ssd = measure("Poupar SSD", true).await;
    println!("mode,copy_time_s,total_time_s,peak_write_buffer_bytes,local_staging_bytes");
    for row in [safe, ssd] {
        println!(
            "{},{:.3},{:.3},{},{}",
            row.name,
            row.copy_time.as_secs_f64(),
            row.total_time.as_secs_f64(),
            row.peak_buffer_bytes,
            row.local_staging_bytes,
        );
    }
}
