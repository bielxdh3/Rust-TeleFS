//! Deleting a file (what Explorer does after a cancelled copy) stops its upload at once, and a
//! writer blocked on a full RAM buffer does not hold the cancel hostage for a whole part.

mod common;

use common::*;
use std::time::Duration;
use telefs_core::storage::Op;

fn ram_config(staging: u64) -> telefs_core::volume::VolumeConfig {
    let mut cfg = config(1 << 20, 1 << 20);
    cfg.staging_limit = Some(staging);
    cfg.memory_staging = true;
    cfg
}

fn bytes(at: u64, len: usize) -> Vec<u8> {
    (at..at + len as u64).map(|p| (p % 251) as u8).collect()
}

#[tokio::test]
async fn deleting_a_file_frees_a_writer_blocked_inside_a_part_upload() {
    let fx = Fx::with_config(ram_config(2048));
    fx.storage.close_gate(Op::Put);
    let vol = fx.vol.clone();
    let writer = tokio::spawn(async move {
        let h = vol.create("/copy").unwrap();
        for i in 0..40u64 {
            vol.write(h, i * 512, &bytes(i * 512, 512)).await?;
        }
        vol.close(h)
    });
    wait_until(|| fx.storage.max_in_flight(Op::Put) > 0).await;
    let started = std::time::Instant::now();
    fx.vol.delete("/copy").unwrap();
    let done = tokio::time::timeout(Duration::from_secs(2), writer).await;
    let latency = started.elapsed();
    assert!(
        done.is_ok(),
        "the blocked writer was not released by the delete"
    );
    assert!(latency < Duration::from_secs(1), "cancel took {latency:?}");
    let puts = fx.storage.calls(Op::Put);
    fx.storage.open_gate(Op::Put);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        fx.storage.calls(Op::Put),
        puts,
        "parts were sent after the delete"
    );
    assert_eq!(
        fx.storage.part_count(),
        0,
        "a part of the deleted file was stored"
    );
}

#[tokio::test]
async fn deleting_a_queued_file_aborts_its_in_flight_upload() {
    let fx = Fx::with_config(config(1 << 20, 1 << 20));
    let h = fx.vol.create("/queued").unwrap();
    fx.vol.write(h, 0, &bytes(0, 4096)).await.unwrap();
    fx.vol.close(h).unwrap();
    fx.storage.close_gate(Op::Put);
    let vol = fx.vol.clone();
    let uploader = tokio::spawn(async move { vol.process_next().await });
    wait_until(|| fx.storage.max_in_flight(Op::Put) > 0).await;
    let started = std::time::Instant::now();
    fx.vol.delete("/queued").unwrap();
    let done = tokio::time::timeout(Duration::from_secs(2), uploader).await;
    assert!(done.is_ok(), "the upload of the deleted file kept running");
    assert!(started.elapsed() < Duration::from_secs(1));
    fx.storage.open_gate(Op::Put);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(fx.storage.part_count(), 0);
}

#[tokio::test]
async fn ram_staged_parts_are_small_so_a_blocked_write_returns_soon() {
    let mut cfg = ram_config(256 << 20);
    cfg.part_size = 128 << 20;
    cfg.cache_limit = 512 << 20;
    cfg.block_size = 1 << 20;
    let fx = Fx::with_config(cfg);
    let h = fx.vol.create("/big").unwrap();
    for i in 0..40u64 {
        fx.vol
            .write(h, i << 20, &bytes(i << 20, 1 << 20))
            .await
            .unwrap();
    }
    fx.vol.close(h).unwrap();
    fx.upload_all().await;
    let largest = fx.storage.all_parts().iter().map(Vec::len).max().unwrap();
    assert!(
        largest <= 32 << 20,
        "a RAM-staged part of {largest} bytes keeps a blocked writer waiting too long"
    );
}

/// Unmount saves the RAM-held writes; a file deleted while its handle was still open must not
/// come back from them.
#[tokio::test]
async fn a_deleted_file_with_an_open_handle_is_not_resurrected_by_the_unmount_save() {
    let mut cfg = ram_config(1 << 20);
    cfg.part_size = 1 << 19;
    let fx = Fx::with_config(cfg);
    let h = fx.vol.create("/open").unwrap();
    fx.vol.write(h, 0, &bytes(0, 600)).await.unwrap();
    assert!(fx.vol.memory_staging_stats().0 > 0, "the write sits in RAM");
    fx.vol.delete("/open").unwrap();
    assert_eq!(fx.vol.persist_pending_writes_to_disk().unwrap(), 0);
    assert!(fx.vol.stat("/open").is_err());
    assert!(fx.vol.write(h, 600, &bytes(600, 10)).await.is_err());
    fx.upload_all().await;
    assert_eq!(fx.storage.part_count(), 0);
}
