//! Upload throughput over a slow fake remote: every part upload costs `RTT_MS` of latency plus
//! its size at `STREAM_MIB_S` per stream (parts uploaded in parallel do not share a cap, which is
//! what a window-limited Telegram connection looks like). Prints MB/s for one big file and for
//! several smaller files, in the "save my SSD" mode (RAM write buffer).
//!
//! `cargo run -p telefs-core --release --example upload_bench -- [rtt_ms] [stream_mib_s]`

use std::sync::Arc;
use std::time::{Duration, Instant};
use telefs_core::storage::MemoryStorage;
use telefs_core::volume::{UploadOutcome, Volume, VolumeConfig};

const MIB: u64 = 1 << 20;

async fn run(rtt: Duration, stream: u64, files: u64, file_mib: u64) -> f64 {
    let dir = tempfile::tempdir().expect("temporary volume directory");
    let storage = Arc::new(MemoryStorage::new());
    storage.set_latency(rtt);
    storage.set_throughput(stream);
    let config = VolumeConfig {
        cache_limit: 1 << 30,
        staging_limit: Some(128 * MIB),
        memory_staging: true,
        part_size: 32 * MIB,
        block_size: MIB,
        stall_timeout: Duration::from_secs(300),
        ..VolumeConfig::default()
    };
    let volume = Volume::open(dir.path(), storage, config).expect("open volume");
    let chunk = vec![0x5a; MIB as usize];
    let started = Instant::now();
    // the agent keeps uploading closed files while the copy goes on
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let uploader = {
        let (volume, done) = (volume.clone(), done.clone());
        tokio::spawn(async move {
            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                let reports = volume.run_uploads(4).await.expect("uploads");
                assert!(
                    reports
                        .iter()
                        .all(|r| r.outcome == UploadOutcome::Confirmed),
                    "{reports:?}"
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
    };
    for f in 0..files {
        let handle = volume.create(&format!("/file{f}.bin")).expect("create");
        for offset in (0..file_mib * MIB).step_by(MIB as usize) {
            if std::env::var_os("BENCH_TRACE").is_some() && offset % (32 * MIB) == 0 {
                eprintln!(
                    "{:>6.1}s offset {} MiB",
                    started.elapsed().as_secs_f64(),
                    offset / MIB
                );
            }
            if let Err(e) = volume.write(handle, offset, &chunk).await {
                panic!("write at {offset} after {:?}: {e}", started.elapsed());
            }
        }
        volume.close(handle).expect("close");
    }
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    uploader.await.expect("uploader");
    let reports = volume.run_uploads(4).await.expect("uploads");
    assert!(
        reports
            .iter()
            .all(|r| r.outcome == UploadOutcome::Confirmed),
        "{reports:?}"
    );
    (files * file_mib) as f64 / started.elapsed().as_secs_f64()
}

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let rtt_ms: u64 = args.next().and_then(|v| v.parse().ok()).unwrap_or(300);
    let stream: u64 = args.next().and_then(|v| v.parse().ok()).unwrap_or(8) * MIB;
    let rtt = Duration::from_millis(rtt_ms);
    let one = run(rtt, stream, 1, 256).await;
    let several = run(rtt, stream, 4, 64).await;
    println!("rtt={rtt_ms}ms stream={}MiB/s", stream / MIB);
    println!("one 256 MiB file : {one:.1} MiB/s");
    println!("four 64 MiB files: {several:.1} MiB/s");
}
