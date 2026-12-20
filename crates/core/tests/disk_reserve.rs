//! The disk write queue (the "safer on power loss" mode) may fill the cache folder's disk until
//! a share of it is left free; at the reserve writes wait instead of failing at once.

mod common;

use common::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use telefs_core::volume::FreeSpace;

const TOTAL: u64 = 10_000;

fn config_with_free(free: &Arc<AtomicU64>, stall: Duration) -> telefs_core::volume::VolumeConfig {
    let mut cfg = config(1 << 20, 1 << 20);
    cfg.staging_limit = Some(1 << 20);
    cfg.stall_timeout = stall;
    let free = free.clone();
    cfg.disk_free_reserve_percent = 10;
    cfg.free_space = Some(FreeSpace::new(move || {
        Some((free.load(Ordering::SeqCst), TOTAL))
    }));
    cfg
}

#[tokio::test]
async fn a_write_that_would_leave_less_than_the_reserve_free_is_refused() {
    // reserve = 10% of 10 000 = 1 000 bytes
    let free = Arc::new(AtomicU64::new(1_200));
    let fx = Fx::with_config(config_with_free(&free, Duration::from_millis(50)));
    let h = fx.vol.create("/f").unwrap();
    fx.vol.write(h, 0, &[1u8; 100]).await.unwrap(); // 1 200 - 100 stays above 1 000
    let e = fx.vol.write(h, 100, &[1u8; 300]).await.unwrap_err(); // would go to 900 free
    assert_eq!(e.kind(), telefs_core::error::ErrorKind::NoSpace, "{e}");
}

#[tokio::test]
async fn at_the_reserve_a_write_waits_until_space_frees_up_instead_of_failing() {
    let free = Arc::new(AtomicU64::new(1_050));
    let fx = Fx::with_config(config_with_free(&free, Duration::from_secs(10)));
    let h = fx.vol.create("/f").unwrap();
    let vol = fx.vol.clone();
    let writer = tokio::spawn(async move { vol.write(h, 0, &[1u8; 300]).await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!writer.is_finished(), "the writer waits at the reserve");
    free.store(5_000, Ordering::SeqCst); // the disk has room again
    tokio::time::timeout(Duration::from_secs(5), writer)
        .await
        .expect("the writer goes on once there is room")
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn without_a_reserve_nothing_changes() {
    let mut cfg = config(1 << 20, 1 << 20);
    cfg.staging_limit = Some(1 << 20);
    let fx = Fx::with_config(cfg);
    let h = fx.vol.create("/f").unwrap();
    fx.vol.write(h, 0, &[1u8; 4_000]).await.unwrap();
}
