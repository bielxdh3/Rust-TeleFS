use super::*;
use crate::catalog::{Catalog, ROOT_ID};
use crate::error::ErrorKind;

struct Fx {
    _dir: tempfile::TempDir,
    db: Db,
    cat: Catalog,
    cache: Cache,
}

fn fx(limit: u64) -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("c.db")).unwrap();
    let cache = Cache::open(db.clone(), dir.path().join("cache"), limit).unwrap();
    Fx {
        cat: Catalog::new(db.clone()),
        db,
        cache,
        _dir: dir,
    }
}

impl Fx {
    fn node(&self, name: &str) -> u64 {
        self.cat.create(ROOT_ID, name).unwrap().id
    }
    fn dirty(&self, node: u64, len: usize) {
        self.cache.make_dirty(node, 0, 0).unwrap();
        self.cache.write_dirty(node, 0, &vec![7u8; len]).unwrap();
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
    f.cache.make_dirty(n, 0, 0).unwrap();
    f.cache.write_dirty(n, 10, b"abc").unwrap();
    assert_eq!(
        f.cache.read(n, 0, 16).unwrap().unwrap(),
        b"\0\0\0\0\0\0\0\0\0\0abc\0\0\0"
    );
    assert_eq!(f.cache.entry(n).unwrap().unwrap().bytes, 13);
    f.cache.write_dirty(n, 11, b"XY").unwrap();
    assert_eq!(f.cache.read(n, 10, 3).unwrap().unwrap(), b"aXY");
}

#[test]
fn set_len_grows_and_shrinks_accounting() {
    let f = fx(1000);
    let n = f.node("a");
    f.dirty(n, 100);
    f.cache.set_len_dirty(n, 400).unwrap();
    assert_eq!(f.cache.stats().unwrap().dirty_bytes, 400);
    f.cache.set_len_dirty(n, 10).unwrap();
    assert_eq!(f.cache.stats().unwrap().dirty_bytes, 10);
    assert_eq!(f.cache.read(n, 0, 20).unwrap().unwrap()[10..], [0u8; 10]);
}

#[test]
fn dirty_data_over_the_limit_is_no_space_and_leaves_data_intact() {
    let f = fx(1000);
    let (a, b) = (f.node("a"), f.node("b"));
    f.dirty(a, 600);
    f.cache.make_dirty(b, 0, 0).unwrap();
    let e = f.cache.write_dirty(b, 0, &[0u8; 600]).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NoSpace);
    assert_eq!(f.cache.read(a, 0, 600).unwrap().unwrap(), vec![7u8; 600]);
    assert_eq!(f.cache.stats().unwrap().used, 600);
    f.cache.write_dirty(b, 0, &[0u8; 400]).unwrap();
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
    f.cache.make_dirty(d, 0, 0).unwrap();
    assert_eq!(
        f.cache.write_dirty(d, 0, &[0u8; 300]).unwrap_err().kind(),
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
fn make_dirty_converts_clean_entry_and_forgets_part_map() {
    let f = fx(1000);
    let a = f.node("a");
    assert!(f.clean(a, 0, 100));
    f.cache.make_dirty(a, 1, 100).unwrap();
    let e = f.cache.entry(a).unwrap().unwrap();
    assert!((e.dirty, e.bytes, e.version) == (true, 100, 1));
    assert!(!f.cache.has_block(a, 1, 0).unwrap());
    assert_eq!(f.cache.read(a, 0, 100).unwrap().unwrap(), vec![1u8; 100]);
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
    f.db.tx(|c| Cache::mark_clean_tx(c, a, 3, 100, [0, 50]))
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
        cache.make_dirty(n, 0, 0).unwrap();
        cache.write_dirty(n, 0, b"persist me").unwrap();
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
fn convert_to_dirty_refuses_incomplete_or_evicted_entries() {
    let f = fx(1000);
    let a = f.node("a");
    // evicted between the completeness check and the conversion: must not invent zeros
    assert!(!f.cache.convert_to_dirty(a, 1, 300, 3).unwrap());
    assert!(f.cache.entry(a).unwrap().is_none());
    // partially cached
    assert!(f.clean(a, 0, 100) && f.clean(a, 1, 100));
    assert!(!f.cache.convert_to_dirty(a, 1, 300, 3).unwrap());
    assert!(!f.cache.entry(a).unwrap().unwrap().dirty);
    // complete: converted, bytes kept
    assert!(f.clean(a, 2, 100));
    assert!(f.cache.convert_to_dirty(a, 1, 300, 3).unwrap());
    assert_eq!(f.cache.read(a, 0, 300).unwrap().unwrap(), vec![1u8; 300]);
    assert!(f.cache.entry(a).unwrap().unwrap().dirty);
    // nothing published: a fresh empty entry is fine
    let b = f.node("b");
    assert!(f.cache.convert_to_dirty(b, 0, 0, 0).unwrap());
    assert!(f.cache.entry(b).unwrap().unwrap().dirty);
}

#[test]
fn reusing_a_clean_file_in_place_is_a_durable_commit_but_a_fresh_file_is_not() {
    let f = fx(1000);
    let (a, b) = (f.node("a"), f.node("b"));
    assert!(f.clean(a, 0, 100) && f.clean(b, 0, 100));
    let commits = f.db.durable_commits();
    assert!(f.cache.convert_to_dirty(a, 1, 100, 1).unwrap());
    f.cache.make_dirty(b, 1, 100).unwrap();
    assert_eq!(
        f.db.durable_commits(),
        commits + 2,
        "both keep the clean bytes and are about to overwrite them"
    );
    assert!(f.cache.entry(a).unwrap().unwrap().unsynced);
    assert!(f.cache.convert_to_dirty(f.node("c"), 0, 0, 0).unwrap());
    f.cache.make_dirty(f.node("d"), 0, 0).unwrap();
    assert!(
        !f.cache.convert_to_dirty(f.node("e"), 1, 100, 1).unwrap(),
        "nothing cached"
    );
    assert_eq!(
        f.db.durable_commits(),
        commits + 2,
        "fresh files need no flush"
    );
}

fn break_file(f: &Fx, node: u64) {
    let p = f._dir.path().join("cache").join(format!("{node:016x}.dat"));
    let _ = std::fs::remove_file(&p);
    std::fs::create_dir(&p).unwrap(); // any write to it now fails
}

#[test]
fn a_failed_growth_write_does_not_inflate_the_accounting() {
    let f = fx(1000);
    let a = f.node("a");
    f.dirty(a, 100);
    break_file(&f, a);
    assert!(f.cache.write_dirty(a, 100, &[1u8; 400]).is_err());
    assert_eq!(f.cache.entry(a).unwrap().unwrap().bytes, 100);
    assert!(f.cache.set_len_dirty(a, 900).is_err());
    assert_eq!(f.cache.stats().unwrap().used, 100);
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
    let e = f.cache.write_dirty(a, 10, &[1u8; 5]).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Integrity);
    assert!(!p.exists(), "no sparse replacement was created");
    assert_eq!(
        f.cache.set_len_dirty(a, 50).unwrap_err().kind(),
        ErrorKind::Integrity
    );
    assert!(!p.exists());
    // discarding everything is explicit and fine
    f.cache.set_len_dirty(a, 0).unwrap();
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
    f.db.tx(|c| Cache::mark_clean_tx(c, a, 1, 10, [0])).unwrap();
    assert!(
        !f.cache.entry(a).unwrap().unwrap().unsynced,
        "a published entry is clean and synced"
    );
}
