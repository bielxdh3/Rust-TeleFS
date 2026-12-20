//! What the volume reports about local space, the upload pipeline and local writes.

mod common;

use common::*;
use std::time::Duration;
use telefs_core::storage::Op;

#[tokio::test]
async fn the_diagnostics_say_where_the_bytes_are() {
    let mut fx = Fx::new(1000, 1 << 20);
    let h = fx.put_file("/f", &pattern(2500)).await;
    let s = fx.vol.stats().unwrap().storage;
    assert_eq!(s.upload_queue_bytes, 2500, "unconfirmed data waits locally");
    assert_eq!((s.read_cache_bytes, s.confirmed_bytes), (0, 0));
    fx.upload_all().await;
    let s = fx.vol.stats().unwrap().storage;
    assert_eq!(s.upload_queue_bytes, 0, "confirmed: nothing waits any more");
    assert_eq!(s.confirmed_bytes, 2500);
    assert_eq!(
        s.read_cache_bytes, 2500,
        "the published bytes stay readable locally"
    );
    assert_eq!(
        (s.pending_confirmation_bytes, s.staged_remote_bytes),
        (0, 0)
    );
    fx.vol.close(h).unwrap();
    fx.reopen_with_cold_cache();
    let s = fx.vol.stats().unwrap().storage;
    assert_eq!((s.read_cache_bytes, s.confirmed_bytes), (0, 2500));
}

#[tokio::test]
async fn a_part_being_sent_is_pending_confirmation_and_a_confirmed_one_is_staged() {
    let fx = Fx::new(1000, 1 << 20);
    let h = fx.put_file("/f", &pattern(2500)).await;
    fx.storage.close_gate(Op::Put);
    let vol = fx.vol.clone();
    let uploader = tokio::spawn(async move { vol.run_uploads(1).await });
    wait_until(|| fx.storage.max_in_flight(Op::Put) > 0).await;
    let s = fx.vol.stats().unwrap().storage;
    assert_eq!(
        s.pending_confirmation_bytes, 1000,
        "the first part is on its way"
    );
    assert_eq!(s.staged_remote_bytes, 0);
    fx.storage.open_gate(Op::Put);
    uploader.await.unwrap().unwrap();
    fx.vol.close(h).unwrap();
    let s = fx.vol.stats().unwrap().storage;
    assert_eq!(s.pending_confirmation_bytes, 0);
    assert_eq!(s.confirmed_bytes, 2500);
}

#[tokio::test]
async fn local_writes_are_counted_by_purpose_and_survive_a_restart() {
    let mut fx = Fx::new(1000, 1 << 20);
    let h = fx.put_file("/f", &pattern(2000)).await;
    fx.upload_all().await;
    fx.vol.close(h).unwrap();
    fx.reopen_with_cold_cache();
    let before = fx.vol.stats().unwrap().storage;
    assert!(
        before.local_write_staging_bytes >= 2000,
        "the file went through the queue: {before:?}"
    );
    assert_eq!(
        before.local_write_read_cache_bytes, 0,
        "nothing was read yet"
    );
    let h = fx.vol.open_file("/f").unwrap();
    fx.vol.read(h, 0, 2000).await.unwrap();
    fx.vol.read(h, 0, 2000).await.unwrap(); // a second read is served from the cache
    let after = fx.vol.stats().unwrap().storage;
    assert_eq!(
        after.local_write_read_cache_bytes, 2000,
        "each block is written to the cache once, however often it is read"
    );
    assert_eq!(
        after.local_write_staging_bytes,
        before.local_write_staging_bytes
    );
    fx.vol.close(h).unwrap();
    fx.reopen();
    let again = fx.vol.stats().unwrap().storage;
    assert_eq!(
        again.local_write_read_cache_bytes, 2000,
        "the counters are cumulative and persistent"
    );
    assert!(again.local_write_staging_bytes >= 2000);
}

#[tokio::test]
async fn a_disabled_read_cache_writes_nothing_and_still_reads() {
    let mut cfg = config(1000, 1 << 20);
    cfg.read_cache = false;
    let mut fx = Fx::with_config(cfg);
    let data = pattern(2000);
    let h = fx.put_file("/f", &data).await;
    fx.upload_all().await;
    assert_eq!(
        fx.vol.stats().unwrap().cache.used,
        0,
        "nothing stays cached after the upload"
    );
    let gets = fx.storage.calls(Op::Get);
    assert_eq!(fx.vol.read(h, 0, 2000).await.unwrap(), data);
    assert_eq!(fx.vol.read(h, 0, 2000).await.unwrap(), data);
    assert!(
        fx.storage.calls(Op::Get) >= gets + 2,
        "every read goes to the remote"
    );
    let s = fx.vol.stats().unwrap().storage;
    assert_eq!((s.read_cache_bytes, s.local_write_read_cache_bytes), (0, 0));
    fx.vol.close(h).unwrap();
    fx.reopen();
    tokio::time::sleep(Duration::from_millis(1)).await;
}

#[tokio::test]
async fn the_cache_directory_is_configurable() {
    let dir = tempfile::tempdir().unwrap();
    let elsewhere = dir.path().join("elsewhere");
    let mut cfg = config(1000, 1 << 20);
    cfg.cache_dir = Some(elsewhere.clone());
    let fx = Fx::with_config(cfg);
    fx.put_file("/f", &pattern(100)).await;
    assert!(std::fs::read_dir(&elsewhere).unwrap().count() > 0);
    assert!(
        !fx.root().join("cache").exists(),
        "the default location is not used"
    );
}
