//! "Keep offline": marked files stay whole in the read cache.

mod common;

use common::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use telefs_core::cache::FreeSpace;
use telefs_core::storage::{Fault, Op, RemoteStorage};
use telefs_core::volume::{RemoteViewFile, VolumeConfig};

const PART: u64 = 1024;

fn now_ms() -> i64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.unwrap().as_millis() as i64
}

async fn uploaded(fx: &Fx, path: &str, data: &[u8]) {
    let h = fx.put_file(path, data).await;
    fx.upload_all().await;
    fx.vol.close(h).unwrap();
}

async fn read_all(fx: &Fx, path: &str, len: usize) -> telefs_core::error::Result<Vec<u8>> {
    let h = fx.vol.open_file(path)?;
    let data = fx.vol.read(h, 0, len).await;
    fx.vol.close(h)?;
    data
}

#[tokio::test]
async fn a_marked_folder_is_downloaded_and_opens_without_the_remote() {
    let mut fx = Fx::new(PART, 1 << 20);
    fx.vol.mkdir("/Trip").unwrap();
    let data = vec![7u8; 3000];
    uploaded(&fx, "/Trip/a.bin", &data).await;
    // the cache limit is now smaller than the marked data: the mark wins over the size limit
    fx.cfg.cache_limit = 512;
    fx.reopen_with_cold_cache();

    assert_eq!(fx.vol.set_keep_offline("/Trip", true).unwrap(), 0);
    fx.vol.fetch_offline().await.unwrap();
    assert_eq!(
        fx.vol.keep_offline_paths().unwrap(),
        vec!["/Trip".to_string()]
    );

    // the mark survives a restart, and nothing is asked of the remote again
    fx.reopen();
    fx.storage.fail_always(Op::Get, Fault::Permanent);
    assert_eq!(read_all(&fx, "/Trip/a.bin", 3000).await.unwrap(), data);
}

#[tokio::test]
async fn clear_cache_expiry_and_other_files_keep_marked_data() {
    let mut cfg = config(PART, 4096);
    cfg.cache_retention = Some(Duration::from_secs(1));
    let mut fx = Fx::with_config(cfg);
    let data = vec![1u8; 2048];
    uploaded(&fx, "/pinned.bin", &data).await;
    uploaded(&fx, "/other.bin", &vec![2u8; 4096]).await;
    fx.reopen_with_cold_cache();
    fx.vol.set_keep_offline("/pinned.bin", true).unwrap();
    fx.vol.fetch_offline().await.unwrap();

    // as large as the whole limit: the marked file is neither evicted nor in its way
    read_all(&fx, "/other.bin", 4096).await.unwrap();
    assert_eq!(fx.vol.stats().unwrap().cache.clean_bytes, 2048 + 4096);
    assert_eq!(fx.vol.clear_read_cache().unwrap(), 4096);
    assert_eq!(fx.vol.expire_read_cache_at(i64::MAX).unwrap(), 0);
    assert_eq!(fx.vol.stats().unwrap().cache.clean_bytes, 2048);

    // unmarked: the usual rules apply again
    fx.vol.set_keep_offline("/pinned.bin", false).unwrap();
    assert!(fx.vol.keep_offline_paths().unwrap().is_empty());
    assert_eq!(fx.vol.clear_read_cache().unwrap(), 2048);
}

#[tokio::test]
async fn a_new_version_of_a_marked_file_is_complete_again() {
    let fx = Fx::new(PART, 1 << 20);
    uploaded(&fx, "/a.bin", &vec![1u8; 2000]).await;
    fx.vol.set_keep_offline("/a.bin", true).unwrap();

    let h = fx.vol.open_file("/a.bin").unwrap();
    fx.vol.write(h, 0, &[9u8; 10]).await.unwrap();
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;
    fx.vol.close(h).unwrap();
    fx.vol.fetch_offline().await.unwrap();

    fx.storage.fail_always(Op::Get, Fault::Permanent);
    let mut want = vec![1u8; 2000];
    want[..10].fill(9);
    assert_eq!(read_all(&fx, "/a.bin", 2000).await.unwrap(), want);
}

#[tokio::test]
async fn marking_reports_how_much_the_cache_disk_is_short() {
    let mut cfg = config(PART, 1 << 20);
    cfg.free_space = Some(FreeSpace::new(|| Some((1000, 1_000_000))));
    let mut fx = Fx::with_config(cfg);
    uploaded(&fx, "/big.bin", &vec![3u8; 3000]).await;
    fx.reopen_with_cold_cache();

    assert_eq!(fx.vol.set_keep_offline("/big.bin", true).unwrap(), 2000);
}

#[tokio::test]
async fn a_marked_remote_view_is_downloaded_and_opens_without_the_remote() {
    let fx = Fx::new(PART, 1 << 20);
    let data = pattern(3000);
    let remote = fx
        .storage
        .put_part(data.len() as u64, std::io::Cursor::new(data.clone()))
        .await
        .unwrap();
    fx.vol
        .replace_readonly_remote_tree(
            "/Archive",
            &[],
            &[RemoteViewFile {
                path: "photo.jpg".into(),
                size: data.len() as u64,
                remote,
            }],
        )
        .unwrap();

    fx.vol.set_keep_offline("/Archive", true).unwrap();
    fx.vol.fetch_offline().await.unwrap();

    fx.storage.fail_always(Op::Get, Fault::Permanent);
    assert_eq!(
        read_all(&fx, "/Archive/photo.jpg", 3000).await.unwrap(),
        data
    );
}

#[tokio::test]
async fn a_file_saved_by_replacing_it_stays_marked() {
    let fx = Fx::new(PART, 1 << 20);
    uploaded(&fx, "/a.bin", &vec![1u8; 2000]).await;
    fx.vol.set_keep_offline("/a.bin", true).unwrap();

    uploaded(&fx, "/a.tmp", &vec![9u8; 2000]).await;
    fx.vol.rename("/a.tmp", "/a.bin", true).unwrap();

    assert_eq!(
        fx.vol.keep_offline_paths().unwrap(),
        vec!["/a.bin".to_string()]
    );
}

#[tokio::test]
async fn a_pass_over_a_complete_file_does_not_touch_its_cache_entry() {
    let retention = Duration::from_secs(3600);
    let mut cfg = config(PART, 1 << 20);
    cfg.cache_retention = Some(retention);
    let mut fx = Fx::with_config(cfg);
    uploaded(&fx, "/a.bin", &vec![1u8; 2000]).await;
    fx.reopen_with_cold_cache();
    fx.vol.set_keep_offline("/a.bin", true).unwrap();
    fx.vol.fetch_offline().await.unwrap();

    tokio::time::sleep(Duration::from_millis(20)).await;
    let after_download = now_ms();
    tokio::time::sleep(Duration::from_millis(20)).await;
    fx.vol.fetch_offline().await.unwrap();

    // last used before `after_download`, so it is old enough once unmarked
    fx.vol.set_keep_offline("/a.bin", false).unwrap();
    let expired = fx
        .vol
        .expire_read_cache_at(after_download + retention.as_millis() as i64)
        .unwrap();
    assert_eq!(expired, 2000);
}

#[tokio::test]
async fn a_file_that_failed_is_not_asked_for_again_on_the_next_pass() {
    let mut fx = Fx::new(PART, 1 << 20);
    uploaded(&fx, "/a.bin", &vec![1u8; 2000]).await;
    fx.reopen_with_cold_cache();
    fx.vol.set_keep_offline("/a.bin", true).unwrap();
    fx.storage.fail_always(Op::Get, Fault::Permanent);

    assert!(fx.vol.fetch_offline().await.is_err());
    let asked = fx.storage.calls(Op::Get);
    fx.vol.fetch_offline().await.unwrap();
    assert_eq!(fx.storage.calls(Op::Get), asked);

    // marking again asks at once
    fx.storage.clear_faults();
    fx.vol.set_keep_offline("/a.bin", true).unwrap();
    fx.vol.fetch_offline().await.unwrap();
    assert!(fx.storage.calls(Op::Get) > asked);
}

#[tokio::test]
async fn room_that_the_read_cache_can_give_up_is_not_reported_as_short() {
    let mut cfg = config(PART, 1 << 20);
    cfg.free_space = Some(FreeSpace::new(|| Some((1000, 1_000_000))));
    let mut fx = Fx::with_config(cfg);
    uploaded(&fx, "/other.bin", &vec![2u8; 2000]).await;
    uploaded(&fx, "/big.bin", &vec![3u8; 3000]).await;
    fx.reopen_with_cold_cache();
    read_all(&fx, "/other.bin", 2000).await.unwrap();

    assert_eq!(fx.vol.set_keep_offline("/big.bin", true).unwrap(), 0);
}

/// A disk with a 1% reserve (10_000 bytes) whose free space the test sets; roomy at first.
fn disk_with_reserve() -> (Arc<AtomicU64>, VolumeConfig) {
    let free = Arc::new(AtomicU64::new(500_000));
    let seen = free.clone();
    let mut cfg = config(PART, 1 << 20);
    cfg.disk_free_reserve_percent = 1;
    cfg.free_space = Some(FreeSpace::new(move || {
        Some((seen.load(Ordering::Relaxed), 1_000_000))
    }));
    (free, cfg)
}

#[tokio::test]
async fn a_marked_file_with_no_disk_room_is_not_downloaded_again_on_the_next_pass() {
    let (free, cfg) = disk_with_reserve();
    let mut fx = Fx::with_config(cfg);
    uploaded(&fx, "/big.bin", &vec![3u8; 3000]).await;
    fx.reopen_with_cold_cache();
    fx.vol.set_keep_offline("/big.bin", true).unwrap();
    free.store(1000, Ordering::Relaxed); // the disk fills up: below the reserve

    assert!(fx.vol.fetch_offline().await.is_err());
    let asked = fx.storage.calls(Op::Get);
    fx.vol.fetch_offline().await.unwrap();
    assert_eq!(fx.storage.calls(Op::Get), asked);
}

#[tokio::test]
async fn a_marked_remote_view_with_no_disk_room_is_not_downloaded_again_on_the_next_pass() {
    let (free, cfg) = disk_with_reserve();
    let fx = Fx::with_config(cfg);
    let data = pattern(3000);
    let remote = fx
        .storage
        .put_part(data.len() as u64, std::io::Cursor::new(data.clone()))
        .await
        .unwrap();
    fx.vol
        .replace_readonly_remote_tree(
            "/Archive",
            &[],
            &[RemoteViewFile {
                path: "photo.jpg".into(),
                size: data.len() as u64,
                remote,
            }],
        )
        .unwrap();
    fx.vol.set_keep_offline("/Archive", true).unwrap();
    free.store(1000, Ordering::Relaxed); // the disk fills up: below the reserve

    assert!(fx.vol.fetch_offline().await.is_err());
    let asked = fx.storage.calls(Op::Get);
    fx.vol.fetch_offline().await.unwrap();
    assert_eq!(fx.storage.calls(Op::Get), asked);
}

#[tokio::test]
async fn a_full_disk_holds_back_every_marked_file_without_downloading() {
    let (free, cfg) = disk_with_reserve();
    let mut fx = Fx::with_config(cfg);
    uploaded(&fx, "/a.bin", &vec![1u8; 3000]).await;
    uploaded(&fx, "/b.bin", &vec![2u8; 3000]).await;
    fx.reopen_with_cold_cache();
    fx.vol.set_keep_offline("/a.bin", true).unwrap();
    fx.vol.set_keep_offline("/b.bin", true).unwrap();
    free.store(1000, Ordering::Relaxed); // the disk fills up: below the reserve

    let asked = fx.storage.calls(Op::Get);
    assert!(fx.vol.fetch_offline().await.is_err());
    assert_eq!(fx.storage.calls(Op::Get), asked);

    // the wait is for the whole queue, not for the file that hit the limit
    free.store(500_000, Ordering::Relaxed);
    fx.vol.fetch_offline().await.unwrap();
    assert_eq!(fx.storage.calls(Op::Get), asked);

    // marking again asks at once, and both files arrive
    fx.vol.set_keep_offline("/a.bin", true).unwrap();
    fx.vol.fetch_offline().await.unwrap();
    assert_eq!(fx.vol.stats().unwrap().cache.clean_bytes, 6000);
}

/// Records what was asked of the platform; the files stay plain.
#[derive(Debug, Default)]
struct Compression(
    std::sync::Mutex<Vec<bool>>,
    std::sync::Mutex<Vec<std::thread::ThreadId>>,
);

impl telefs_core::cache::SparseFiles for Compression {
    fn mark_sparse(&self, _f: &std::fs::File) -> std::io::Result<()> {
        Ok(())
    }
    fn punch_hole(&self, _f: &std::fs::File, _off: u64, _len: u64) -> std::io::Result<bool> {
        Ok(false)
    }
    fn allocated_size(&self, _f: &std::fs::File) -> std::io::Result<Option<u64>> {
        Ok(None)
    }
    fn set_compressed(&self, _f: &std::fs::File, on: bool) -> std::io::Result<()> {
        self.0.lock().unwrap().push(on);
        self.1.lock().unwrap().push(std::thread::current().id());
        Ok(())
    }
}

#[tokio::test]
async fn compression_touches_only_marked_files_and_follows_the_switch() {
    let asked = Arc::new(Compression::default());
    let mut cfg = config(PART, 1 << 20);
    cfg.sparse = Some(asked.clone());
    let mut fx = Fx::with_config(cfg);
    let data = vec![5u8; 2048];
    uploaded(&fx, "/pinned.bin", &data).await;
    uploaded(&fx, "/other.bin", &data).await;
    fx.reopen_with_cold_cache();
    let taken = || std::mem::take(&mut *asked.0.lock().unwrap());
    fx.vol.set_keep_offline("/pinned.bin", true).unwrap();

    // off by default
    assert!(!fx.vol.compress_offline().unwrap());
    fx.vol.fetch_offline().await.unwrap();
    read_all(&fx, "/other.bin", 2048).await.unwrap();
    assert_eq!(taken(), Vec::<bool>::new());

    // on: the copy already here, at once; and the choice survives a restart
    fx.vol.set_compress_offline(true).unwrap();
    assert_eq!(taken(), vec![true]);
    fx.reopen();
    assert!(fx.vol.compress_offline().unwrap());

    // a copy downloaded later is compressed too
    fx.vol.set_keep_offline("/other.bin", true).unwrap();
    fx.vol.fetch_offline().await.unwrap();
    assert_eq!(taken(), vec![true, true]);

    // off midway: plain again, and every copy still opens without the remote
    fx.vol.set_compress_offline(false).unwrap();
    assert_eq!(taken(), vec![false, false]);
    fx.storage.fail_always(Op::Get, Fault::Permanent);
    assert_eq!(read_all(&fx, "/pinned.bin", 2048).await.unwrap(), data);
    assert_eq!(read_all(&fx, "/other.bin", 2048).await.unwrap(), data);
}

#[tokio::test]
async fn a_downloaded_copy_is_compressed_off_the_async_thread() {
    let asked = Arc::new(Compression::default());
    let mut cfg = config(PART, 1 << 20);
    cfg.sparse = Some(asked.clone());
    let mut fx = Fx::with_config(cfg);
    uploaded(&fx, "/a.bin", &vec![5u8; 2048]).await;
    fx.reopen_with_cold_cache();
    fx.vol.set_compress_offline(true).unwrap();
    fx.vol.set_keep_offline("/a.bin", true).unwrap();
    fx.vol.fetch_offline().await.unwrap();

    // this runtime has a single thread: compressing on it would stall every other task
    let threads = asked.1.lock().unwrap().clone();
    assert_eq!(threads.len(), 1);
    assert_ne!(threads[0], std::thread::current().id());
}
