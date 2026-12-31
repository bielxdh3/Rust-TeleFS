//! Upload throughput against a modelled Telegram, on a paused clock: the times are those of the
//! network model (latency, per-connection bandwidth, flood waits), not of the CPU or the disk.
//! Runs only with TELEFS_BENCH set; `bench/run.py` switches one suspect at a time.

use std::sync::Arc;
use std::time::Duration;
use telefs_core::volume::{Volume, VolumeConfig};
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use telefs_telegram::testing::FakeTransport;
use telefs_telegram::transport::Transport;
use tokio_util::sync::CancellationToken;

const MIB: u64 = 1 << 20;
const PER_CONNECTION: u64 = 3_000_000;

#[derive(Clone, Copy)]
struct Net {
    name: &'static str,
    shared: bool,
    tolerated: Option<u64>,
}

const fn net(name: &'static str, shared: bool, tolerated: Option<u64>) -> Net {
    Net {
        name,
        shared,
        tolerated,
    }
}

async fn run(scenario: &str, files: u64, file_mib: u64, buffered: bool, net: Net) {
    let jobs: usize = std::env::var("TELEFS_BENCH_JOBS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8);
    let label = std::env::var("TELEFS_BENCH_LABEL").unwrap_or_default();
    let dir = tempfile::tempdir().unwrap();
    let t = Arc::new(FakeTransport::new());
    let channel = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    t.set_latency(Duration::from_millis(200));
    t.set_connection_cap(8, PER_CONNECTION);
    t.set_upload_hedging(true);
    // a tail: now and then one request hangs on for seconds
    for n in (100..20_000).step_by(150) {
        t.stall_upload_call(n, Duration::from_secs(6));
    }
    if net.shared {
        // the owner's 188 Mbit/s uplink, one queue for every connection
        t.set_shared_upload_cap(23_500_000);
    }
    if let Some(rate) = net.tolerated {
        t.set_upload_rate_limit(rate, 32 * MIB, 10);
    }
    let storage = Arc::new(TelegramStorage::new(
        t.clone(),
        channel,
        StorageConfig {
            upload_parallelism: 32,
            ..StorageConfig::default()
        },
        CancellationToken::new(),
    ));
    let volume = Volume::open(
        &dir.path().join("vol"),
        storage,
        VolumeConfig {
            cache_limit: 8 << 30,
            memory_staging: buffered,
            staging_limit: buffered.then_some(256 * MIB),
            max_remote_concurrency: 8,
            disk_free_reserve_percent: 0,
            ..VolumeConfig::default()
        },
    )
    .unwrap();

    let started = tokio::time::Instant::now();
    let done = CancellationToken::new();
    let uploader = {
        let (volume, done) = (volume.clone(), done.clone());
        let t = t.clone();
        let total = files * file_mib * MIB;
        tokio::spawn(async move {
            while started.elapsed() < Duration::from_secs(3600) {
                let finished = done.is_cancelled();
                if finished {
                    let q = volume.stats().unwrap().queue;
                    if q.queued == 0 && t.saved_bytes() >= total {
                        break;
                    }
                }
                if let Err(e) = volume
                    .run_uploads_cancellable(jobs, &CancellationToken::new())
                    .await
                {
                    println!("upload pass failed: {e}");
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
    };
    let chunk = vec![0u8; MIB as usize];
    for file in 0..files {
        let h = volume.create(&format!("/file-{file}")).unwrap();
        for i in 0..file_mib {
            // distinct bytes, so that nothing is deduplicated
            let mut data = chunk.clone();
            data[..8].copy_from_slice(&(file << 32 | i).to_le_bytes());
            volume.write(h, i * MIB, &data).await.unwrap();
            if buffered {
                volume.start_ready_parts(h, i * MIB, MIB).await.unwrap();
            }
        }
        volume.close(h).unwrap();
    }
    done.cancel();
    uploader.await.unwrap();

    let secs = started.elapsed().as_secs_f64();
    let sent = t.saved_bytes();
    println!(
        "BENCH {label:<10} {scenario:<8} net={:<6} seconds={secs:.1} mb_per_s={:.2} flood_waits={} sent_mib={}",
        net.name,
        sent as f64 / secs / 1e6,
        t.upload_stats().flood_waits,
        sent / MIB,
    );
}

#[tokio::test(start_paused = true)]
async fn upload_throughput() {
    if std::env::var_os("TELEFS_BENCH").is_none() {
        return;
    }
    for net in [
        net("clean", false, None),
        net("flood", false, Some(12_000_000)),
        net("shared", true, None),
    ] {
        run("iso", 1, 512, false, net).await;
        run("8files", 8, 64, false, net).await;
        run("ramcopy", 1, 512, true, net).await;
    }
    // long enough for several flood waits
    for net in [
        net("tight", false, Some(4_000_000)),
        net("tight2", false, Some(2_000_000)),
        net("both", true, Some(4_000_000)),
    ] {
        run("iso", 1, 1536, false, net).await;
        run("ramcopy", 1, 1536, true, net).await;
    }
}
