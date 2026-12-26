//! In RAM mode a writer must not reach a full buffer with nothing on the network: the write that
//! hits it would wait for a whole part from a standing start, and so would a cancelled copy.

mod common;

use common::*;
use telefs_core::storage::Op;

const MIB: u64 = 1 << 20;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn complete_parts_start_uploading_before_the_ram_buffer_is_full() {
    let mut cfg = config(MIB, 64 * MIB);
    cfg.memory_staging = true;
    cfg.staging_limit = Some(8 * MIB);
    cfg.block_size = 256 << 10;
    let fx = Fx::with_config(cfg);
    fx.storage.close_gate(Op::Put);
    let h = fx.vol.create("/large.bin").unwrap();

    // three of the eight parts that fit: no writer has had to wait
    for i in 0..3 {
        let data = vec![7; MIB as usize];
        fx.vol.write(h, i * MIB, &data).await.unwrap();
        fx.vol.start_ready_parts(h, i * MIB, MIB).await.unwrap();
    }

    let started = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while fx.storage.calls(Op::Put) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    fx.storage.open_gate(Op::Put);
    assert!(started.is_ok(), "nothing is on the network yet");
    fx.vol.close(h).unwrap();
    fx.upload_all().await;
}

/// The end of a file is what the writing program, or a scanner, reads back right after the copy:
/// it stays local until the file is closed instead of being sent early and released.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_end_of_the_file_stays_in_the_buffer_until_close() {
    let mut cfg = config(MIB, 64 * MIB);
    cfg.memory_staging = true;
    cfg.staging_limit = Some(8 * MIB);
    cfg.block_size = 256 << 10;
    let fx = Fx::with_config(cfg);
    let h = fx.vol.create("/large.bin").unwrap();
    fx.vol.truncate(h, 4 * MIB).await.unwrap();
    for i in 0..4 {
        let data = vec![7; MIB as usize];
        fx.vol.write(h, i * MIB, &data).await.unwrap();
        fx.vol.start_ready_parts(h, i * MIB, MIB).await.unwrap();
    }
    wait_until(|| fx.storage.calls(Op::Put) >= 3 && fx.vol.active_upload_parts() == 0).await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    let tail = fx.vol.read(h, 3 * MIB, MIB as usize).await.unwrap();
    assert_eq!(tail, vec![7; MIB as usize]);
    assert_eq!(
        fx.storage.calls(Op::Get),
        0,
        "the end of the file was released"
    );
    fx.vol.close(h).unwrap();
    fx.upload_all().await;
}

#[tokio::test]
async fn start_ready_parts_after_a_zero_length_truncate_is_a_noop() {
    let mut cfg = config(1024, 1 << 20);
    cfg.memory_staging = true;
    cfg.staging_limit = Some(2048);
    cfg.block_size = 256;
    let fx = Fx::with_config(cfg);

    let h = fx.vol.create("/written.bin").unwrap();
    fx.vol.write(h, 0, &[7; 1536]).await.unwrap();
    let buffer = fx.vol.create("/buffer.bin").unwrap();
    fx.vol.write(buffer, 0, &[9; 512]).await.unwrap();
    assert_eq!(fx.vol.memory_staging_stats().0, 2048);

    // The callback runs after write returns; another handle truncates before it gets here.
    let truncate_handle = fx.vol.open_file("/written.bin").unwrap();
    fx.vol.truncate(truncate_handle, 0).await.unwrap();
    assert_eq!(fx.vol.memory_staging_stats().0, 512);

    fx.vol.start_ready_parts(h, 0, 1536).await.unwrap();
    assert_eq!(fx.vol.active_upload_parts(), 0);
}
