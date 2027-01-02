//! Read cache: retention by age, and no size limit bounded by the disk's free-space reserve.

mod common;

use common::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use telefs_core::storage::Op;
use telefs_core::volume::FreeSpace;

const DAY: Duration = Duration::from_secs(24 * 3600);

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

/// Read the whole file and return how many remote requests that took.
async fn fetches(fx: &Fx, path: &str, len: usize) -> u64 {
    let before = fx.storage.calls(Op::Get);
    let h = fx.vol.open_file(path).unwrap();
    fx.vol.read(h, 0, len).await.unwrap();
    fx.vol.close(h).unwrap();
    fx.storage.calls(Op::Get) - before
}

#[tokio::test]
async fn cached_files_not_opened_within_the_retention_are_dropped() {
    let mut cfg = config(1024, 1 << 20);
    cfg.cache_retention = Some(30 * DAY);
    let fx = Fx::with_config(cfg);
    let h = fx.put_file("/old", &pattern(700)).await;
    fx.vol.close(h).unwrap();
    fx.upload_all().await;
    let h = fx.put_file("/dirty", &pattern(300)).await;

    let day = DAY.as_millis() as i64;
    assert_eq!(fx.vol.expire_read_cache_at(now_ms() + 29 * day).unwrap(), 0);
    assert_eq!(fetches(&fx, "/old", 700).await, 0, "still cached");

    assert_eq!(
        fx.vol.expire_read_cache_at(now_ms() + 31 * day).unwrap(),
        700
    );
    assert!(fetches(&fx, "/old", 700).await > 0, "expired");
    assert_eq!(
        fx.vol.read(h, 0, 300).await.unwrap(),
        pattern(300),
        "unconfirmed data is never expired"
    );
}

#[tokio::test]
async fn without_a_size_limit_the_cache_leaves_the_disk_reserve_free() {
    const TOTAL: u64 = 1_000_000;
    const RESERVE: u64 = TOTAL / 10;
    let cache = Arc::new(OnceLock::<PathBuf>::new());
    // A disk whose free space is what is left after `other` data and the cache folder.
    let other = Arc::new(AtomicU64::new(TOTAL / 2));
    let (dir, taken) = (cache.clone(), other.clone());
    let mut cfg = config(1024, u64::MAX);
    cfg.disk_free_reserve_percent = 10;
    cfg.free_space = Some(FreeSpace::new(move || {
        let cached: u64 = std::fs::read_dir(dir.get().map_or(std::path::Path::new(""), |d| d))
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok()?.metadata().ok())
            .filter(|m| m.is_file())
            .map(|m| m.len())
            .sum();
        let used = taken.load(Ordering::Relaxed) + cached;
        Some((TOTAL.saturating_sub(used), TOTAL))
    }));
    let mut fx = Fx::with_config(cfg);
    cache.set(fx.root().join("cache")).unwrap();
    for name in ["/a", "/b"] {
        let h = fx.put_file(name, &pattern(700)).await;
        fx.vol.close(h).unwrap();
    }
    fx.upload_all().await;
    fx.vol.clear_read_cache().unwrap();

    // Reopening before each check empties the small in-memory read buffer.
    assert!(fetches(&fx, "/a", 700).await > 0);
    fx.reopen();
    assert_eq!(fetches(&fx, "/a", 700).await, 0, "room on the disk: kept");

    // The disk is now exactly at the reserve: a new file only fits by replacing an old one.
    other.store(TOTAL - RESERVE - 700, Ordering::Relaxed);
    fx.reopen();
    assert!(fetches(&fx, "/b", 700).await > 0);
    fx.reopen();
    assert!(
        fetches(&fx, "/a", 700).await > 0,
        "evicted to keep the reserve"
    );

    // Writing at the reserve takes the room back from the read cache instead of waiting.
    let h = fx.put_file("/new", &pattern(500)).await;
    fx.vol.close(h).unwrap();
    fx.upload_all().await;

    // Below the reserve with nothing to give back: reads work but nothing more is kept.
    other.store(TOTAL, Ordering::Relaxed);
    fx.vol.clear_read_cache().unwrap();
    fx.reopen();
    assert!(fetches(&fx, "/a", 700).await > 0);
    fx.reopen();
    assert!(fetches(&fx, "/a", 700).await > 0, "not cached");
}
