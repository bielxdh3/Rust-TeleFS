//! End-to-end upload throughput of one big file through the whole pipeline: an encrypted volume
//! (RAM or disk write buffer) on `TelegramStorage` over the fake Telegram, which models each MTProto
//! connection as a lane that sends one chunk at a time at a fixed rate, with a round trip of
//! latency per call. Prints the average rate and, with `TRACE=1`, the rate per second, which shows
//! idle gaps between parts.
//!
//! `cargo run -p telefs-telegram --release --example pipeline_bench --
//!     [rtt_ms] [cap_mib_s per connection] [connections] [ram|disk] [file_mib] [part_mib]
//!     [reset_threshold] [reconnect_ms] [buffer_mib] [upload_parallelism]`

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use telefs_core::crypto::{KdfParams, MemoryKeyStore, create_key};
use telefs_core::volume::{UploadOutcome, Volume, VolumeConfig};
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use telefs_telegram::testing::FakeTransport;
use tokio_util::sync::CancellationToken;

const MIB: u64 = 1 << 20;

fn arg<T: std::str::FromStr>(args: &[String], i: usize, default: T) -> T {
    args.get(i).and_then(|v| v.parse().ok()).unwrap_or(default)
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rtt_ms: u64 = arg(&args, 0, 300);
    let cap: f64 = arg(&args, 1, 1.0);
    let lanes: usize = arg(&args, 2, 1);
    let mode: String = arg(&args, 3, "ram".to_string());
    let file_mib: u64 = arg(&args, 4, 512);
    let part_mib: u64 = arg(&args, 5, 2000);
    let reset_threshold = args.get(6).and_then(|v| v.parse::<usize>().ok());
    let reconnect_ms: u64 = arg(&args, 7, 5000);
    let default_buffer_mib = if mode == "ram" { 256 } else { 512 };
    let buffer_mib: u64 = arg(&args, 8, default_buffer_mib);
    let upload_parallelism: usize = arg(&args, 9, StorageConfig::default().upload_parallelism);
    let trace = std::env::var_os("TRACE").is_some();

    let dir = tempfile::tempdir().expect("temporary volume directory");
    let t = Arc::new(FakeTransport::new());
    t.set_latency(Duration::from_millis(rtt_ms));
    t.set_connection_cap(lanes, (cap * MIB as f64) as u64);
    if let Some(threshold) = reset_threshold {
        t.set_connection_reset_threshold(threshold, Duration::from_millis(reconnect_ms));
    }
    let ch = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let storage = Arc::new(TelegramStorage::new(
        t.clone(),
        ch,
        StorageConfig {
            upload_parallelism,
            ..StorageConfig::default()
        },
        CancellationToken::new(),
    ));
    let ram = mode == "ram";
    let config = VolumeConfig {
        cache_limit: 4 << 30,
        staging_limit: Some(buffer_mib * MIB),
        memory_staging: ram,
        part_size: part_mib * MIB,
        stall_timeout: Duration::from_secs(900),
        ..VolumeConfig::default()
    };
    let mut password_bytes = [0u8; 32];
    getrandom::fill(&mut password_bytes).expect("OS randomness for benchmark password");
    let password = password_bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let key = create_key(
        &MemoryKeyStore::new(),
        &password,
        KdfParams {
            memory_kib: 8,
            iterations: 1,
            parallelism: 1,
        },
    )
    .expect("key");
    let volume = Volume::open_encrypted(&dir.path().join("vol"), storage, config, &key)
        .expect("open volume");

    let started = Instant::now();
    let done = Arc::new(AtomicBool::new(false));
    let sampler = {
        let (t, done) = (t.clone(), done.clone());
        tokio::spawn(async move {
            let mut last = 0u64;
            let mut idle = 0u32;
            let mut second = 0u32;
            while !done.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_secs(1)).await;
                second += 1;
                let now = t.saved_bytes();
                let rate = (now - last) as f64 / MIB as f64;
                if rate < cap * lanes as f64 * 0.5 {
                    idle += 1;
                }
                if trace {
                    eprintln!(
                        "{second:>4}s {rate:>6.2} MiB/s  chunks {:>3}  documents {:>3}",
                        t.upload_chunks_in_flight(),
                        t.calls("send_document")
                    );
                }
                last = now;
            }
            idle
        })
    };
    let uploader = {
        let (volume, done) = (volume.clone(), done.clone());
        tokio::spawn(async move {
            while !done.load(Ordering::SeqCst) {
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
    let block = vec![0x5a; MIB as usize];
    let handle = volume.create("/big.bin").expect("create");
    for offset in (0..file_mib * MIB).step_by(MIB as usize) {
        volume.write(handle, offset, &block).await.expect("write");
    }
    volume.close(handle).expect("close");
    let written = started.elapsed();
    loop {
        let reports = volume.run_uploads(4).await.expect("uploads");
        assert!(
            reports
                .iter()
                .all(|r| r.outcome == UploadOutcome::Confirmed),
            "{reports:?}"
        );
        if volume
            .stats()
            .map(|s| s.queue.queued + s.queue.uploading)
            .unwrap_or(0)
            == 0
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let total = started.elapsed();
    done.store(true, Ordering::SeqCst);
    uploader.await.expect("uploader");
    let idle = sampler.await.expect("sampler");
    let link = cap * lanes as f64;
    let rate = file_mib as f64 / total.as_secs_f64();
    println!(
        "rtt={rtt_ms}ms cap={cap}MiB/s x{lanes} {mode} file={file_mib}MiB buffer={buffer_mib}MiB: {rate:.2} MiB/s \
         ({:.0}% of the link), writes done at {:.0}s, seconds under half rate: {idle}, \
         max chunks in flight {}, active upload connections {}, resets {}",
        100.0 * rate / link,
        written.as_secs_f64(),
        t.max_upload_chunks_in_flight(),
        t.current_upload_connections(),
        t.connection_resets(),
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn benchmark_password_comes_from_os_randomness() {
        let source = include_str!("pipeline_bench.rs");
        assert!(!source.contains(&["password", "1"].concat()));
        assert!(source.contains("getrandom::fill"));
    }
}
