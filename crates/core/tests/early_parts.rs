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
