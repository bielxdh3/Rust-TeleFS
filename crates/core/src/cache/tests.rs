use super::*;
use crate::catalog::{Catalog, ROOT_ID};
use crate::error::ErrorKind;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;

struct Fx {
    _dir: tempfile::TempDir,
    db: Db,
    cat: Catalog,
    cache: Cache,
    /// Logical length of each dirty file written through [`Fx::write`].
    sizes: std::cell::RefCell<std::collections::HashMap<u64, u64>>,
}

fn fx(limit: u64) -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("c.db")).unwrap();
    let cache = Cache::open(db.clone(), dir.path().join("cache"), limit).unwrap();
    Fx {
        cat: Catalog::new(db.clone()),
        db,
        cache,
        sizes: Default::default(),
        _dir: dir,
    }
}

fn lock_order_cache() -> (tempfile::TempDir, Arc<Cache>, u64, u64) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("c.db")).unwrap();
    let cat = Catalog::new(db.clone());
    let cache = Cache::open(db, dir.path().join("cache"), 64)
        .unwrap()
        .with_staging_limit(64)
        .with_memory_staging(Arc::new(Default::default()), None);
    let (a, b) = (
        cat.create(ROOT_ID, "a").unwrap().id,
        cat.create(ROOT_ID, "b").unwrap().id,
    );
    cache.begin_dirty(a, 0, 0, 1).unwrap();
    cache.begin_dirty(b, 0, 0, 1).unwrap();
    (dir, Arc::new(cache), a, b)
}

#[test]
fn memory_reclamation_uses_one_database_and_staging_lock_order() {
    for operation in ["sync.staging_locked", "punch.staging_locked"] {
        let (_dir, cache, a, b) = lock_order_cache();
        if operation == "punch.staging_locked" {
            cache.mark_resident(a, &[0], 1).unwrap();
            cache.write_bytes(a, 0, b"x").unwrap();
        }

        let (operation_tx, operation_rx) = mpsc::channel();
        let (operation_release_tx, operation_release_rx) = mpsc::channel();
        let (drop_tx, drop_rx) = mpsc::channel();
        let (drop_release_tx, drop_release_rx) = mpsc::channel();
        let operation_release_rx = Arc::new(Mutex::new(operation_release_rx));
        let drop_release_rx = Arc::new(Mutex::new(drop_release_rx));
        let operation_wait = operation_release_rx.clone();
        let drop_wait = drop_release_rx.clone();
        cache.set_test_hook(move |point| {
            if point == operation {
                operation_tx.send(()).unwrap();
                operation_wait
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .recv()
                    .unwrap();
            } else if point == "drop.database_locked" {
                drop_tx.send(()).unwrap();
                drop_wait
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .recv()
                    .unwrap();
            }
        });

        let (a_tx, a_rx) = mpsc::channel();
        let cache_a = cache.clone();
        let a_thread = std::thread::spawn(move || {
            let result = if operation == "sync.staging_locked" {
                cache_a
                    .mark_resident(a, &[0], 1)
                    .map_err(|error| error.kind())
            } else {
                cache_a.punch(a, 0, 1);
                Ok(())
            };
            let _ = a_tx.send(result);
        });

        operation_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("RAM operation should reach its staging lock");

        let (b_tx, b_rx) = mpsc::channel();
        let cache_b = cache.clone();
        let b_thread = std::thread::spawn(move || {
            let _ = b_tx.send(cache_b.remove(b).map_err(|error| error.kind()));
        });
        drop_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("entry removal should hold the database before staging");
        operation_release_tx.send(()).unwrap();
        drop_release_tx.send(()).unwrap();
        assert_eq!(
            a_rx.recv_timeout(std::time::Duration::from_secs(2))
                .expect("RAM work must not wait for the database while holding staging"),
            Ok(())
        );
        assert_eq!(
            b_rx.recv_timeout(std::time::Duration::from_secs(2))
                .expect("entry removal must finish after RAM work releases staging"),
            Ok(())
        );
        a_thread.join().unwrap();
        b_thread.join().unwrap();
    }
}

impl Fx {
    fn node(&self, name: &str) -> u64 {
        self.cat.create(ROOT_ID, name).unwrap().id
    }
    /// Write through the residency API with one-byte blocks, so accounting is byte exact.
    fn write(&self, node: u64, offset: u64, data: &[u8]) -> crate::error::Result<()> {
        if self.cache.entry(node)?.is_none_or(|e| !e.dirty) {
            self.cache.begin_dirty(node, 0, 0, 1)?;
        }
        let end = offset + data.len() as u64;
        let size = {
            let mut sizes = self.sizes.borrow_mut();
            let size = sizes.entry(node).or_default();
            *size = (*size).max(end);
            *size
        };
        let blocks: Vec<u64> = (offset..end).collect();
        self.cache.mark_resident(node, &blocks, size)?;
        self.cache.write_bytes(node, offset, data)
    }
    fn dirty(&self, node: u64, len: usize) {
        self.write(node, 0, &vec![7u8; len]).unwrap();
    }
    fn clean(&self, node: u64, idx: u32, len: usize) -> bool {
        self.cache
            .put_clean_block(node, 1, idx as u64 * len as u64, &vec![1u8; len])
            .unwrap()
    }
}

#[test]
fn sparse_writes_read_back_zero_filled() {
    let f = fx(1 << 20);
    let n = f.node("a");
    f.write(n, 10, b"abc").unwrap();
    assert_eq!(
        f.cache.read(n, 0, 16).unwrap().unwrap(),
        b"\0\0\0\0\0\0\0\0\0\0abc\0\0\0"
    );
    assert_eq!(
        f.cache.entry(n).unwrap().unwrap().bytes,
        3,
        "only the resident bytes count, not the hole before them"
    );
    f.write(n, 11, b"XY").unwrap();
    assert_eq!(f.cache.read(n, 10, 3).unwrap().unwrap(), b"aXY");
}

#[test]
fn growing_adds_no_resident_bytes_and_shrinking_gives_them_back() {
    let f = fx(1000);
    let n = f.node("a");
    f.dirty(n, 100);
    f.cache.recount(n, 400).unwrap();
    assert_eq!(
        f.cache.stats().unwrap().dirty_bytes,
        100,
        "extending is free: the new bytes are zeros nobody stores"
    );
    f.cache.truncate_resident(n, 10, 10).unwrap();
    f.cache.shrink_file(n, 10).unwrap();
    assert_eq!(f.cache.stats().unwrap().dirty_bytes, 10);
    assert_eq!(f.cache.read(n, 0, 20).unwrap().unwrap()[10..], [0u8; 10]);
}

#[test]
fn dirty_data_over_the_limit_is_no_space_and_leaves_data_intact() {
    let f = fx(1000);
    let (a, b) = (f.node("a"), f.node("b"));
    f.dirty(a, 600);
    let e = f.write(b, 0, &[0u8; 600]).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NoSpace);
    assert_eq!(f.cache.read(a, 0, 600).unwrap().unwrap(), vec![7u8; 600]);
    assert_eq!(f.cache.stats().unwrap().used, 600);
    f.write(b, 0, &[0u8; 400]).unwrap();
}

#[test]
fn clean_data_is_evicted_lru_to_make_room() {
    let f = fx(1000);
    let (a, b, c) = (f.node("a"), f.node("b"), f.node("c"));
    assert!(f.clean(a, 0, 400));
    assert!(f.clean(b, 0, 400));
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert!(f.cache.has_block(a, 1, 0).unwrap()); // touch a: b is now least recently used
    f.dirty(c, 500); // needs 300 freed: evicts b only
    assert!(f.cache.has_block(a, 1, 0).unwrap());
    assert!(!f.cache.has_block(b, 1, 0).unwrap());
    assert!(f.cache.read(b, 0, 1).unwrap().is_none());
}

#[test]
fn dirty_entries_are_never_evicted() {
    let f = fx(1000);
    let (a, b, c, d) = (f.node("a"), f.node("b"), f.node("c"), f.node("d"));
    f.dirty(a, 600);
    assert!(f.clean(b, 0, 300));
    f.dirty(c, 200); // evicts clean b
    assert!(!f.cache.has_block(b, 1, 0).unwrap());
    assert_eq!(
        f.write(d, 0, &[0u8; 300]).unwrap_err().kind(),
        ErrorKind::NoSpace
    );
    assert_eq!(f.cache.read(a, 0, 600).unwrap().unwrap(), vec![7u8; 600]);
    assert_eq!(f.cache.read(c, 0, 200).unwrap().unwrap(), vec![7u8; 200]);
    assert!(f.cache.entry(a).unwrap().unwrap().dirty);
}

#[test]
fn clean_part_that_does_not_fit_is_skipped_not_an_error() {
    let f = fx(1000);
    let (a, b) = (f.node("a"), f.node("b"));
    f.dirty(a, 900);
    assert!(!f.clean(b, 0, 200));
    assert!(!f.cache.has_block(b, 1, 0).unwrap());
}

#[test]
fn starting_a_dirty_entry_drops_the_clean_blocks_and_their_file() {
    let f = fx(1000);
    let a = f.node("a");
    assert!(f.clean(a, 0, 100));
    f.cache.begin_dirty(a, 1, 100, 16).unwrap();
    let e = f.cache.entry(a).unwrap().unwrap();
    assert!((e.dirty, e.bytes, e.version) == (true, 0, 1));
    assert!((e.base_len, e.res_block) == (100, 16));
    assert!(!f.cache.has_block(a, 1, 0).unwrap());
    assert_eq!(
        f.cache.read(a, 0, 100).unwrap().unwrap(),
        vec![0u8; 100],
        "the clean bytes are gone: a fresh sparse file"
    );
}

#[test]
fn new_version_resets_clean_entry() {
    let f = fx(1000);
    let a = f.node("a");
    assert!(f.clean(a, 0, 100));
    assert!(f.cache.put_clean_block(a, 2, 0, &[9u8; 50]).unwrap());
    assert!(!f.cache.has_block(a, 1, 0).unwrap());
    assert!(f.cache.has_block(a, 2, 0).unwrap());
    assert_eq!(f.cache.stats().unwrap().used, 50);
}

#[test]
fn mark_clean_tx_publishes_dirty_entry_as_clean_blocks() {
    let f = fx(1000);
    let a = f.node("a");
    f.dirty(a, 100);
    f.db.tx(|c| Cache::mark_clean_tx(c, a, 3, &[(0, 50), (50, 50)]))
        .unwrap();
    let e = f.cache.entry(a).unwrap().unwrap();
    assert!((e.dirty, e.version, e.bytes) == (false, 3, 100));
    assert!(f.cache.has_block(a, 3, 0).unwrap() && f.cache.has_block(a, 3, 50).unwrap());
    assert!(!f.cache.has_block(a, 3, 100).unwrap());
}

#[test]
fn state_survives_restart_and_orphan_files_are_removed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("c.db");
    let cache_dir = dir.path().join("cache");
    let n = {
        let db = Db::open(&path).unwrap();
        let cache = Cache::open(db.clone(), cache_dir.clone(), 1000).unwrap();
        let n = Catalog::new(db).create(ROOT_ID, "a").unwrap().id;
        cache.begin_dirty(n, 0, 0, 1).unwrap();
        cache
            .mark_resident(n, &(0..10).collect::<Vec<_>>(), 10)
            .unwrap();
        cache.write_bytes(n, 0, b"persist me").unwrap();
        cache.fsync(n).unwrap();
        n
    };
    std::fs::write(cache_dir.join("stray.dat"), b"junk").unwrap();
    let cache = Cache::open(Db::open(&path).unwrap(), cache_dir.clone(), 1000).unwrap();
    assert!(cache.entry(n).unwrap().unwrap().dirty);
    assert_eq!(cache.read(n, 0, 10).unwrap().unwrap(), b"persist me");
    assert!(!cache_dir.join("stray.dat").exists());
}

#[test]
fn remove_drops_file_entry_and_accounting() {
    let f = fx(1000);
    let a = f.node("a");
    f.dirty(a, 100);
    f.cache.remove(a).unwrap();
    assert!(f.cache.entry(a).unwrap().is_none());
    assert_eq!(f.cache.stats().unwrap().used, 0);
    assert!(f.cache.read(a, 0, 1).unwrap().is_none());
}

#[test]
fn missing_file_of_dirty_entry_is_an_integrity_error() {
    let f = fx(1000);
    let a = f.node("a");
    f.dirty(a, 10);
    for e in std::fs::read_dir(f._dir.path().join("cache")).unwrap() {
        std::fs::remove_file(e.unwrap().path()).unwrap();
    }
    assert_eq!(
        f.cache.read(a, 0, 10).unwrap_err().kind(),
        ErrorKind::Integrity
    );
}

#[test]
fn replacing_a_clean_entry_is_durable_but_a_new_dirty_entry_is_not() {
    let f = fx(1000);
    let a = f.node("a");
    assert!(f.clean(a, 0, 100));
    let commits = f.db.durable_commits();
    f.cache.begin_dirty(a, 1, 100, 16).unwrap();
    assert_eq!(
        f.db.durable_commits(),
        commits + 1,
        "after a power loss the old index must not describe the fresh file as clean"
    );
    assert!(f.cache.entry(a).unwrap().unwrap().unsynced);
    f.cache.begin_dirty(f.node("b"), 0, 0, 16).unwrap();
    assert_eq!(
        f.db.durable_commits(),
        commits + 1,
        "a fresh file needs no flush"
    );
}

#[test]
fn legacy_whole_file_entries_become_resident_blocks() {
    let f = fx(1000);
    let a = f.node("a");
    f.cat.set_size(a, 40).unwrap();
    f.cache.begin_dirty(a, 0, 0, 16).unwrap();
    f.db.with(|c| {
        c.execute(
            "UPDATE cache_entries SET res_block = 0 WHERE node = ?1",
            [a as i64],
        )?;
        Ok(())
    })
    .unwrap();
    f.cache.upgrade_legacy_dirty(16).unwrap();
    assert_eq!(f.cache.resident_all(a).unwrap(), vec![0, 1, 2]);
    assert_eq!(f.cache.entry(a).unwrap().unwrap().res_block, 16);
}

#[test]
fn failed_ram_recount_restores_database_accounting_before_punch() {
    let mut f = fx(64);
    f.cache = f
        .cache
        .with_staging_limit(4)
        .with_memory_staging(Arc::new(Default::default()), None);
    let (a, b) = (f.node("a"), f.node("b"));
    f.cache.begin_dirty(a, 0, 0, 4).unwrap();
    f.cache.begin_dirty(b, 0, 0, 4).unwrap();
    f.cache.mark_resident(a, &[0], 2).unwrap();
    f.cache.mark_resident(b, &[0], 2).unwrap();
    assert_eq!(f.cache.memory_staging_stats().0, 4);

    f.db.tx(|connection| f.cache.release_tx(connection, a, &[0], 2))
        .unwrap();

    assert_eq!(
        f.cache.recount(b, 4).unwrap_err().kind(),
        ErrorKind::NoSpace
    );
    assert_eq!(
        f.cache.entry(b).unwrap().unwrap().bytes,
        2,
        "a rejected RAM resize must restore the prior database accounting"
    );
    assert_eq!(f.cache.memory_staging_stats().0, 4);
    assert_eq!(f.cache.stats().unwrap().dirty_bytes, 2);
}

#[test]
fn failed_ram_residency_restores_database_accounting_before_punch() {
    let mut f = fx(64);
    f.cache = f
        .cache
        .with_staging_limit(4)
        .with_memory_staging(Arc::new(Default::default()), None);
    let (a, b) = (f.node("a"), f.node("b"));
    f.cache.begin_dirty(a, 0, 0, 4).unwrap();
    f.cache.begin_dirty(b, 0, 0, 4).unwrap();
    f.cache.mark_resident(a, &[0], 2).unwrap();
    f.cache.mark_resident(b, &[0], 2).unwrap();

    f.db.tx(|connection| f.cache.release_tx(connection, a, &[0], 2))
        .unwrap();

    assert_eq!(
        f.cache.mark_resident(b, &[0], 4).unwrap_err().kind(),
        ErrorKind::NoSpace
    );
    assert_eq!(
        f.cache.entry(b).unwrap().unwrap().bytes,
        2,
        "a rejected block resize must restore the prior database accounting"
    );
    assert_eq!(f.cache.memory_staging_stats().0, 4);
    assert_eq!(f.cache.stats().unwrap().dirty_bytes, 2);
}

fn break_file(f: &Fx, node: u64) {
    let p = f._dir.path().join("cache").join(format!("{node:016x}.dat"));
    let _ = std::fs::remove_file(&p);
    std::fs::create_dir(&p).unwrap(); // any write to it now fails
}

#[test]
fn a_failed_dirty_write_reports_the_error() {
    let f = fx(1000);
    let a = f.node("a");
    f.dirty(a, 100);
    break_file(&f, a);
    assert!(f.cache.write_bytes(a, 100, &[1u8; 400]).is_err());
    assert!(f.cache.shrink_file(a, 50).is_err());
}

#[test]
fn a_failed_clean_block_write_does_not_leave_phantom_bytes() {
    let f = fx(1000);
    let a = f.node("a");
    std::fs::create_dir(f._dir.path().join("cache").join(format!("{a:016x}.dat"))).unwrap();
    assert!(f.cache.put_clean_block(a, 1, 0, &[1u8; 300]).is_err());
    assert_eq!(f.cache.stats().unwrap().used, 0);
    assert!(!f.cache.has_block(a, 1, 0).unwrap());
}

#[test]
fn stray_files_are_quarantined_and_old_quarantine_is_purged() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("c.db");
    let cache_dir = dir.path().join("cache");
    let db = Db::open(&path).unwrap();
    drop(Cache::open(db.clone(), cache_dir.clone(), 1000).unwrap());
    std::fs::write(
        cache_dir.join("0000000000000099.dat"),
        b"maybe unsynced user data",
    )
    .unwrap();
    let quarantine = cache_dir.join("quarantine");
    std::fs::create_dir_all(&quarantine).unwrap();
    let old = quarantine.join("ancient.dat");
    std::fs::write(&old, b"x").unwrap();
    let eight_days = std::time::SystemTime::now() - std::time::Duration::from_secs(8 * 24 * 3600);
    std::fs::File::options()
        .write(true)
        .open(&old)
        .unwrap()
        .set_modified(eight_days)
        .unwrap();
    let fresh = quarantine.join("recent.dat");
    std::fs::write(&fresh, b"y").unwrap();

    drop(Cache::open(db, cache_dir.clone(), 1000).unwrap());
    assert!(!cache_dir.join("0000000000000099.dat").exists());
    let moved: Vec<_> = std::fs::read_dir(&quarantine)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(
        moved.iter().any(|n| n.starts_with("0000000000000099.dat")),
        "{moved:?}"
    );
    assert!(!old.exists(), "older than 7 days: purged");
    assert!(fresh.exists());
}

#[test]
fn a_missing_dirty_file_is_never_recreated_by_a_later_write() {
    let f = fx(1000);
    let a = f.node("a");
    f.dirty(a, 100);
    let p = f._dir.path().join("cache").join(format!("{a:016x}.dat"));
    std::fs::remove_file(&p).unwrap(); // lost file, entry still says dirty
    let e = f.cache.write_bytes(a, 10, &[1u8; 5]).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Integrity);
    assert!(!p.exists(), "no sparse replacement was created");
    assert_eq!(
        f.cache.shrink_file(a, 50).unwrap_err().kind(),
        ErrorKind::Integrity
    );
    assert!(!p.exists());
    // discarding everything is explicit and fine
    f.cache.shrink_file(a, 0).unwrap();
    assert!(p.exists());
}

#[test]
fn the_unsynced_flag_tracks_writes_since_the_last_fsync() {
    let f = fx(1000);
    let a = f.node("a");
    f.dirty(a, 10);
    assert!(
        f.cache.entry(a).unwrap().unwrap().unsynced,
        "new dirty data starts unsynced"
    );
    let commits = f.db.durable_commits();
    f.cache.mark_unsynced(a).unwrap();
    assert_eq!(
        f.db.durable_commits(),
        commits,
        "already flagged: no commit needed"
    );
    f.cache.fsync(a).unwrap();
    f.cache.mark_synced(a).unwrap();
    assert!(!f.cache.entry(a).unwrap().unwrap().unsynced);
    f.cache.mark_unsynced(a).unwrap();
    assert!(f.cache.entry(a).unwrap().unwrap().unsynced);
    assert_eq!(
        f.db.durable_commits(),
        commits + 2,
        "marking synced and unsynced again are durable"
    );
    f.db.tx(|c| Cache::mark_clean_tx(c, a, 1, &[(0, 10)]))
        .unwrap();
    assert!(
        !f.cache.entry(a).unwrap().unwrap().unsynced,
        "a published entry is clean and synced"
    );
}

#[test]
fn clear_clean_frees_only_clean_entries_and_keeps_dirty_data() {
    let f = fx(10_000);
    let (a, b, c) = (f.node("a"), f.node("b"), f.node("c"));
    assert!(f.clean(a, 0, 400));
    assert!(f.clean(a, 1, 400));
    assert!(f.clean(b, 0, 300));
    f.dirty(c, 500);
    let before = f.cache.stats().unwrap();
    assert_eq!((before.clean_bytes, before.dirty_bytes), (1100, 500));

    assert_eq!(f.cache.clear_clean().unwrap(), 1100);

    let after = f.cache.stats().unwrap();
    assert_eq!(
        (after.clean_bytes, after.dirty_bytes, after.used),
        (0, 500, 500)
    );
    assert!(!f.cache.has_block(a, 1, 0).unwrap());
    assert!(f.cache.read(b, 0, 1).unwrap().is_none());
    assert_eq!(f.cache.read(c, 0, 500).unwrap().unwrap(), vec![7u8; 500]);
    assert!(f.cache.entry(c).unwrap().unwrap().dirty);
    // nothing left to free
    assert_eq!(f.cache.clear_clean().unwrap(), 0);
}

/// A dirty entry kept in RAM only, as a volume with memory staging writes it.
fn ram_fx(limit: u64) -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("c.db")).unwrap();
    let cache = Cache::open(db.clone(), dir.path().join("cache"), limit)
        .unwrap()
        .with_staging_limit(limit)
        .with_memory_staging(Arc::new(Default::default()), None);
    Fx {
        cat: Catalog::new(db.clone()),
        db,
        cache,
        sizes: Default::default(),
        _dir: dir,
    }
}

/// F11: a RAM-only entry has no cache file, so a stretch that was never written must read as zeros
/// rather than fail to open that file.
#[test]
fn a_gap_in_a_ram_only_entry_reads_as_zeros() {
    let f = ram_fx(1 << 20);
    let n = f.node("a");
    f.write(n, 10, b"abc").unwrap();
    assert!(f.cache.entry(n).unwrap().unwrap().volatile);
    assert!(!f.cache.dir.join(f.cache.file_name(n)).exists());
    assert_eq!(
        f.cache.read(n, 0, 13).unwrap().unwrap(),
        b"\0\0\0\0\0\0\0\0\0\0abc"
    );
}

/// F11: a written block that is gone from RAM, with no cache file to hold it, is lost data.
/// Reading it must fail; it must not turn into zeros.
#[test]
fn a_written_block_missing_from_ram_fails_instead_of_reading_as_zeros() {
    let f = ram_fx(1 << 20);
    let n = f.node("a");
    f.write(n, 10, b"abc").unwrap();
    let staging = f.cache.memory_staging.clone().unwrap();
    staging.lock().unwrap().blocks.remove(&(n, 11));
    assert_eq!(
        f.cache.read(n, 10, 3).unwrap_err().kind(),
        ErrorKind::Integrity
    );
}

/// F29: a clean block the index names but the cache file no longer holds is forgotten when a read
/// finds it missing. The next fetch stores it again instead of reporting it as cached.
#[test]
fn a_clean_block_the_cache_file_lost_is_stored_again_when_fetched() {
    let f = fx(1000);
    let n = f.node("a");
    assert!(f.clean(n, 0, 100));
    std::fs::remove_file(f.cache.dir.join(f.cache.file_name(n))).unwrap();
    assert!(f.cache.open_clean_block(n, 1, 0, 100).unwrap().is_none());
    assert!(
        f.clean(n, 0, 100),
        "fetched again, the block is stored again"
    );
    assert!(
        f.cache.open_clean_block(n, 1, 0, 100).unwrap().is_some(),
        "and it reads from the cache file"
    );
    assert_eq!(
        f.cache.entry(n).unwrap().unwrap().bytes,
        100,
        "the block is accounted once"
    );
}

/// F29: the same for a cache file cut short below the block.
#[test]
fn a_clean_block_the_cache_file_no_longer_reaches_is_stored_again_when_fetched() {
    let f = fx(1000);
    let n = f.node("a");
    assert!(f.clean(n, 0, 100));
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(f.cache.dir.join(f.cache.file_name(n)))
        .unwrap();
    file.set_len(50).unwrap();
    drop(file);
    assert!(f.cache.open_clean_block(n, 1, 0, 100).unwrap().is_none());
    assert!(
        f.clean(n, 0, 100),
        "fetched again, the block is stored again"
    );
    assert!(
        f.cache.open_clean_block(n, 1, 0, 100).unwrap().is_some(),
        "and it reads from the cache file"
    );
    assert_eq!(
        f.cache.entry(n).unwrap().unwrap().bytes,
        100,
        "the block is accounted once"
    );
}

#[test]
fn staging_a_block_zero_fills_it_in_bulk_not_byte_by_byte() {
    use std::time::{Duration, Instant};
    // `Vec::resize` on bytes is one checked write per byte in a debug build: drive writes, which
    // stage one block per request, crawled. A bulk copy of the same size is the yardstick, timed
    // next to each block so that a loaded machine slows both.
    const LEN: usize = 1 << 20;
    const BLOCKS: u64 = 64;
    let zeros = vec![0u8; LEN];
    let mut staging = MemoryStaging::new(Arc::new(Default::default()), u64::MAX, None);
    let (mut bulk, mut staged) = (Duration::ZERO, Duration::ZERO);
    let mut copies = Vec::new();
    for block in 0..BLOCKS {
        let start = Instant::now();
        let mut copy = Vec::new();
        copy.try_reserve_exact(LEN).unwrap();
        copy.extend_from_slice(&zeros);
        copies.push(std::hint::black_box(copy));
        bulk += start.elapsed();

        // a fresh block, then growth of an existing one: the two ways a block gets zeros
        let start = Instant::now();
        staging.set_block((ROOT_ID, block), LEN / 2, None).unwrap();
        staging.set_block((ROOT_ID, block), LEN, None).unwrap();
        staged += start.elapsed();
    }
    assert!(staging.blocks.values().all(|b| b == &zeros));
    assert!(
        staged < bulk * 8 + Duration::from_millis(50),
        "staging {BLOCKS} blocks took {staged:?}; bulk copies of them took {bulk:?}"
    );
}

/// Clean blocks of `n`: two 100-byte blocks of ones.
fn two_clean_blocks(f: &Fx, n: u64) {
    assert!(f.clean(n, 0, 100) && f.clean(n, 1, 100));
}

/// A rolled back transaction brings the rows back but not the file it deleted. Caching a higher
/// block must not recreate that file around the old rows: they would read as zeros.
fn lower_blocks_are_not_read_as_zeros(f: &Fx, n: u64) {
    assert!(f.clean(n, 2, 100));
    for idx in 0..2 {
        assert!(
            f.cache
                .open_clean_block(n, 1, idx * 100, (idx + 1) * 100)
                .unwrap()
                .is_none(),
            "block {idx} must be fetched again"
        );
        assert!(!f.cache.has_block(n, 1, idx * 100).unwrap());
    }
    assert!(f.cache.open_clean_block(n, 1, 200, 300).unwrap().is_some());
    assert_eq!(f.cache.entry(n).unwrap().unwrap().bytes, 100);
}

/// A disk with 10% of 1000 bytes reserved; the returned cell is its free space.
fn with_reserve(mut f: Fx) -> (Fx, Arc<AtomicU64>) {
    let free = Arc::new(AtomicU64::new(1000));
    let seen = free.clone();
    f.cache = f.cache.with_disk_reserve(
        10,
        FreeSpace::new(move || Some((seen.load(Ordering::Relaxed), 1000))),
    );
    (f, free)
}

#[test]
fn a_dirty_start_refused_by_the_disk_reserve_never_leaves_zeros_to_read() {
    let (f, free) = with_reserve(fx(1 << 20));
    let n = f.node("a");
    two_clean_blocks(&f, n);
    free.store(0, Ordering::Relaxed);
    assert_eq!(
        f.cache.begin_dirty(n, 1, 300, 16).unwrap_err().kind(),
        ErrorKind::NoSpace
    );
    lower_blocks_are_not_read_as_zeros(&f, n);
}

#[test]
fn a_dirty_start_refused_by_a_lowered_ram_limit_never_leaves_zeros_to_read() {
    let f = ram_fx(1 << 20);
    let (n, other) = (f.node("a"), f.node("b"));
    f.dirty(other, 50);
    two_clean_blocks(&f, n);
    f.cache.set_staging_limit(10);
    assert_eq!(
        f.cache.begin_dirty(n, 1, 300, 16).unwrap_err().kind(),
        ErrorKind::NoSpace
    );
    lower_blocks_are_not_read_as_zeros(&f, n);
}

#[test]
fn a_rolled_back_eviction_never_leaves_zeros_to_read() {
    let f = fx(300);
    let (n, d) = (f.node("a"), f.node("d"));
    two_clean_blocks(&f, n);
    let refused: crate::error::Result<()> = f.db.tx(|c| {
        f.cache.account(c, d, 0, true, 200)?;
        Err(CoreError::NoSpace)
    });
    assert!(refused.is_err());
    assert!(!f.cache.dir.join(f.cache.file_name(n)).exists());
    lower_blocks_are_not_read_as_zeros(&f, n);
}

#[test]
fn a_rolled_back_eviction_found_by_a_read_forgets_the_whole_file() {
    let f = fx(1000);
    let n = f.node("a");
    two_clean_blocks(&f, n);
    std::fs::remove_file(f.cache.dir.join(f.cache.file_name(n))).unwrap();
    assert!(f.cache.open_clean_block(n, 1, 100, 200).unwrap().is_none());
    assert!(!f.cache.has_block(n, 1, 0).unwrap());
    assert_eq!(f.cache.stats().unwrap().used, 0);
}

/// The COMMIT that follows the recreation of a lost file fails: the old rows must already be gone,
/// or the empty file would stay next to them and they would read as zeros.
#[test]
fn a_failed_commit_after_recreating_a_lost_file_never_leaves_zeros_to_read() {
    let f = fx(1000);
    let n = f.node("a");
    two_clean_blocks(&f, n);
    std::fs::remove_file(f.cache.dir.join(f.cache.file_name(n))).unwrap();
    // a deferred foreign key is only checked by COMMIT, so the new entry fails exactly there
    let sql = |sql: &str| f.db.with(|c| Ok(c.execute_batch(sql)?)).unwrap();
    sql(
        "CREATE TABLE refused(node REFERENCES nodes(id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER refuse AFTER INSERT ON cache_entries
         BEGIN INSERT INTO refused VALUES (-1); END;",
    );
    assert!(f.cache.put_clean_block(n, 1, 200, &[1; 100]).is_err());
    assert!(f.cache.dir.join(f.cache.file_name(n)).exists());
    sql("DROP TRIGGER refuse");
    lower_blocks_are_not_read_as_zeros(&f, n);
}

/// An eviction by another node can delete the file while a block is about to be written.
#[test]
fn a_file_lost_while_a_block_is_written_is_not_recreated_around_old_rows() {
    let f = fx(1000);
    let n = f.node("a");
    two_clean_blocks(&f, n);
    let path = f.cache.dir.join(f.cache.file_name(n));
    f.cache.set_test_hook(move |point| {
        if point == "put.planned" {
            let _ = std::fs::remove_file(&path);
        }
    });
    f.clean(n, 2, 100);
    for idx in 0..2 {
        let block = f.cache.read(n, idx * 100, 100).unwrap();
        let listed = f.cache.has_block(n, 1, idx * 100).unwrap();
        let open = f
            .cache
            .open_clean_block(n, 1, idx * 100, (idx + 1) * 100)
            .unwrap();
        assert!(
            open.is_none(),
            "block {idx} listed={listed} reads {block:?}"
        );
    }
}

#[test]
fn shrinking_a_dirty_file_below_the_disk_reserve_needs_no_space() {
    let (f, free) = with_reserve(fx(1 << 20));
    let n = f.node("a");
    f.dirty(n, 100);
    free.store(0, Ordering::Relaxed);
    f.cache.truncate_resident(n, 60, 60).unwrap();
    assert_eq!(f.cache.entry(n).unwrap().unwrap().bytes, 60);
    f.db.tx(|c| f.cache.release_tx(c, n, &[0, 1], 60)).unwrap();
    assert_eq!(f.cache.entry(n).unwrap().unwrap().bytes, 58);
}

#[test]
fn shrinking_a_ram_file_above_a_lowered_limit_needs_no_space() {
    let f = ram_fx(1 << 20);
    let n = f.node("a");
    f.dirty(n, 100);
    f.cache.set_staging_limit(10);
    f.cache.truncate_resident(n, 60, 60).unwrap();
    assert_eq!(f.cache.entry(n).unwrap().unwrap().bytes, 60);
    f.db.tx(|c| f.cache.release_tx(c, n, &[0, 1], 60)).unwrap();
    assert_eq!(f.cache.entry(n).unwrap().unwrap().bytes, 58);
}

/// Regression: a failed residency query was taken for "nothing resident", and punching dropped
/// blocks whose only copy was in RAM.
#[test]
fn a_failed_residency_query_drops_no_ram_block() {
    let f = ram_fx(1 << 20);
    let n = f.node("a");
    f.write(n, 10, b"abc").unwrap();
    f.db.tx(|c| {
        c.execute("ALTER TABLE dirty_blocks RENAME TO away", [])?;
        Ok(())
    })
    .unwrap();

    f.cache.punch(n, 10, 3);

    let staging = f.cache.memory_staging.clone().unwrap();
    assert!(staging.lock().unwrap().blocks.contains_key(&(n, 11)));
}

/// Every write of every file asks how much the other entries hold: adding them up each time
/// made every new file slower than the one before.
#[test]
fn the_bytes_of_the_other_entries_are_not_added_up_on_every_write() {
    let f = fx(1 << 30);
    for query in [OTHERS_BYTES, OTHERS_DIRTY_BYTES, OTHERS_CLEAN_BYTES] {
        let plan: Vec<String> =
            f.db.with(|c| {
                let mut st = c.prepare(&format!("EXPLAIN QUERY PLAN {query}"))?;
                let rows = st.query_map([1], |r| r.get(3))?;
                Ok(rows.collect::<rusqlite::Result<_>>()?)
            })
            .unwrap();
        assert!(
            !plan.iter().any(|s| s.starts_with("SCAN cache_entries")),
            "{query}: {plan:?}"
        );
    }
}
