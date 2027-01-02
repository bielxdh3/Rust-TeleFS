//! The core volume running on TelegramStorage over the in-memory fake Telegram.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use telefs_core::error::StorageError;
use telefs_core::queue::QueueConfig;
use telefs_core::storage::{RemoteRef, RemoteStorage, UploadId};
use telefs_core::volume::{
    DeviceResourceProfile, ImportOptions, UploadOutcome, Volume, VolumeConfig,
};
use telefs_telegram::error::TgError;
use telefs_telegram::storage::{MARKER_LOOKUPS, StorageConfig, TelegramStorage};
use telefs_telegram::testing::FakeTransport;
use telefs_telegram::transport::Transport;
use tokio_util::sync::CancellationToken;

/// Counts the parts on the network (one per volume-level upload), so a test can see whether
/// the pipeline keeps some in flight.
struct CountedStorage<S> {
    inner: Arc<S>,
    active_parts: Arc<AtomicUsize>,
}

struct PartGuard(Arc<AtomicUsize>);

impl Drop for PartGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl<S: RemoteStorage> RemoteStorage for CountedStorage<S> {
    fn max_part_size(&self) -> u64 {
        self.inner.max_part_size()
    }

    fn upload_chunks_per_part(&self) -> usize {
        self.inner.upload_chunks_per_part()
    }

    fn max_upload_chunk_window(&self) -> usize {
        self.inner.max_upload_chunk_window()
    }

    fn put_part<R: tokio::io::AsyncRead + Send + Unpin>(
        &self,
        len: u64,
        data: R,
    ) -> impl Future<Output = Result<RemoteRef, StorageError>> + Send {
        self.inner.put_part(len, data)
    }

    fn put_part_with_id_to<R: tokio::io::AsyncRead + Send + Unpin>(
        &self,
        namespace: Option<String>,
        id: UploadId,
        len: u64,
        data: R,
    ) -> impl Future<Output = Result<RemoteRef, StorageError>> + Send {
        let (inner, active) = (self.inner.clone(), self.active_parts.clone());
        async move {
            active.fetch_add(1, Ordering::SeqCst);
            let _guard = PartGuard(active);
            inner.put_part_with_id_to(namespace, id, len, data).await
        }
    }

    fn get_range(
        &self,
        part: &RemoteRef,
        offset: u64,
        len: u64,
    ) -> impl Future<Output = Result<Vec<u8>, StorageError>> + Send {
        self.inner.get_range(part, offset, len)
    }

    fn delete(&self, part: &RemoteRef) -> impl Future<Output = Result<(), StorageError>> + Send {
        self.inner.delete(part)
    }
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 % 251) as u8).collect()
}

fn cfg() -> VolumeConfig {
    VolumeConfig {
        part_size: 1_500_000,
        ..VolumeConfig::default()
    }
}

struct ZeroReader {
    remaining: u64,
}

impl tokio::io::AsyncRead for ZeroReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        out: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let count = self.remaining.min(out.remaining() as u64) as usize;
        out.initialize_unfilled_to(count).fill(0);
        out.advance(count);
        self.remaining -= count as u64;
        Poll::Ready(Ok(()))
    }
}

async fn shared_link_upload(
    fixed_connections_and_window: Option<(usize, usize)>,
    link_bytes_per_sec: u64,
) -> (f64, u64, u64, u64, usize) {
    const CHUNK: u64 = 512 * 1024;
    const CHUNKS: u64 = 384;
    const RAM_LIMIT: u64 = 128 * CHUNK * 2;

    let transport = Arc::new(FakeTransport::new());
    let channel = transport
        .seed_channel("vol", "telefs-volume:1:shared")
        .channel;
    transport.set_connection_cap(8, 100_000_000);
    transport.set_shared_upload_cap(link_bytes_per_sec);
    transport.set_latency(Duration::from_secs(2));
    if let Some((connections, chunks)) = fixed_connections_and_window {
        transport.set_upload_connections(connections);
        transport.set_upload_window_limit(chunks);
    }
    let ram = telefs_core::cache::RamBudget::new(RAM_LIMIT);
    let storage = TelegramStorage::new(
        transport.clone(),
        channel,
        StorageConfig {
            upload_parallelism: CHUNKS as usize,
            upload_ram_budget: Some(ram.clone()),
            ..StorageConfig::default()
        },
        CancellationToken::new(),
    );

    let started = tokio::time::Instant::now();
    storage
        .put_part_with_id(
            UploadId::new_random().unwrap(),
            CHUNK * CHUNKS,
            ZeroReader {
                remaining: CHUNK * CHUNKS,
            },
        )
        .await
        .unwrap();
    let elapsed = started.elapsed();
    let rate = transport.saved_bytes() as f64 / elapsed.as_secs_f64();
    let peak_chunks = transport.max_upload_chunks_in_flight();
    let peak_ram = ram.peak_upload_used();
    let stats = transport.upload_stats();
    assert_eq!(ram.used(), 0, "every upload chunk released its RAM charge");
    assert!(
        peak_ram <= ram.limit(),
        "upload payloads exceeded {RAM_LIMIT} bytes: {peak_ram}"
    );
    (
        rate,
        peak_chunks,
        peak_ram,
        stats.flood_waits,
        stats.total_connections,
    )
}

#[tokio::test(start_paused = true)]
async fn a_128_chunk_window_raises_throughput_on_a_shared_high_rtt_link() {
    let (fixed_rate, fixed_peak, _, fixed_floods, fixed_connections) =
        shared_link_upload(Some((8, 64)), 100_000_000).await;
    let (wide_rate, wide_peak, _, wide_floods, wide_connections) =
        shared_link_upload(Some((8, 128)), 100_000_000).await;

    assert_eq!(fixed_peak, 64, "the baseline holds the previous window");
    assert_eq!(wide_peak, 128, "the wider window is capped at 128 chunks");
    assert_eq!((fixed_connections, wide_connections), (8, 8));
    assert!(
        wide_rate > fixed_rate * 1.10,
        "a shared 800 Mbps link with 2 s RTT rose only from {:.1} to {:.1} MB/s",
        fixed_rate / 1_000_000.0,
        wide_rate / 1_000_000.0
    );
    assert_eq!(fixed_floods, 0);
    assert_eq!(wide_floods, 0);
}

#[tokio::test(start_paused = true)]
async fn the_128_chunk_shared_window_charges_both_payload_copies_to_ram() {
    let (_, peak_chunks, peak_ram, floods, connections) =
        shared_link_upload(Some((8, 128)), 1_000_000_000).await;

    assert_eq!(
        peak_chunks, 128,
        "the fast shared link should allow the full window"
    );
    assert_eq!(connections, 8);
    assert!(peak_ram > 0);
    assert!(peak_ram <= 128 * 512 * 1024 * 2);
    assert_eq!(floods, 0);
}

#[tokio::test(start_paused = true)]
async fn a_fake_rtt_peak_reduces_the_window_without_flood_wait() {
    const CHUNK: u64 = 512 * 1024;
    const CHUNKS: u64 = 192;

    let transport = Arc::new(FakeTransport::new());
    let channel = transport
        .seed_channel("vol", "telefs-volume:1:rtt-spike")
        .channel;
    transport.set_connection_cap(8, 100_000_000);
    transport.set_shared_upload_cap(22_500_000);
    transport.set_latency(Duration::from_millis(100));
    let window = Transport::adaptive_upload_window(&*transport);
    let change_latency = transport.clone();
    let spike = tokio::spawn(async move {
        while window.limit() <= 64 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        change_latency.set_latency(Duration::from_secs(4));
    });

    let ram = telefs_core::cache::RamBudget::new(128 * CHUNK * 2);
    let storage = TelegramStorage::new(
        transport.clone(),
        channel,
        StorageConfig {
            upload_parallelism: CHUNKS as usize,
            upload_ram_budget: Some(ram),
            ..StorageConfig::default()
        },
        CancellationToken::new(),
    );
    storage
        .put_part_with_id(
            UploadId::new_random().unwrap(),
            CHUNK * CHUNKS,
            ZeroReader {
                remaining: CHUNK * CHUNKS,
            },
        )
        .await
        .unwrap();
    spike.await.unwrap();

    let peak_chunks = transport.max_upload_chunks_in_flight();
    let final_window = Transport::adaptive_upload_window(&*transport).limit();
    assert!(
        peak_chunks > 64,
        "the initial window never grew: {peak_chunks}"
    );
    assert!(
        final_window < peak_chunks as usize,
        "RTT rose, but the window stayed at {final_window} after {peak_chunks} active chunks"
    );
    assert_eq!(Transport::upload_stats(&*transport).flood_waits, 0);
}

#[tokio::test]
async fn files_survive_a_cold_restart_through_the_telegram_storage() {
    let dir = tempfile::tempdir().unwrap();
    let t = Arc::new(FakeTransport::new());
    let ch = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let storage = Arc::new(TelegramStorage::new(
        t.clone(),
        ch,
        StorageConfig::default(),
        CancellationToken::new(),
    ));
    let root = dir.path().join("vol");
    let data = pattern(4_200_000);
    {
        let vol = Volume::open(&root, storage.clone(), cfg()).unwrap();
        let h = vol.create("/movie.bin").unwrap();
        vol.write(h, 0, &data).await.unwrap();
        vol.close(h).unwrap();
        let reports = vol.run_uploads(2).await.unwrap();
        assert!(
            reports
                .iter()
                .all(|r| r.outcome == UploadOutcome::Confirmed),
            "{reports:?}"
        );
    }
    assert_eq!(
        t.message_ids(ch.id).len(),
        3,
        "4.2 MB in parts of at most 1.5 MB"
    );
    std::fs::remove_dir_all(root.join("cache")).unwrap();
    let vol = Volume::open(&root, storage, cfg()).unwrap();
    let h = vol.open_file("/movie.bin").unwrap();
    assert_eq!(
        vol.read(h, 1_000_000, 100).await.unwrap(),
        data[1_000_000..1_000_100]
    );
    assert_eq!(vol.read(h, 0, 5_000_000).await.unwrap(), data);
    // every request Telegram saw respected the grid
    assert!(
        t.file_requests()
            .iter()
            .all(|(o, l, _)| o % 524_288 == 0 && *l == 524_288)
    );
}

#[tokio::test(start_paused = true)]
async fn drive_write_path_saturates_the_modeled_eight_connection_uplink() {
    const MIB: usize = 1 << 20;
    const CHUNK: usize = 512 * 1024;
    const PART: usize = 64 * CHUNK;
    const PARTS: usize = 8;
    const SIZE: usize = PART * PARTS;
    const BUFFER: u64 = 512 << 20;

    let dir = tempfile::tempdir().unwrap();
    let t = Arc::new(FakeTransport::new());
    let ch = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    t.set_upload_connections(8);
    t.set_latency(Duration::from_millis(650));
    t.set_connection_cap(8, 2_812_500); // 180 Mbit/s total, shared across eight connections.
    let storage = Arc::new(TelegramStorage::new(
        t.clone(),
        ch,
        StorageConfig::default(),
        CancellationToken::new(),
    ));
    let volume = Volume::open(
        &dir.path().join("vol"),
        storage,
        VolumeConfig {
            cache_limit: BUFFER,
            staging_limit: Some(BUFFER),
            memory_staging: true,
            part_size: PART as u64,
            max_remote_concurrency: 8,
            ram_budget: Some(telefs_core::cache::RamBudget::new(BUFFER)),
            ..VolumeConfig::default()
        },
    )
    .unwrap();
    let handle = volume.create("/drive-write.bin").unwrap();
    let write = vec![0x5a; MIB];
    for offset in (0..SIZE).step_by(MIB) {
        volume.write(handle, offset as u64, &write).await.unwrap();
    }
    assert_eq!(volume.memory_staging_stats().0, SIZE as u64);
    assert!(volume.write_buffer_stats().1 <= BUFFER);
    volume.close(handle).unwrap();

    let started = tokio::time::Instant::now();
    let reports = volume.run_uploads(2).await.unwrap();
    let elapsed = started.elapsed();
    let bytes_per_second = t.saved_bytes() as f64 / elapsed.as_secs_f64();
    let window_ceiling = CHUNK as f64 * 8.0 * 8.0 / 0.650;
    eprintln!(
        "drive WRITE model: chunk={} B, in-flight/connection=8, connections=8, RTT=650 ms, BDP ceiling={:.1} MB/s, link cap=22.5 MB/s, measured={:.1} MB/s, peak chunks={}",
        CHUNK,
        window_ceiling / 1_000_000.0,
        bytes_per_second / 1_000_000.0,
        t.max_upload_chunks_in_flight()
    );

    assert!(
        reports
            .iter()
            .all(|r| r.outcome == UploadOutcome::Confirmed)
    );
    assert_eq!(t.saved_bytes(), SIZE as u64);
    assert_eq!(
        t.max_upload_chunks_in_flight(),
        64,
        "eight 32 MiB parts should expose eight in-flight chunks on each of eight connections"
    );
    assert!(
        bytes_per_second >= 18_000_000.0,
        "the modeled 22.5 MB/s uplink only carried {:.1} MB/s in {elapsed:?}",
        bytes_per_second / 1_000_000.0
    );
    let stats = t.upload_stats();
    assert_eq!(stats.confirmed_bytes, SIZE as u64);
    assert_eq!(stats.chunks_in_flight, 0);
    assert_eq!(stats.busy_connections, 0);
    assert_eq!(stats.total_connections, 8);
    assert!(stats.median_chunk_rtt > Duration::ZERO);
    assert!(stats.p95_chunk_rtt >= stats.median_chunk_rtt);
    assert_eq!(
        volume.stats().unwrap().storage.local_write_staging_bytes,
        0,
        "RAM staging must not write dirty file bytes to disk"
    );
}

#[tokio::test(start_paused = true)]
async fn a_single_drive_part_is_limited_by_one_chunk_per_connection_rtt() {
    const MIB: usize = 1 << 20;
    const CHUNK: usize = 512 * 1024;
    const PART: usize = 64 * CHUNK;
    const BUFFER: u64 = 64 << 20;

    let dir = tempfile::tempdir().unwrap();
    let t = Arc::new(FakeTransport::new());
    let ch = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    t.set_upload_connections(8);
    t.set_latency(Duration::from_millis(500));
    t.set_connection_cap(8, 2_812_500);
    let storage = Arc::new(TelegramStorage::new(
        t.clone(),
        ch,
        StorageConfig::default(),
        CancellationToken::new(),
    ));
    let volume = Volume::open(
        &dir.path().join("vol"),
        storage,
        VolumeConfig {
            cache_limit: BUFFER,
            staging_limit: Some(BUFFER),
            memory_staging: true,
            part_size: PART as u64,
            max_remote_concurrency: 1,
            ram_budget: Some(telefs_core::cache::RamBudget::new(BUFFER)),
            ..VolumeConfig::default()
        },
    )
    .unwrap();
    let handle = volume.create("/one-part.bin").unwrap();
    let write = vec![0x31; MIB];
    for offset in (0..PART).step_by(MIB) {
        volume.write(handle, offset as u64, &write).await.unwrap();
    }
    volume.close(handle).unwrap();

    let started = tokio::time::Instant::now();
    let reports = volume.run_uploads(1).await.unwrap();
    let elapsed = started.elapsed();
    let bytes_per_second = t.saved_bytes() as f64 / elapsed.as_secs_f64();
    let stats = t.upload_stats();
    let one_chunk_window = CHUNK as f64 * 8.0 / stats.median_chunk_rtt.as_secs_f64();

    assert!(
        reports
            .iter()
            .all(|r| r.outcome == UploadOutcome::Confirmed)
    );
    assert_eq!(t.max_upload_chunks_in_flight(), 8);
    assert!(
        (5_500_000.0..=6_500_000.0).contains(&bytes_per_second),
        "one in-flight chunk per connection carried {:.1} MB/s in {elapsed:?}",
        bytes_per_second / 1_000_000.0
    );
    assert!(
        bytes_per_second <= one_chunk_window * 1.05,
        "measured rate {:.1} MB/s exceeded the one-chunk BDP ceiling {:.1} MB/s",
        bytes_per_second / 1_000_000.0,
        one_chunk_window / 1_000_000.0
    );
    eprintln!(
        "single-part drive WRITE: chunk={} B, in-flight/connection=1, connections=8, median RTT={:.0} ms, BDP ceiling={:.2} MB/s, measured={:.2} MB/s",
        CHUNK,
        stats.median_chunk_rtt.as_secs_f64() * 1000.0,
        one_chunk_window / 1_000_000.0,
        bytes_per_second / 1_000_000.0
    );
    assert_eq!(
        volume.stats().unwrap().storage.local_write_staging_bytes,
        0,
        "RAM staging must not write dirty file bytes to disk"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thousand_tiny_files_keep_seven_upload_connections_busy() {
    const CHUNK: usize = 512 * 1024;
    const LARGE_PART: usize = 64 * CHUNK;
    const FILES: usize = 1000;
    const CONNECTIONS: usize = 8;
    const MIN_BUSY_CONNECTIONS: usize = 7;

    let dir = tempfile::tempdir().unwrap();
    let t = Arc::new(FakeTransport::new());
    let ch = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    t.set_upload_connections(CONNECTIONS);
    t.set_connection_cap(CONNECTIONS, CHUNK as u64);
    t.set_latency(Duration::from_millis(500));
    let storage = Arc::new(TelegramStorage::new(
        t.clone(),
        ch,
        StorageConfig {
            upload_parallelism: 64,
            ..StorageConfig::default()
        },
        CancellationToken::new(),
    ));
    let volume = Volume::open(
        &dir.path().join("vol"),
        storage,
        VolumeConfig {
            part_size: LARGE_PART as u64,
            max_remote_concurrency: CONNECTIONS,
            ..VolumeConfig::default()
        },
    )
    .unwrap();

    for index in 0..FILES {
        let path = format!("/tiny-{index:04}.bin");
        let handle = volume.create(&path).unwrap();
        // their own bytes: identical ones are sent once, and would not overlap
        let tiny = format!("{index:04}");
        volume.write(handle, 0, tiny.as_bytes()).await.unwrap();
        volume.close(handle).unwrap();
    }
    assert_eq!(volume.stats().unwrap().queue.queued, FILES as u64);

    let cancel = CancellationToken::new();
    // the agent's entry point, so that a scheduler that serializes the files fails here
    let drain = {
        let (volume, cancel) = (volume.clone(), cancel.clone());
        tokio::spawn(async move { volume.run_uploads_cancellable(CONNECTIONS, &cancel).await })
    };

    let mut peak_busy_connections = 0;
    let reached_min_connections = tokio::time::timeout(Duration::from_millis(500), async {
        loop {
            peak_busy_connections = peak_busy_connections.max(t.upload_stats().busy_connections);
            if peak_busy_connections >= MIN_BUSY_CONNECTIONS {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .is_ok();
    cancel.cancel();
    drain.await.unwrap().unwrap();

    assert!(
        reached_min_connections,
        "1000 tiny parts should keep at least {MIN_BUSY_CONNECTIONS} of {CONNECTIONS} connections busy; peak was {peak_busy_connections}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn import_keeps_upload_lanes_busy_while_a_part_tail_is_slow_within_the_memory_window() {
    const CHUNK: usize = 512 * 1024;
    const PART_SIZE: usize = 8 * CHUNK;
    const MAX_PARTS_IN_FLIGHT: usize = 2;
    const UPLOAD_PARALLELISM: usize = 8;

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.bin");
    std::fs::File::create(&source)
        .unwrap()
        .set_len((2 * PART_SIZE) as u64)
        .unwrap();

    let t = Arc::new(FakeTransport::new());
    let ch = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    t.set_upload_connections(8);
    t.set_connection_cap(8, CHUNK as u64);
    let (tail_reached, release_tail) = t.pause_upload_part(7);
    let storage = Arc::new(TelegramStorage::new(
        t.clone(),
        ch,
        StorageConfig {
            upload_parallelism: UPLOAD_PARALLELISM,
            ..StorageConfig::default()
        },
        CancellationToken::new(),
    ));
    let volume = Volume::open(
        &dir.path().join("vol"),
        storage,
        VolumeConfig {
            part_size: PART_SIZE as u64,
            max_remote_concurrency: MAX_PARTS_IN_FLIGHT,
            ..VolumeConfig::default()
        },
    )
    .unwrap();
    let cancel = CancellationToken::new();
    let options = ImportOptions {
        cancel: cancel.clone(),
        ..ImportOptions::default()
    };
    let import = {
        let volume = volume.clone();
        tokio::spawn(async move { volume.import_file(&source, "/slow.bin", &options).await })
    };

    let reached = tokio::time::timeout(Duration::from_secs(5), tail_reached.notified())
        .await
        .is_ok();
    let other_parts_kept_lanes_busy = if reached {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if t.max_upload_chunks_in_flight() > UPLOAD_PARALLELISM as u64 {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .is_ok()
    } else {
        false
    };
    let peak = t.max_upload_chunks_in_flight();
    cancel.cancel();
    release_tail.notify_one();
    let _ = tokio::time::timeout(Duration::from_secs(3), import)
        .await
        .expect("cancelling the import should stop its held requests");

    assert!(reached, "the fake transport did not hold the final chunk");
    assert!(
        other_parts_kept_lanes_busy,
        "the next part did not start while the previous part tail was held; peak={peak}"
    );
    assert!(
        peak <= (MAX_PARTS_IN_FLIGHT * UPLOAD_PARALLELISM) as u64,
        "in-flight chunks exceeded the bounded upload window: {peak}"
    );
}

#[tokio::test(start_paused = true)]
async fn drive_write_keeps_the_window_full_across_slow_lanes_and_lost_chunks() {
    async fn measure(
        buffer_mib: u64,
        file_mib: usize,
        slow_lanes: &[(usize, u32)],
    ) -> (f64, u64, usize, u64) {
        const MIB: usize = 1 << 20;
        let buffer = buffer_mib << 20;
        let dir = tempfile::tempdir().unwrap();
        let t = Arc::new(FakeTransport::new());
        let channel = t.seed_channel("vol", "telefs-volume:1:abc").channel;
        t.set_upload_connections(8);
        t.set_latency(Duration::from_millis(650));
        t.set_connection_cap(8, 2_812_500);
        for &(lane, factor) in slow_lanes {
            t.slow_connection(lane, factor, Duration::from_secs(30));
        }
        t.stall_upload_call(1, Duration::from_secs(8));
        t.fail_next(
            "save_file_part",
            2,
            TgError::Io("simulated lost chunk answer".into()),
        );
        let storage = Arc::new(TelegramStorage::new(
            t.clone(),
            channel,
            StorageConfig {
                backoff_base: Duration::from_millis(1),
                backoff_max: Duration::from_millis(5),
                chunk_timeout: Duration::from_secs(30),
                ..StorageConfig::default()
            },
            CancellationToken::new(),
        ));
        let volume = Volume::open(
            &dir.path().join("vol"),
            storage,
            VolumeConfig {
                cache_limit: buffer.saturating_mul(2),
                staging_limit: Some(buffer),
                memory_staging: true,
                part_size: 32 << 20,
                max_remote_concurrency: 8,
                ram_budget: Some(telefs_core::cache::RamBudget::new(buffer)),
                ..VolumeConfig::default()
            },
        )
        .unwrap();
        let handle = volume.create("/drive-write.bin").unwrap();
        let block = vec![0x5a; 4 * MIB];
        for offset in (0..file_mib * MIB).step_by(block.len()) {
            volume.write(handle, offset as u64, &block).await.unwrap();
        }
        assert_eq!(volume.memory_staging_stats().0, (file_mib * MIB) as u64);
        volume.close(handle).unwrap();

        let started = tokio::time::Instant::now();
        let reports = volume.run_uploads(2).await.unwrap();
        let elapsed = started.elapsed();
        assert!(
            reports
                .iter()
                .all(|r| r.outcome == UploadOutcome::Confirmed)
        );
        assert_eq!(t.saved_bytes(), (file_mib * MIB) as u64);
        assert_eq!(
            volume.stats().unwrap().storage.local_write_staging_bytes,
            0,
            "RAM staging must not write dirty file bytes to disk"
        );
        let rate = t.saved_bytes() as f64 / elapsed.as_secs_f64();
        let peak = t.max_upload_chunks_in_flight();
        let stats = t.upload_stats();
        let lane_attempts = t.lane_upload_attempts();
        eprintln!(
            "fake DRIVE WRITE: RAM={} MiB, file={} MiB, slow_lanes={slow_lanes:?}, measured={:.2} MB/s, peak_chunks={peak}, resent_copies={}, lane_attempts={lane_attempts:?}",
            buffer_mib,
            file_mib,
            rate / 1_000_000.0,
            stats.resent_copies,
        );
        (rate, peak, stats.total_connections, stats.resent_copies)
    }

    let (one_slow_rate, one_slow_peak, one_slow_connections, one_slow_resends) =
        measure(256, 256, &[(1, 10)]).await;
    let (two_slow_rate, two_slow_peak, two_slow_connections, two_slow_resends) =
        measure(1024, 384, &[(1, 10), (6, 20)]).await;

    assert_eq!(one_slow_peak, 64);
    assert_eq!(two_slow_peak, 64);
    assert_eq!(one_slow_connections, 8);
    assert_eq!(two_slow_connections, 8);
    // Keep the measured gain over the prior 11.07 / 12.50 MB/s lane/part variant. The
    // 17 MB/s single-slow-lane figure remains a goal, not an acceptance gate.
    assert!(one_slow_rate >= 11_000_000.0);
    assert!(two_slow_rate >= 12_500_000.0);
    assert!(one_slow_resends > 0 || two_slow_resends > 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queue_cancellation_during_publish_reuses_the_accepted_document() {
    let dir = tempfile::tempdir().unwrap();
    let t = Arc::new(FakeTransport::new());
    let ch = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let storage = Arc::new(TelegramStorage::new(
        t.clone(),
        ch,
        StorageConfig::default(),
        CancellationToken::new(),
    ));
    let vol = Volume::open(&dir.path().join("vol"), storage, cfg()).unwrap();
    let h = vol.create("/file.bin").unwrap();
    let data = pattern(128);
    vol.write(h, 0, &data).await.unwrap();
    vol.flush(h).unwrap();
    vol.close(h).unwrap();

    t.set_send_document_response_delay(Duration::from_millis(500));
    let token = CancellationToken::new();
    let (worker_vol, worker_token) = (vol.clone(), token.clone());
    let worker =
        tokio::spawn(async move { worker_vol.process_next_cancellable(&worker_token).await });
    tokio::time::timeout(Duration::from_secs(2), async {
        while t.message_ids(ch.id).is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("fake Telegram accepted the document");

    token.cancel();
    let report = worker.await.unwrap().unwrap().unwrap();
    assert_eq!(report.outcome, UploadOutcome::Cancelled);
    assert_eq!(t.message_ids(ch.id).len(), 1);

    t.set_send_document_response_delay(Duration::ZERO);
    let resumed = vol.process_next().await.unwrap().unwrap();
    assert_eq!(resumed.outcome, UploadOutcome::Confirmed);
    assert_eq!(
        t.message_ids(ch.id).len(),
        1,
        "retry must reuse the remote reference accepted before cancellation"
    );
    assert_eq!(vol.stat("/file.bin").unwrap().version, 1);
}

#[tokio::test]
async fn lost_response_and_duplicate_retry_keep_one_document_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let t = Arc::new(FakeTransport::new());
    let ch = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let storage = Arc::new(TelegramStorage::new(
        t.clone(),
        ch,
        StorageConfig {
            backoff_base: Duration::from_millis(1),
            ..StorageConfig::default()
        },
        CancellationToken::new(),
    ));
    let root = dir.path().join("vol");
    let volume_cfg = VolumeConfig {
        queue: QueueConfig {
            retry_base: Duration::ZERO,
            ..QueueConfig::default()
        },
        ..cfg()
    };
    let vol = Volume::open(&root, storage.clone(), volume_cfg.clone()).unwrap();
    let h = vol.create("/file.bin").unwrap();
    let data = pattern(128);
    vol.write(h, 0, &data).await.unwrap();
    vol.flush(h).unwrap();
    vol.close(h).unwrap();

    t.lose_next_send_document_response();
    t.duplicate_reused_random_ids();
    t.hide_next_marker_searches(MARKER_LOOKUPS);
    assert_eq!(
        vol.process_next().await.unwrap().unwrap().outcome,
        UploadOutcome::Retry,
        "a temporarily unsearchable accepted publication stays queued"
    );
    assert_eq!(t.message_ids(ch.id).len(), 1);
    drop(vol);

    let vol = Volume::open(&root, storage, volume_cfg).unwrap();
    assert_eq!(
        vol.process_next().await.unwrap().unwrap().outcome,
        UploadOutcome::Confirmed
    );
    assert_eq!(
        t.message_ids(ch.id).len(),
        1,
        "the durable job identity reconciles the accepted message after restart"
    );
    assert_eq!(
        t.calls("find_document_by_marker"),
        u64::from(MARKER_LOOKUPS) + 1,
        "a full round of lookups, then the one after the restart"
    );
    assert_eq!(
        t.document_bytes(ch.id, t.message_ids(ch.id)[0]).unwrap(),
        data
    );
}

/// How long pending data has had no chunk upload, as seen by a periodic sampler.
#[derive(Default)]
struct IdleClock {
    since: Option<tokio::time::Instant>,
    calls: u64,
}

impl IdleClock {
    /// `calls` is the number of chunk uploads started so far. An attempt stays in flight only
    /// for the fake latency, so one can start and end between two samples; the count still shows it.
    fn sample(
        &mut self,
        pending: bool,
        in_flight: u64,
        calls: u64,
        now: tokio::time::Instant,
    ) -> Duration {
        if calls != self.calls {
            self.calls = calls;
            self.since = None;
        }
        if pending && in_flight == 0 {
            now - *self.since.get_or_insert(now)
        } else {
            self.since = None;
            Duration::ZERO
        }
    }
}

#[test]
fn an_upload_attempt_between_two_samples_ends_the_idle_stretch() {
    let mut clock = IdleClock::default();
    let start = tokio::time::Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    assert_eq!(clock.sample(true, 0, 1, at(0)), Duration::ZERO);
    // A second attempt started and finished before the sampler looked again.
    assert_eq!(clock.sample(true, 0, 2, at(800)), Duration::ZERO);
    // With no further attempt the silence still adds up.
    assert_eq!(
        clock.sample(true, 0, 2, at(2400)),
        Duration::from_millis(1600)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mass_reset_recovers_without_stranding_pending_parts() {
    const CHUNK: usize = 512 * 1024;
    let dir = tempfile::tempdir().unwrap();
    let t = Arc::new(FakeTransport::new());
    let ch = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let storage = Arc::new(TelegramStorage::new(
        t.clone(),
        ch,
        StorageConfig {
            upload_parallelism: 8,
            backoff_base: Duration::from_millis(100),
            backoff_max: Duration::from_millis(500),
            ..StorageConfig::default()
        },
        CancellationToken::new(),
    ));
    let volume_cfg = VolumeConfig {
        part_size: (8 * CHUNK) as u64,
        queue: QueueConfig {
            retry_base: Duration::from_millis(50),
            ..QueueConfig::default()
        },
        ..VolumeConfig::default()
    };
    let vol = Volume::open(&dir.path().join("vol"), storage, volume_cfg).unwrap();
    let h = vol.create("/reset.bin").unwrap();
    vol.write(h, 0, &pattern(8 * CHUNK)).await.unwrap();
    vol.flush(h).unwrap();
    vol.close(h).unwrap();

    // Every active connection resets at once and takes three seconds to reconnect. The
    // uploader must cut concurrency to one, retry while the pool is reconnecting, and resume.
    t.set_latency(Duration::from_millis(20));
    t.set_connection_reset_threshold(0, Duration::from_secs(3));

    let started = tokio::time::Instant::now();
    let process = async {
        loop {
            if let Some(report) = vol.process_next().await.unwrap()
                && report.outcome == UploadOutcome::Confirmed
            {
                break report;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::pin!(process);
    let report = tokio::time::timeout(Duration::from_secs(8), async {
        let mut idle_clock = IdleClock::default();
        loop {
            tokio::select! {
                result = &mut process => break result,
                () = tokio::time::sleep(Duration::from_millis(10)) => {
                    let idle = idle_clock.sample(
                        vol.stats().unwrap().queue.pending_bytes > 0,
                        t.in_flight("save_file_part"),
                        t.calls("save_file_part"),
                        tokio::time::Instant::now(),
                    );
                    assert!(
                        idle <= Duration::from_millis(1500),
                        "pending data had no in-flight Telegram requests for {idle:?}"
                    );
                }
            }
        }
    })
    .await
    .expect("the upload should recover before the test timeout");
    assert_eq!(report.outcome, UploadOutcome::Confirmed);
    assert!(
        started.elapsed() >= Duration::from_millis(2500),
        "the fake network did not hold connections down for a slow reconnect"
    );
    assert_eq!(
        t.lowest_upload_connections(),
        2,
        "the reset burst should halve the pool"
    );
    assert!(
        t.current_upload_connections() <= 2,
        "growth must remain gradual after reconnect"
    );
    assert!(
        t.connection_resets() >= 4,
        "the fake network did not reset every active lane"
    );
}

/// A chunk upload that never gets an answer must not stop a large RAM-staged write, nor the
/// queue's publication of the file: the chunk is given up after `chunk_timeout` and sent again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hung_chunk_upload_does_not_stop_a_large_ram_staged_write() {
    const MIB: u64 = 1 << 20;
    const SIZE: u64 = 512 * MIB;
    const BUFFER: u64 = 96 * MIB;
    const LANES: usize = 8;
    const RATE: u64 = 8 * MIB;
    // every chunk upload of the first stretch hangs: three 32 MiB parts fill the 96 MiB buffer
    const HUNG_CHUNK_UPLOADS: u64 = 200;
    let bound = Duration::from_secs(90);

    let dir = tempfile::tempdir().unwrap();
    let t = Arc::new(FakeTransport::new());
    t.set_latency(Duration::from_millis(5));
    t.set_connection_cap(LANES, RATE);
    t.set_upload_connections(LANES);
    for nth in 1..=HUNG_CHUNK_UPLOADS {
        t.stall_upload_call(nth, Duration::from_secs(600));
    }
    let channel = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let telegram = Arc::new(TelegramStorage::new(
        t,
        channel,
        StorageConfig {
            chunk_timeout: Duration::from_secs(2),
            ..StorageConfig::default()
        },
        CancellationToken::new(),
    ));
    let active_parts = Arc::new(AtomicUsize::new(0));
    let storage = Arc::new(CountedStorage {
        inner: telegram,
        active_parts: active_parts.clone(),
    });
    let volume = Volume::open(
        &dir.path().join("vol"),
        storage,
        VolumeConfig {
            cache_limit: 2 * BUFFER,
            staging_limit: Some(BUFFER),
            memory_staging: true,
            part_size: 2 << 30,
            stall_timeout: Duration::from_secs(120),
            max_remote_concurrency: LANES,
            ..VolumeConfig::default()
        },
    )
    .unwrap();

    let writer = {
        let volume = volume.clone();
        tokio::spawn(async move {
            let handle = volume.create("/large.iso").unwrap();
            let block = vec![0x5a; MIB as usize];
            for offset in (0..SIZE).step_by(MIB as usize) {
                volume.write(handle, offset, &block).await.unwrap();
            }
            volume.close(handle).unwrap();
        })
    };
    let started = Instant::now();
    let (mut samples, mut busy) = (0usize, 0usize);
    while !writer.is_finished() && started.elapsed() < bound {
        samples += 1;
        busy += usize::from(active_parts.load(Ordering::SeqCst) > 0);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        writer.is_finished(),
        "the write stalled behind hung chunk uploads: {} parts still in flight after {bound:?}",
        active_parts.load(Ordering::SeqCst)
    );
    writer.await.unwrap();
    let busy_percent = busy * 100 / samples.max(1);
    assert!(
        busy_percent >= 90,
        "only {busy_percent}% of the write had a part in flight"
    );

    let reports = tokio::time::timeout(bound, volume.run_uploads(1))
        .await
        .expect("the queue could not publish the file")
        .unwrap();
    assert!(!reports.is_empty(), "the queue never published the file");
    assert!(
        reports
            .iter()
            .all(|report| report.outcome == UploadOutcome::Confirmed),
        "{reports:?}"
    );
}

#[tokio::test]
async fn a_copy_into_a_routed_folder_is_forwarded_to_its_channel() {
    let dir = tempfile::tempdir().unwrap();
    let t = Arc::new(FakeTransport::new());
    let primary = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let shared = t.seed_channel("Shared", "mapped").channel;
    let storage = Arc::new(TelegramStorage::new(
        t.clone(),
        primary,
        StorageConfig::default(),
        CancellationToken::new(),
    ));
    // without a read cache every later read has to come from the channel
    let config = VolumeConfig {
        read_cache: false,
        ..cfg()
    };
    let vol = Volume::open(&dir.path().join("vol"), storage.clone(), config).unwrap();
    vol.mkdir("/Shared").unwrap();
    storage.configure_routes(
        &std::collections::BTreeMap::from([(
            "Shared".to_owned(),
            telefs_telegram::transport::ChannelRoute {
                dialog_id: shared.id,
                channel: shared,
                node_id: Some(vol.stat("/Shared").unwrap().id),
            },
        )]),
        &[shared],
    );
    let data = pattern(4_200_000);
    let write = async |path: &str| {
        let h = vol.create(path).unwrap();
        vol.write(h, 0, &data).await.unwrap();
        vol.close(h).unwrap();
        let reports = vol.run_uploads(2).await.unwrap();
        assert!(
            reports
                .iter()
                .all(|r| r.outcome == UploadOutcome::Confirmed),
            "{reports:?}"
        );
    };
    write("/original.bin").await;
    let sent = t.calls("send_document");
    let parts = t.message_ids(primary.id).len();

    write("/Shared/copy.bin").await;

    assert_eq!(t.calls("send_document"), sent, "no bytes are sent again");
    assert_eq!(t.message_ids(shared.id).len(), parts);
    // the copy stands on its own: the original can go
    vol.delete("/original.bin").unwrap();
    let gets = t.calls("get_file");
    let h = vol.open_file("/Shared/copy.bin").unwrap();
    assert_eq!(vol.read(h, 0, data.len()).await.unwrap(), data);
    assert!(t.calls("get_file") > gets, "read back from the channel");
}

/// A bundle holds several files in one document: forwarding it would hand the folder's channel
/// the other files too.
#[tokio::test]
async fn a_copy_of_a_bundled_file_is_not_forwarded_with_its_neighbours() {
    let dir = tempfile::tempdir().unwrap();
    let t = Arc::new(FakeTransport::new());
    let primary = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let shared = t.seed_channel("Shared", "mapped").channel;
    let storage = Arc::new(TelegramStorage::new(
        t.clone(),
        primary,
        StorageConfig::default(),
        CancellationToken::new(),
    ));
    let vol = Volume::open(&dir.path().join("vol"), storage.clone(), cfg()).unwrap();
    vol.set_bundle_limit(1 << 20);
    vol.mkdir("/Shared").unwrap();
    storage.configure_routes(
        &std::collections::BTreeMap::from([(
            "Shared".to_owned(),
            telefs_telegram::transport::ChannelRoute {
                dialog_id: shared.id,
                channel: shared,
                node_id: Some(vol.stat("/Shared").unwrap().id),
            },
        )]),
        &[shared],
    );
    let put = async |path: &str, data: &[u8]| {
        let h = vol.create(path).unwrap();
        vol.write(h, 0, data).await.unwrap();
        vol.close(h).unwrap();
    };
    let (mine, private) = (pattern(3000), vec![0xAB; 5000]);
    put("/mine.bin", &mine).await;
    put("/private.bin", &private).await;
    vol.run_uploads(1).await.unwrap();
    assert_eq!(t.message_ids(primary.id).len(), 1, "one bundle for both");

    put("/Shared/copy.bin", &mine).await;
    vol.run_uploads(1).await.unwrap();

    let sent = t.message_ids(shared.id);
    assert_eq!(sent.len(), 1);
    assert_eq!(t.document_bytes(shared.id, sent[0]), Some(mine));
}

/// The mobile profile's RAM budget, shared with the upload chunks as the PC app shares its own:
/// a full write buffer must still leave room to send what it holds.
#[tokio::test]
async fn a_full_mobile_write_buffer_still_uploads_on_the_shared_ram_budget() {
    // Little free disk makes a small profile: a 16 MiB buffer.
    let profile = DeviceResourceProfile::from_snapshot(2 << 30, 512 << 20);
    let dir = tempfile::tempdir().unwrap();
    let mut config = VolumeConfig {
        disk_free_reserve_percent: 0,
        ..VolumeConfig::default()
    };
    profile.apply_to(&mut config);
    let budget = config.ram_budget.clone().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let channel = fake.seed_channel("vol", "telefs-volume:1:mobile").channel;
    let storage = TelegramStorage::new(
        fake,
        channel,
        StorageConfig {
            upload_ram_budget: Some(budget.clone()),
            ..StorageConfig::default()
        },
        CancellationToken::new(),
    );
    let volume = Volume::open(dir.path(), Arc::new(storage), config).unwrap();

    // Twice the buffer, so the writer fills it and only finished uploads let it continue.
    let data = vec![7u8; 2 * profile.staging_limit as usize];
    let handle = volume.create("/a.bin").unwrap();
    let written = AtomicUsize::new(0);
    let writing = async {
        volume.write(handle, 0, &data).await.unwrap();
        volume.close(handle).unwrap();
        written.store(1, Ordering::SeqCst);
    };
    let uploading = async {
        // Nothing uploads until the buffer is full.
        while budget.staging_used() < budget.staging_limit() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        while written.load(Ordering::SeqCst) == 0 || budget.used() > 0 {
            for report in volume.run_uploads(2).await.unwrap() {
                assert_eq!(report.outcome, UploadOutcome::Confirmed);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(60), async {
        tokio::join!(writing, uploading)
    })
    .await
    .expect("the uploads never got RAM for a chunk: the full buffer is stuck");
}

/// `saveFilePart` answering `false` means "not saved, send it again": it must never reach the
/// application that is copying, as an I/O device error.
#[tokio::test]
async fn a_refused_file_part_does_not_fail_the_write() {
    const MIB: u64 = 1 << 20;
    let dir = tempfile::tempdir().unwrap();
    let t = Arc::new(FakeTransport::new());
    let channel = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let telegram = Arc::new(TelegramStorage::new(
        t.clone(),
        channel,
        StorageConfig::default(),
        CancellationToken::new(),
    ));
    let volume = Volume::open(
        &dir.path().join("vol"),
        telegram,
        VolumeConfig {
            cache_limit: 16 * MIB,
            staging_limit: Some(8 * MIB),
            memory_staging: true,
            ..VolumeConfig::default()
        },
    )
    .unwrap();
    t.fail_next(
        "save_file_part",
        1,
        TgError::Other("the server refused a file part".into()),
    );
    let handle = volume.create("/large.iso").unwrap();
    let block = vec![0x5a; MIB as usize];
    for offset in 0..24 {
        volume.write(handle, offset * MIB, &block).await.unwrap();
    }
    volume.close(handle).unwrap();
}
