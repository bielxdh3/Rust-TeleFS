//! Dirty content kept per block: edits fetch and re-upload only what they touch, and a file's
//! bytes always match a plain in-memory model, whatever mix of writes, truncates, uploads and
//! restarts led there.

mod common;

use common::*;
use telefs_core::crypto::{KdfParams, MasterKey, MemoryKeyStore, create_key};
use telefs_core::error::ErrorKind;
use telefs_core::storage::Op;

fn new_key() -> MasterKey {
    let params = KdfParams {
        memory_kib: 8,
        iterations: 1,
        parallelism: 1,
    };
    create_key(&MemoryKeyStore::new(), "password1", params).unwrap()
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

fn apply_write(model: &mut Vec<u8>, offset: usize, data: &[u8]) {
    if model.len() < offset + data.len() {
        model.resize(offset + data.len(), 0);
    }
    model[offset..offset + data.len()].copy_from_slice(data);
}

async fn check(fx: &Fx, path: &str, model: &[u8], what: &str) {
    let h = fx.vol.open_file(path).unwrap();
    assert_eq!(
        fx.vol.stat(path).unwrap().size,
        model.len() as u64,
        "{what}: size"
    );
    let got = fx.vol.read(h, 0, model.len() + 50).await.unwrap();
    assert!(got == model, "{what}: content differs");
    fx.vol.close(h).unwrap();
}

/// Random operations on one file against a `Vec<u8>` model.
async fn model_run(seed: u64, part_size: u64, key: Option<MasterKey>, staging: Option<u64>) {
    let mut cfg = config(part_size, 1 << 20);
    cfg.staging_limit = staging;
    cfg.stall_timeout = Duration::from_millis(30);
    let mut fx = Fx::with_config(cfg);
    if let Some(k) = key {
        fx.key = Some(k);
        fx.reopen();
    }
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut model: Vec<u8> = Vec::new();
    let mut h = fx.vol.create("/f").unwrap();
    for step in 0..60 {
        let what = format!("seed {seed} part {part_size} step {step}");
        match rng.below(10) {
            0..=4 => {
                let offset = rng.below(model.len() as u64 + 300) as usize;
                let len = 1 + rng.below(700) as usize;
                let data: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
                match fx.vol.write(h, offset as u64, &data).await {
                    Ok(()) => apply_write(&mut model, offset, &data),
                    // a full write queue refuses a write whole: nothing changed
                    Err(e) if staging.is_some() && e.kind() == ErrorKind::NoSpace => {}
                    Err(e) => panic!("{what}: {e}"),
                }
            }
            5 | 6 => {
                let len = rng.below(model.len() as u64 + 400) as usize;
                match fx.vol.truncate(h, len as u64).await {
                    Ok(()) => model.resize(len, 0),
                    Err(e) if staging.is_some() && e.kind() == ErrorKind::NoSpace => {}
                    Err(e) => panic!("{what}: {e}"),
                }
            }
            7 => {
                fx.vol.flush(h).unwrap();
                fx.upload_all().await;
                if rng.below(2) == 0 {
                    // forget the clean cache: every later read comes from the remote
                    fx.vol.close(h).unwrap();
                    fx.reopen_with_cold_cache();
                    h = fx.vol.open_file("/f").unwrap();
                }
            }
            8 => {
                // a restart with unconfirmed data on disk
                fx.vol.flush(h).unwrap();
                fx.vol.close(h).unwrap();
                fx.reopen();
                h = fx.vol.open_file("/f").unwrap();
            }
            _ => {
                let got = fx.vol.read(h, 0, model.len() + 50).await.unwrap();
                assert!(got == model, "{what}: content differs");
            }
        }
        let got = fx.vol.read(h, 0, model.len() + 50).await.unwrap();
        assert!(got == model, "{what}: content differs after the step");
        assert_eq!(
            fx.vol.fstat(h).unwrap().size,
            model.len() as u64,
            "{what}: size"
        );
    }
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;
    fx.vol.close(h).unwrap();
    fx.reopen_with_cold_cache();
    check(&fx, "/f", &model, &format!("seed {seed} final cold read")).await;
}

#[tokio::test]
async fn random_edits_match_a_plain_model_plaintext() {
    for seed in 1..=12 {
        model_run(seed, [300, 1024, 700][seed as usize % 3], None, None).await;
    }
}

#[tokio::test]
async fn random_edits_match_a_plain_model_encrypted() {
    for seed in 100..=105 {
        let key = new_key();
        model_run(seed, [512, 1000][seed as usize % 2], Some(key), None).await;
    }
}

#[tokio::test]
async fn a_small_edit_of_a_large_remote_file_fetches_and_uploads_one_part() {
    let mut fx = Fx::new(1024, 1 << 20);
    let data = pattern(16 * 1024);
    let h = fx.put_file("/big", &data).await;
    fx.upload_all().await;
    fx.vol.close(h).unwrap();
    fx.reopen_with_cold_cache();
    assert_eq!(fx.storage.part_count(), 16);
    let (gets, puts, get_bytes) = (
        fx.storage.calls(Op::Get),
        fx.storage.calls(Op::Put),
        fx.storage.get_bytes(),
    );
    let h = fx.vol.open_file("/big").unwrap();
    fx.vol.write(h, 5000, b"EDITED").await.unwrap();
    assert!(
        fx.storage.get_bytes() - get_bytes <= 256,
        "the edit needed one 256-byte block, not the file: {}",
        fx.storage.get_bytes() - get_bytes
    );
    assert!(fx.storage.calls(Op::Get) > gets);
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;
    assert_eq!(
        fx.storage.calls(Op::Put) - puts,
        1,
        "only the touched part is uploaded"
    );
    assert!(
        fx.storage.get_bytes() - get_bytes <= 1024,
        "at most the touched part came down: {}",
        fx.storage.get_bytes() - get_bytes
    );
    assert_eq!(fx.vol.stats().unwrap().queue.obsolete_parts, 16);
    assert_eq!(
        fx.vol.process_deletions(100).await.unwrap(),
        1,
        "only the replaced part leaves the remote; the 15 shared ones stay referenced"
    );
    assert_eq!(fx.storage.part_count(), 16);
    fx.vol.close(h).unwrap();
    fx.reopen_with_cold_cache();
    let mut want = data;
    want[5000..5006].copy_from_slice(b"EDITED");
    check(&fx, "/big", &want, "after the edit").await;
}

#[tokio::test]
async fn a_reused_encrypted_part_still_opens_after_the_file_was_republished() {
    let key = new_key();
    let mut fx = Fx::encrypted(1000, 1 << 20, key);
    let data = pattern(5000);
    let h = fx.put_file("/e", &data).await;
    fx.upload_all().await;
    fx.vol.write(h, 10, b"x").await.unwrap(); // version 2 reuses parts 1..=4 of version 1
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;
    fx.vol.write(h, 4990, b"y").await.unwrap(); // version 3 reuses parts sealed under version 1
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;
    fx.vol.process_deletions(100).await.unwrap();
    let mut want = data;
    want[10] = b'x';
    want[4990] = b'y';
    fx.vol.close(h).unwrap();
    fx.reopen_with_cold_cache();
    check(&fx, "/e", &want, "encrypted reuse").await;
}

#[tokio::test]
async fn random_edits_match_a_plain_model_with_a_small_write_queue() {
    for seed in 200..=211 {
        model_run(seed, 4096, None, Some([1024, 2048][seed as usize % 2])).await;
    }
}

#[tokio::test]
async fn random_edits_match_a_plain_model_with_a_small_write_queue_encrypted() {
    for seed in 300..=305 {
        model_run(seed, 4096, Some(new_key()), Some(2048)).await;
    }
}

// ---------- the write queue is bounded, whatever the file size ----------

fn queue_config(staging: u64) -> telefs_core::volume::VolumeConfig {
    let mut cfg = config(1 << 20, 1 << 20);
    cfg.staging_limit = Some(staging);
    cfg
}

/// `len` bytes of a pattern that depends on the absolute position `at` only.
fn chunk(at: u64, len: usize) -> Vec<u8> {
    (at..at + len as u64)
        .map(|p| ((p * 31 + p / 251) % 251) as u8)
        .collect()
}

/// Write `total` bytes in odd-sized chunks; returns the most unconfirmed bytes held locally.
async fn write_stream(fx: &Fx, path: &str, total: u64) -> u64 {
    let h = fx.vol.create(path).unwrap();
    let (mut at, mut peak, mut i) = (0u64, 0u64, 0u64);
    while at < total {
        let len = (700 + (i * 37) % 300).min(total - at) as usize;
        let data = chunk(at, len);
        fx.vol.write(h, at, &data).await.unwrap();
        at += len as u64;
        i += 1;
        peak = peak.max(fx.vol.stats().unwrap().storage.upload_queue_bytes);
    }
    fx.vol.flush(h).unwrap();
    fx.vol.close(h).unwrap();
    peak
}

async fn verify_stream(fx: &Fx, path: &str, total: u64) {
    let h = fx.vol.open_file(path).unwrap();
    let mut at = 0u64;
    while at < total {
        let len = 5000.min(total - at) as usize;
        let got = fx.vol.read(h, at, len).await.unwrap();
        assert!(got == chunk(at, len), "stream differs at {at}");
        at += len as u64;
    }
}

#[tokio::test]
async fn a_file_far_larger_than_the_write_queue_uploads_with_bounded_local_bytes() {
    let limit = 4096;
    let mut peaks = Vec::new();
    for total in [64 << 10, 512 << 10] {
        let mut fx = Fx::with_config(queue_config(limit));
        let peak = write_stream(&fx, "/big", total).await;
        assert!(
            fx.storage.calls(Op::Put) > 0,
            "parts left while the file was still being written"
        );
        fx.upload_all().await;
        assert_eq!(fx.vol.stat("/big").unwrap().size, total);
        fx.reopen_with_cold_cache();
        verify_stream(&fx, "/big", total).await;
        assert!(
            peak <= limit,
            "{total}: peak {peak} over the queue of {limit}"
        );
        peaks.push(peak);
    }
    assert!(
        peaks[1] <= peaks[0] + 1024,
        "eight times the data, the same bounded peak: {peaks:?}"
    );
}

#[tokio::test]
async fn ssd_saving_mode_does_not_write_a_64_mib_copy_to_local_staging() {
    let total = 64 << 20;
    let buffer_limit = 8 << 20;
    let mut cfg = config(1 << 20, 128 << 20);
    cfg.staging_limit = Some(buffer_limit);
    cfg.memory_staging = true;
    cfg.block_size = 1 << 20;
    let fx = Fx::with_config(cfg);
    let h = fx.vol.create("/copy").unwrap();

    for offset in (0..total).step_by(1 << 20) {
        fx.vol
            .write(h, offset as u64, &chunk(offset as u64, 1 << 20))
            .await
            .unwrap();
    }
    // RAM-only data is queued for upload but not durable: the flush says so (F01)
    assert_eq!(fx.vol.flush(h).unwrap_err().kind(), ErrorKind::Io);
    fx.vol.close(h).unwrap();
    fx.upload_all().await;

    let written = fx.vol.stats().unwrap().storage.local_write_staging_bytes;
    let (buffered, peak_buffered) = fx.vol.memory_staging_stats();
    let (_, peak_write_buffer) = fx.vol.write_buffer_stats();
    assert_eq!(buffered, 0, "confirmed RAM blocks should be released");
    assert!(
        peak_buffered > 0,
        "the copy should use the RAM staging buffer"
    );
    assert!(
        peak_buffered <= buffer_limit,
        "peak RAM buffer {peak_buffered} exceeds its {buffer_limit}-byte cap"
    );
    assert!(
        peak_write_buffer <= buffer_limit + (1 << 20),
        "peak app-managed RAM buffer {peak_write_buffer} exceeds the {buffer_limit}-byte queue plus one 1 MiB upload block"
    );
    assert!(
        written <= buffer_limit,
        "the 64 MiB copy wrote {written} bytes locally with an {buffer_limit}-byte buffer"
    );
}

#[tokio::test]
async fn a_slow_network_blocks_the_writer_instead_of_failing_it() {
    let fx = Fx::with_config(queue_config(2048));
    fx.storage.close_gate(Op::Put);
    let vol = fx.vol.clone();
    let writer = tokio::spawn(async move {
        let h = vol.create("/slow").unwrap();
        for i in 0..40u64 {
            vol.write(h, i * 512, &chunk(i * 512, 512)).await?;
        }
        vol.close(h)
    });
    wait_until(|| fx.storage.max_in_flight(Op::Put) > 0).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        !writer.is_finished(),
        "the writer waits for the queue to drain"
    );
    assert!(
        fx.vol.stats().unwrap().storage.upload_queue_bytes <= 2048,
        "and holds no more than the queue allows"
    );
    fx.storage.open_gate(Op::Put);
    writer.await.unwrap().unwrap();
    fx.upload_all().await;
    verify_stream_with(&fx, "/slow", 40, 512).await;
}

#[tokio::test]
async fn ssd_saving_mode_applies_backpressure_when_the_ram_queue_is_full() {
    let mut cfg = queue_config(2048);
    cfg.memory_staging = true;
    let fx = Fx::with_config(cfg);
    fx.storage.close_gate(Op::Put);
    let vol = fx.vol.clone();
    let writer = tokio::spawn(async move {
        let h = vol.create("/slow-ram").unwrap();
        for i in 0..40u64 {
            vol.write(h, i * 512, &chunk(i * 512, 512)).await?;
        }
        vol.close(h)
    });
    wait_until(|| fx.storage.max_in_flight(Op::Put) > 0).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        !writer.is_finished(),
        "the writer waits for the RAM queue to drain"
    );
    let (buffered, peak) = fx.vol.memory_staging_stats();
    assert!(
        buffered <= 2048,
        "held {buffered} bytes over the queue limit"
    );
    assert!(peak <= 2048, "peak {peak} bytes over the queue limit");

    fx.storage.open_gate(Op::Put);
    writer.await.unwrap().unwrap();
    fx.upload_all().await;
    verify_stream_with(&fx, "/slow-ram", 40, 512).await;
}

#[tokio::test]
async fn crash_mid_ram_copy_restores_the_previous_published_file() {
    let mut fx = Fx::new(1 << 20, 32 << 20);
    let original = chunk(0, 2 << 20);
    let handle = fx.vol.create("/important.bin").unwrap();
    fx.vol.write(handle, 0, &original).await.unwrap();
    fx.vol.close(handle).unwrap();
    fx.upload_all().await;

    fx.cfg.memory_staging = true;
    fx.cfg.staging_limit = Some(2 << 20);
    fx.cfg.block_size = 1 << 20;
    fx.reopen();
    let handle = fx.vol.open_file("/important.bin").unwrap();
    fx.vol.truncate(handle, 0).await.unwrap();
    let prior_uploads = fx.storage.calls(Op::Put);
    for offset in (0..(3 << 20)).step_by(1 << 20) {
        fx.vol
            .write(handle, offset as u64, &chunk(offset as u64, 1 << 20))
            .await
            .unwrap();
    }
    assert!(
        fx.storage.calls(Op::Put) > prior_uploads,
        "a complete new part should have been uploaded before the simulated crash"
    );

    fx.reopen();
    let recovered = fx.vol.open_file("/important.bin").unwrap();
    assert_eq!(
        fx.vol.stat("/important.bin").unwrap().size,
        original.len() as u64
    );
    assert_eq!(
        fx.vol.read(recovered, 0, original.len()).await.unwrap(),
        original
    );
    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
}

#[tokio::test]
async fn ram_staged_rename_over_published_destination_waits_for_the_source_upload() {
    let mut fx = Fx::new(1 << 20, 32 << 20);
    let committed = chunk(0, 32 << 10);
    let handle = fx.vol.create("/destination.bin").unwrap();
    fx.vol.write(handle, 0, &committed).await.unwrap();
    fx.vol.close(handle).unwrap();
    fx.upload_all().await;

    fx.cfg.memory_staging = true;
    fx.cfg.staging_limit = Some(8 << 20);
    fx.reopen();
    let pending = vec![0x73; 64 << 10];
    let handle = fx.vol.create("/temporary-copy.bin").unwrap();
    fx.vol.write(handle, 0, &pending).await.unwrap();
    fx.vol.close(handle).unwrap();
    assert!(fx.vol.memory_staging_stats().0 > 0);

    let source = fx.vol.stat("/temporary-copy.bin").unwrap();
    let cache_file = fx
        .root()
        .join("cache")
        .join(format!("{:016x}.dat", source.id));
    // A RAM-only source cannot replace a published file: the catalog would then name bytes that
    // a crash discards. Nothing is staged on disk, so the replacement waits for the upload.
    assert_eq!(
        fx.vol
            .rename("/temporary-copy.bin", "/destination.bin", true)
            .unwrap_err()
            .kind(),
        ErrorKind::AlreadyExists
    );
    assert!(
        fx.vol.memory_staging_stats().0 > 0,
        "the refused source stays in RAM"
    );
    assert!(
        !cache_file.exists(),
        "nothing of the source is staged on disk"
    );
    let destination = fx.vol.open_file("/destination.bin").unwrap();
    assert_eq!(
        fx.vol.read(destination, 0, committed.len()).await.unwrap(),
        committed,
        "the published destination is untouched"
    );
    let source_handle = fx.vol.open_file("/temporary-copy.bin").unwrap();
    assert_eq!(
        fx.vol.flush(source_handle).unwrap_err().kind(),
        ErrorKind::Io,
        "RAM-only bytes are not durable locally"
    );
    fx.upload_all().await;
    let moved = fx
        .vol
        .rename("/temporary-copy.bin", "/destination.bin", true)
        .unwrap();
    assert_eq!(moved.id, source.id);
    assert_eq!(fx.vol.stat("/destination.bin").unwrap().id, source.id);
    let destination = fx.vol.open_file("/destination.bin").unwrap();
    assert_eq!(
        fx.vol.read(destination, 0, pending.len()).await.unwrap(),
        pending
    );

    fx.reopen();
    assert_eq!(
        fx.vol.stat("/destination.bin").unwrap().size,
        pending.len() as u64,
        "the replaced destination must retain the source bytes after restart"
    );
    let destination = fx.vol.open_file("/destination.bin").unwrap();
    assert_eq!(
        fx.vol.read(destination, 0, pending.len()).await.unwrap(),
        pending
    );
    assert_eq!(
        fx.vol.stat("/temporary-copy.bin").unwrap_err().kind(),
        ErrorKind::NotFound,
        "the temporary name is removed by a successful replacement"
    );
}

#[tokio::test]
async fn failed_ram_staged_replacement_keeps_published_destination_readable_after_restart() {
    let mut fx = Fx::new(1 << 20, 32 << 20);
    let committed = chunk(0, 32 << 10);
    let handle = fx.vol.create("/destination.bin").unwrap();
    fx.vol.write(handle, 0, &committed).await.unwrap();
    fx.vol.close(handle).unwrap();
    fx.upload_all().await;

    fx.cfg.memory_staging = true;
    fx.cfg.staging_limit = Some(8 << 20);
    fx.reopen();
    let pending = vec![0x73; 64 << 10];
    let handle = fx.vol.create("/temporary-copy.bin").unwrap();
    fx.vol.write(handle, 0, &pending).await.unwrap();
    fx.vol.close(handle).unwrap();
    let source = fx.vol.stat("/temporary-copy.bin").unwrap();
    assert!(fx.vol.memory_staging_stats().0 > 0);

    let blocked_cache_file = fx
        .root()
        .join("cache")
        .join(format!("{:016x}.dat", source.id));
    std::fs::create_dir(&blocked_cache_file).unwrap();

    assert_eq!(
        fx.vol
            .rename("/temporary-copy.bin", "/destination.bin", true)
            .unwrap_err()
            .kind(),
        ErrorKind::AlreadyExists,
        "a RAM-only source cannot replace a published file, whatever the local disk holds"
    );
    assert!(fx.vol.memory_staging_stats().0 > 0);
    let source = fx.vol.open_file("/temporary-copy.bin").unwrap();
    assert_eq!(
        fx.vol.read(source, 0, pending.len()).await.unwrap(),
        pending
    );
    let destination = fx.vol.open_file("/destination.bin").unwrap();
    assert_eq!(
        fx.vol.read(destination, 0, committed.len()).await.unwrap(),
        committed,
        "failed source persistence must leave the prior published destination untouched"
    );

    std::fs::remove_dir(&blocked_cache_file).unwrap();
    fx.reopen();
    let destination = fx.vol.open_file("/destination.bin").unwrap();
    assert_eq!(
        fx.vol.read(destination, 0, committed.len()).await.unwrap(),
        committed,
        "the prior destination remains readable even after RAM recovery rolls back the source"
    );
    assert_eq!(
        fx.vol.stat("/temporary-copy.bin").unwrap().size,
        0,
        "the interrupted source returns to its last committed state"
    );
}

/// F01: RAM-only data cannot be made durable locally, so a flush of it must not report success.
/// The data is still queued by the flush: the next upload makes it durable remotely.
#[tokio::test]
async fn a_flush_of_ram_only_data_fails_but_still_queues_it_for_upload() {
    let mut fx = Fx::new(1 << 20, 32 << 20);
    fx.cfg.memory_staging = true;
    fx.cfg.staging_limit = Some(8 << 20);
    fx.reopen();
    let data = chunk(0, 4 << 10);
    let handle = fx.vol.create("/ram.bin").unwrap();
    fx.vol.write(handle, 0, &data).await.unwrap();
    assert_eq!(
        fx.vol.flush(handle).unwrap_err().kind(),
        ErrorKind::Io,
        "a flush of RAM-only data must not report success"
    );
    fx.upload_all().await;
    fx.cfg.memory_staging = false;
    fx.reopen();
    let handle = fx.vol.open_file("/ram.bin").unwrap();
    assert_eq!(fx.vol.read(handle, 0, data.len()).await.unwrap(), data);
}

#[tokio::test]
async fn ram_staged_rename_without_a_collision_keeps_the_buffer_in_memory() {
    let mut fx = Fx::new(1 << 20, 32 << 20);
    fx.cfg.memory_staging = true;
    fx.cfg.staging_limit = Some(8 << 20);
    fx.reopen();

    let pending = vec![0x73; 64 << 10];
    let handle = fx.vol.create("/temporary-copy.bin").unwrap();
    fx.vol.write(handle, 0, &pending).await.unwrap();
    fx.vol.close(handle).unwrap();
    let buffered = fx.vol.memory_staging_stats().0;
    assert!(buffered > 0);

    fx.vol
        .rename("/temporary-copy.bin", "/final.bin", true)
        .unwrap();

    assert_eq!(
        fx.vol.memory_staging_stats().0,
        buffered,
        "renaming a temporary file without replacing another file must not write RAM staging to SSD"
    );
    let destination = fx.vol.open_file("/final.bin").unwrap();
    assert_eq!(
        fx.vol.read(destination, 0, pending.len()).await.unwrap(),
        pending
    );
}

#[tokio::test]
async fn normal_shutdown_syncs_disk_staged_writes_before_clearing_the_unsynced_marker() {
    let mut cfg = config(1 << 20, 32 << 20);
    cfg.boot_id = Some("boot-before-stop".into());
    let mut fx = Fx::with_config(cfg);
    let data = chunk(0, 64 << 10);
    let handle = fx.vol.create("/disk-pending.bin").unwrap();
    fx.vol.write(handle, 0, &data).await.unwrap();
    fx.vol.close(handle).unwrap();
    assert_eq!(fx.vol.sync_counters().file_fsyncs, 0);

    assert_eq!(fx.vol.persist_pending_writes_to_disk().unwrap(), 0);
    assert_eq!(fx.vol.sync_counters().file_fsyncs, 1);
    fx.cfg.boot_id = Some("boot-after-stop".into());
    fx.reopen();

    assert_eq!(fx.vol.stats().unwrap().queue.unverified, 0);
    let handle = fx.vol.open_file("/disk-pending.bin").unwrap();
    assert!(fx.vol.read(handle, 0, data.len()).await.unwrap() == data);
}

#[tokio::test]
async fn switching_to_ram_keeps_an_existing_disk_staged_entry_durable() {
    let mut fx = Fx::new(1 << 20, 32 << 20);
    let original = chunk(0, 2 << 20);
    let handle = fx.vol.create("/switch.bin").unwrap();
    fx.vol.write(handle, 0, &original).await.unwrap();
    fx.vol.close(handle).unwrap();
    fx.upload_all().await;

    let first = vec![0xa1; 32];
    let handle = fx.vol.open_file("/switch.bin").unwrap();
    fx.vol.write(handle, 500, &first).await.unwrap();
    fx.vol.flush(handle).unwrap();
    fx.vol.close(handle).unwrap();

    fx.cfg.memory_staging = true;
    fx.reopen();
    let second = vec![0xb2; 64];
    let handle = fx.vol.open_file("/switch.bin").unwrap();
    fx.vol.write(handle, 1_500, &second).await.unwrap();
    fx.vol.flush(handle).unwrap();
    fx.vol.close(handle).unwrap();
    fx.reopen();

    let mut expected = original;
    expected[500..532].copy_from_slice(&first);
    expected[1_500..1_564].copy_from_slice(&second);
    let handle = fx.vol.open_file("/switch.bin").unwrap();
    assert!(
        fx.vol.read(handle, 0, expected.len()).await.unwrap() == expected,
        "the existing disk-staged edit should survive mode switches and restarts"
    );
    assert!(fx.vol.stats().unwrap().queue.pending_bytes > 0);
}

#[tokio::test]
async fn restarting_after_a_volatile_file_was_tombstoned_does_not_block_mount() {
    let mut cfg = config(1 << 20, 32 << 20);
    cfg.memory_staging = true;
    let mut fx = Fx::with_config(cfg);
    let handle = fx.vol.create("/deleted.bin").unwrap();
    fx.vol.write(handle, 0, &chunk(0, 512)).await.unwrap();
    // RAM-only data is queued but not durable, so the flush reports that (F01)
    assert_eq!(fx.vol.flush(handle).unwrap_err().kind(), ErrorKind::Io);
    fx.vol.close(handle).unwrap();

    let conn = rusqlite::Connection::open(fx.root().join("catalog.db")).unwrap();
    assert_eq!(
        conn.execute(
            "UPDATE nodes SET deleted = 1 WHERE name = 'deleted.bin'",
            []
        )
        .unwrap(),
        1
    );
    drop(conn);

    fx.reopen();
    assert!(fx.vol.open_file("/deleted.bin").is_err());
    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
}

async fn verify_stream_with(fx: &Fx, path: &str, n: u64, len: usize) {
    let h = fx.vol.open_file(path).unwrap();
    for i in 0..n {
        assert!(
            fx.vol.read(h, i * len as u64, len).await.unwrap() == chunk(i * len as u64, len),
            "chunk {i}"
        );
    }
}

use std::time::Duration;
use telefs_core::storage::Fault;

#[tokio::test]
async fn network_failures_while_writing_delay_the_writer_but_lose_nothing() {
    let fx = Fx::with_config(queue_config(2048));
    fx.storage.fail_next(Op::Put, 3, Fault::Transient);
    let h = fx.vol.create("/flaky").unwrap();
    for i in 0..40u64 {
        fx.vol
            .write(h, i * 512, &chunk(i * 512, 512))
            .await
            .unwrap();
    }
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;
    verify_stream_with(&fx, "/flaky", 40, 512).await;
}

#[tokio::test]
async fn a_permanent_failure_fails_the_write_and_keeps_what_was_accepted() {
    let fx = Fx::with_config(queue_config(2048));
    fx.storage.fail_always(Op::Put, Fault::Permanent);
    let h = fx.vol.create("/doomed").unwrap();
    let mut accepted = 0u64;
    let mut failed = None;
    for i in 0..40u64 {
        match fx.vol.write(h, i * 512, &chunk(i * 512, 512)).await {
            Ok(()) => accepted += 1,
            Err(e) => {
                failed = Some(e);
                break;
            }
        }
    }
    let e = failed.expect("the queue fills up and the upload cannot drain it");
    assert_eq!(e.kind(), ErrorKind::StoragePermanent, "{e}");
    assert!(accepted >= 4, "the queue took what fit first: {accepted}");
    verify_stream_with(&fx, "/doomed", accepted, 512).await; // nothing accepted was lost
}

#[tokio::test]
async fn with_nothing_in_flight_a_full_queue_refuses_at_once() {
    let fx = Fx::with_config(queue_config(1024));
    let h = fx.vol.create("/scattered").unwrap();
    // one block in each of many parts: no part ever completes, so nothing can leave
    let started = std::time::Instant::now();
    let mut refused = None;
    for i in 0..20u64 {
        if let Err(e) = fx.vol.write(h, i * 4096, b"x").await {
            refused = Some(e);
            break;
        }
    }
    assert_eq!(refused.expect("full").kind(), ErrorKind::NoSpace);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "no waiting for nothing"
    );
}

#[tokio::test]
async fn rewriting_a_part_that_already_left_the_disk_brings_it_back_first() {
    let mut fx = Fx::with_config(queue_config(2048));
    let total = 20 * 1024u64;
    let h = fx.vol.create("/f").unwrap();
    let mut model = vec![0u8; total as usize];
    for i in 0..(total / 512) {
        let d = chunk(i * 512, 512);
        fx.vol.write(h, i * 512, &d).await.unwrap();
        model[(i * 512) as usize..][..512].copy_from_slice(&d);
    }
    assert!(fx.storage.calls(Op::Put) > 0);
    // overwrite the very beginning, long since uploaded and released
    fx.vol.write(h, 100, b"REWRITTEN").await.unwrap();
    model[100..109].copy_from_slice(b"REWRITTEN");
    assert!(fx.vol.read(h, 0, total as usize).await.unwrap() == model);
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;
    fx.vol.close(h).unwrap();
    fx.reopen_with_cold_cache();
    check(&fx, "/f", &model, "rewrite of a released part").await;
}

#[tokio::test]
async fn a_failed_local_write_changes_nothing_and_the_file_stays_usable() {
    let fx = Fx::new(1000, 1 << 20);
    let h = fx.vol.create("/f").unwrap();
    fx.vol.write(h, 0, &pattern(100)).await.unwrap();
    let before = fx.vol.stats().unwrap();
    let id = fx.vol.node_id(h).unwrap();
    let file = fx.root().join("cache").join(format!("{id:016x}.dat"));
    let mut perm = std::fs::metadata(&file).unwrap().permissions();
    perm.set_readonly(true); // the disk refuses the write, as a full one would
    std::fs::set_permissions(&file, perm.clone()).unwrap();
    let e = fx.vol.write(h, 1000, b"more").await.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Io, "{e}");
    #[allow(clippy::permissions_set_readonly_false)] // Windows only: the test mounts nothing
    perm.set_readonly(false);
    std::fs::set_permissions(&file, perm).unwrap();
    let after = fx.vol.stats().unwrap();
    assert_eq!(
        after.cache.dirty_bytes, before.cache.dirty_bytes,
        "no phantom bytes"
    );
    assert_eq!(fx.vol.fstat(h).unwrap().size, 100, "the file did not grow");
    assert_eq!(fx.vol.read(h, 0, 200).await.unwrap(), pattern(100));
    fx.vol.write(h, 1000, b"more").await.unwrap(); // and works again
    assert_eq!(fx.vol.read(h, 1000, 10).await.unwrap(), b"more");
}

/// Regression (real Telegram, 2 GB file, 1 GB cache): once the cache is full of this one file,
/// blocks cannot be cached any more, so every small sequential read downloaded the whole
/// block again and a read-back crawled at a fraction of the line speed. A sequential read must
/// download every remote byte at most once even when nothing more can be cached.
#[tokio::test(flavor = "multi_thread")]
async fn a_sequential_read_of_a_file_bigger_than_the_cache_downloads_each_byte_once() {
    let mut fx = Fx::new(1000, 1 << 20);
    let data = pattern(4000);
    let h = fx.put_file("/big", &data).await;
    fx.vol.close(h).unwrap();
    fx.upload_all().await;
    fx.cfg.cache_limit = 600; // two blocks: the file cannot be cached
    fx.reopen_with_cold_cache();
    let before = fx.storage.get_bytes();
    let h = fx.vol.open_file("/big").unwrap();
    let mut got = Vec::new();
    for off in (0..data.len()).step_by(16) {
        let n = 16.min(data.len() - off);
        got.extend(fx.vol.read(h, off as u64, n).await.unwrap());
    }
    assert!(got == data, "content differs");
    let downloaded = fx.storage.get_bytes() - before;
    assert!(
        downloaded <= data.len() as u64,
        "downloaded {downloaded} bytes to read a {} byte file",
        data.len()
    );
}

/// A restart rolls back what was only in RAM: the files are named until the user dismisses them.
#[tokio::test]
async fn a_restart_names_the_files_that_were_only_in_memory_until_dismissed() {
    let mut fx = Fx::new(1 << 20, 32 << 20);
    fx.cfg.memory_staging = true;
    fx.cfg.staging_limit = Some(8 << 20);
    fx.reopen();
    fx.vol.mkdir("/photos").unwrap();
    for path in ["/kept.bin", "/edited.bin"] {
        let handle = fx.put_file(path, b"sent").await;
        fx.vol.close(handle).unwrap();
    }
    fx.upload_all().await;
    for path in ["/photos/new.bin", "/edited.bin"] {
        let handle = fx
            .vol
            .open_file(path)
            .or_else(|_| fx.vol.create(path))
            .unwrap();
        fx.vol.write(handle, 0, b"only in memory").await.unwrap();
        fx.vol.close(handle).unwrap();
    }

    fx.reopen();
    let lost = ["/edited.bin", "/photos/new.bin"];
    assert_eq!(fx.vol.lost_files().unwrap(), lost);
    fx.reopen();
    assert_eq!(fx.vol.lost_files().unwrap(), lost, "shown until dismissed");
    fx.vol.dismiss_lost_files().unwrap();
    fx.reopen();
    assert!(fx.vol.lost_files().unwrap().is_empty());
}
