use super::*;
use crate::db::Db;
use rusqlite::Connection;

/// A volume as 1.0.1 leaves it: schema 16, the writer still open so the last rows are only in
/// the WAL, one dirty and one clean cache file.
fn old_volume(dir: &Path, cache: &Path) -> Connection {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::create_dir_all(cache).unwrap();
    let c = Connection::open(dir.join("catalog.db")).unwrap();
    c.pragma_update(None, "journal_mode", "WAL").unwrap();
    crate::db::apply_schema(&c, 16);
    c.execute_batch(
        "INSERT INTO nodes(id, parent, name, name_key, kind, size, mtime, ctime, deleted)
         VALUES (2, 1, 'dirty', 'DIRTY', 1, 5, 0, 0, 0), (3, 1, 'clean', 'CLEAN', 1, 5, 0, 0, 0);
         INSERT INTO cache_entries(node, version, bytes, dirty, last_access)
         VALUES (2, 0, 5, 1, 0), (3, 0, 5, 0, 0);",
    )
    .unwrap();
    std::fs::write(cache.join("0000000000000002.dat"), b"dirty").unwrap();
    std::fs::write(cache.join("0000000000000003.dat"), b"clean").unwrap();
    c
}

fn count(catalog: &Path, sql: &str) -> i64 {
    let c = Connection::open_with_flags(catalog, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY);
    c.unwrap().query_row(sql, [], |r| r.get(0)).unwrap()
}

fn volumes(drive: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(drive)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn the_old_catalog_stays_usable_by_the_old_release() {
    let drive = tempfile::tempdir().unwrap();
    let old = drive.path().join("vol");
    let _writer = old_volume(&old, &old.join("cache"));

    upgrade_volume(drive.path(), None, None).unwrap();
    let new = volume_dir(drive.path());
    drop(Db::open(&new.join("catalog.db")).unwrap());

    let version = "SELECT MAX(version) FROM schema_migrations";
    assert_eq!(count(&old.join("catalog.db"), version), 16);
    assert_eq!(
        count(&new.join("catalog.db"), version),
        i64::from(CURRENT_SCHEMA_VERSION)
    );
    assert_eq!(
        count(&new.join("catalog.db"), "SELECT COUNT(*) FROM nodes"),
        3
    );
    // the unconfirmed file is in both; the clean one is moved, so it takes no extra space
    for dir in [&old, &new] {
        let dirty = dir.join("cache").join("0000000000000002.dat");
        assert_eq!(std::fs::read(dirty).unwrap(), b"dirty");
    }
    assert!(!old.join("cache").join("0000000000000003.dat").exists());
    assert!(new.join("cache").join("0000000000000003.dat").exists());
}

#[test]
fn a_custom_cache_is_not_shared_with_the_old_release() {
    let drive = tempfile::tempdir().unwrap();
    let base = tempfile::tempdir().unwrap();
    let custom = base.path().join("d1");
    let _writer = old_volume(&drive.path().join("vol"), &custom);

    upgrade_volume(drive.path(), Some(&custom), None).unwrap();

    assert!(custom.join("0000000000000002.dat").exists());
    let own = custom_cache_dir(&custom);
    assert!(own.join("0000000000000002.dat").exists());
    assert!(own.join("0000000000000003.dat").exists());
}

#[test]
fn an_interrupted_upgrade_is_started_over() {
    let drive = tempfile::tempdir().unwrap();
    let _writer = old_volume(&drive.path().join("vol"), &drive.path().join("vol/cache"));
    let mut partial = volume_dir(drive.path()).into_os_string();
    partial.push(".tmp");
    std::fs::create_dir_all(&partial).unwrap();
    std::fs::write(Path::new(&partial).join("catalog.db"), b"half").unwrap();

    upgrade_volume(drive.path(), None, None).unwrap();

    let current = format!("vol-v{CURRENT_SCHEMA_VERSION}");
    assert_eq!(volumes(drive.path()), ["vol", current.as_str()]);
    let new = volume_dir(drive.path()).join("catalog.db");
    assert_eq!(count(&new, "SELECT COUNT(*) FROM nodes"), 3);
}

#[test]
fn a_full_disk_changes_nothing() {
    let drive = tempfile::tempdir().unwrap();
    let old = drive.path().join("vol");
    let _writer = old_volume(&old, &old.join("cache"));

    assert!(upgrade_volume(drive.path(), None, Some(1024)).is_err());

    assert_eq!(volumes(drive.path()), ["vol"]);
    assert!(old.join("cache").join("0000000000000003.dat").exists());
}

#[test]
fn only_one_previous_volume_is_ever_kept() {
    let drive = tempfile::tempdir().unwrap();
    let oldest = drive.path().join("vol");
    let previous = drive.path().join("vol-v20");
    drop(old_volume(&oldest, &oldest.join("cache")));
    // nothing unconfirmed in the oldest one
    Connection::open(oldest.join("catalog.db"))
        .unwrap()
        .execute_batch("DELETE FROM cache_entries")
        .unwrap();
    drop(old_volume(&previous, &previous.join("cache")));

    upgrade_volume(drive.path(), None, None).unwrap();
    upgrade_volume(drive.path(), None, None).unwrap();

    let current = format!("vol-v{CURRENT_SCHEMA_VERSION}");
    assert_eq!(volumes(drive.path()), ["vol-v20", current.as_str()]);
}

#[test]
fn a_new_drive_gets_no_copy() {
    let drive = tempfile::tempdir().unwrap();
    upgrade_volume(drive.path(), None, None).unwrap();
    assert!(volumes(drive.path()).is_empty());
}

#[test]
fn files_added_by_the_old_release_are_reported() {
    let drive = tempfile::tempdir().unwrap();
    let old = drive.path().join("vol");
    let writer = old_volume(&old, &old.join("cache"));
    upgrade_volume(drive.path(), None, None).unwrap();
    // only opening it again is not a change
    assert_eq!(changed_by_older_release(drive.path()), None);

    writer
        .execute_batch(
            "INSERT INTO nodes(parent, name, name_key, kind, size, mtime, ctime, deleted)
             VALUES (1, 'later', 'LATER', 1, 0, 0, 0, 0)",
        )
        .unwrap();

    assert_eq!(changed_by_older_release(drive.path()), Some(old));
}

fn bytes_under(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|item| {
            let path = item.unwrap().path();
            if path.is_dir() {
                bytes_under(&path)
            } else {
                std::fs::metadata(path).unwrap().len()
            }
        })
        .sum()
}

/// What stays for the older release is its catalog and the unconfirmed files, not its cache.
#[test]
fn the_kept_volume_takes_only_the_catalog_and_pending_files() {
    let drive = tempfile::tempdir().unwrap();
    let old = drive.path().join("vol");
    let _writer = old_volume(&old, &old.join("cache"));
    std::fs::write(
        old.join("cache").join("0000000000000003.dat"),
        vec![0; 8 << 20],
    )
    .unwrap();
    let catalog: u64 = ["catalog.db", "catalog.db-wal", "catalog.db-shm"]
        .iter()
        .map(|name| std::fs::metadata(old.join(name)).map_or(0, |m| m.len()))
        .sum();

    upgrade_volume(drive.path(), None, None).unwrap();

    assert!(bytes_under(&old) <= catalog + "dirty".len() as u64);
}

/// The older release keeps its own note of the head it saw, so a newer head stops its backups.
#[test]
fn backup_state_is_not_shared_with_the_old_release() {
    let drive = tempfile::tempdir().unwrap();
    let old = drive.path().join("vol");
    let _writer = old_volume(&old, &old.join("cache"));
    let legacy = |name: &str| drive.path().join(name);
    std::fs::write(legacy("snapshot-state.json"), b"cursor").unwrap();
    std::fs::write(legacy("snapshot-publish.pending.json"), b"pending").unwrap();
    std::fs::write(legacy("snapshots.json"), b"ledger").unwrap();

    upgrade_volume(drive.path(), None, None).unwrap();

    let read = |name: &str| std::fs::read(legacy(name)).ok();
    assert_eq!(read(BACKUP_CURSOR), Some(b"cursor".to_vec()));
    assert_eq!(read(BACKUP_PENDING), Some(b"pending".to_vec()));
    assert_eq!(read(BACKUP_LEDGER), Some(b"ledger".to_vec()));
    // the old release still knows the head it saw; without a ledger it deletes no remote part
    assert_eq!(read("snapshot-state.json"), Some(b"cursor".to_vec()));
    assert_eq!(read("snapshots.json"), None);

    // what this release saved since is not replaced by what the old one writes later
    std::fs::write(legacy("snapshot-state.json"), b"older release").unwrap();
    upgrade_volume(drive.path(), None, None).unwrap();
    assert_eq!(read(BACKUP_CURSOR), Some(b"cursor".to_vec()));
}

/// 1.2 keeps its state under unnumbered names, newer than what 1.0.x left.
#[test]
fn backup_state_is_taken_from_1_2_and_left_usable_by_it() {
    let drive = tempfile::tempdir().unwrap();
    let old = drive.path().join("vol-v28");
    let _writer = old_volume(&old, &old.join("cache"));
    let file = |name: &str| drive.path().join(name);
    std::fs::write(file("backup-cursor.json"), b"cursor").unwrap();
    std::fs::write(file("backup-ledger.json"), b"ledger").unwrap();
    std::fs::write(file("snapshot-state.json"), b"stale").unwrap();
    std::fs::write(file("snapshot-publish.pending.json"), b"stale").unwrap();

    upgrade_volume(drive.path(), None, None).unwrap();

    let read = |name: &str| std::fs::read(file(name)).ok();
    assert!(BACKUP_CURSOR.ends_with(&format!("-v{CURRENT_SCHEMA_VERSION}.json")));
    assert!(BACKUP_PENDING.ends_with(&format!("-v{CURRENT_SCHEMA_VERSION}.json")));
    assert!(BACKUP_LEDGER.ends_with(&format!("-v{CURRENT_SCHEMA_VERSION}.json")));
    assert_eq!(read(BACKUP_CURSOR), Some(b"cursor".to_vec()));
    assert_eq!(read(BACKUP_LEDGER), Some(b"ledger".to_vec()));
    assert_eq!(read(BACKUP_PENDING), None);
    assert_eq!(read("backup-cursor.json"), Some(b"cursor".to_vec()));
    assert_eq!(read("backup-ledger.json"), None);

    // an interrupted publish of 1.2 after a downgrade is not this release's to finish
    std::fs::write(file("backup-pending.json"), b"older release").unwrap();
    upgrade_volume(drive.path(), None, None).unwrap();
    assert_eq!(read(BACKUP_PENDING), None);
}

/// [`old_volume`] with node 2 still in the upload queue, then upgraded.
fn upgraded_with_a_pending_upload(drive: &Path) -> Connection {
    let old = drive.join("vol");
    let writer = old_volume(&old, &old.join("cache"));
    writer
        .execute_batch(
            "INSERT INTO upload_jobs(node, state, updated_at, upload_id)
             VALUES (2, 'queued', 0, zeroblob(16))",
        )
        .unwrap();
    upgrade_volume(drive, None, None).unwrap();
    writer
}

/// The old folder keeps saying "pending" forever; this release has its own copy to upload.
#[test]
fn what_was_pending_when_copied_does_not_keep_the_old_folder() {
    let drive = tempfile::tempdir().unwrap();
    let _writer = upgraded_with_a_pending_upload(drive.path());

    assert_eq!(only_copy_elsewhere(drive.path()).unwrap(), None);
}

#[test]
fn what_the_old_release_changes_after_the_copy_keeps_its_folder() {
    for change in [
        // the pending file written again: same node and version, new upload id
        "UPDATE upload_jobs SET upload_id = randomblob(16) WHERE node = 2",
        "UPDATE cache_entries SET dirty = 1 WHERE node = 3;
         INSERT INTO upload_jobs(node, state, updated_at, upload_id)
         VALUES (3, 'queued', 0, randomblob(16))",
        "INSERT INTO nodes(parent, name, name_key, kind, size, mtime, ctime, deleted)
         VALUES (1, 'later', 'LATER', 1, 0, 0, 0, 0)",
    ] {
        let drive = tempfile::tempdir().unwrap();
        let writer = upgraded_with_a_pending_upload(drive.path());

        writer.execute_batch(change).unwrap();

        let kept = only_copy_elsewhere(drive.path()).unwrap();
        assert_eq!(kept, Some(drive.path().join("vol")), "{change}");
    }
}

/// What the older release's own upload of the pending file leaves in its catalog.
const PENDING_SENT: &str =
    "INSERT INTO parts(node, version, idx, offset, len, hash, remote_ref, state)
    VALUES (2, 0, 0, 0, 5, x'00', 'r1', 'live');
    UPDATE upload_jobs SET state = 'remote_confirmed' WHERE node = 2;
    UPDATE cache_entries SET dirty = 0 WHERE node = 2";

#[test]
fn the_old_release_finishing_a_pending_upload_adds_nothing() {
    let drive = tempfile::tempdir().unwrap();
    let writer = upgraded_with_a_pending_upload(drive.path());

    writer.execute_batch(PENDING_SENT).unwrap();

    assert_eq!(changed_by_older_release(drive.path()), None);
    assert_eq!(only_copy_elsewhere(drive.path()).unwrap(), None);
}

/// Written again and sent by the older release: this release has only the earlier content.
#[test]
fn a_pending_file_the_old_release_rewrote_and_sent_is_reported() {
    let drive = tempfile::tempdir().unwrap();
    let writer = upgraded_with_a_pending_upload(drive.path());

    writer
        .execute_batch("UPDATE upload_jobs SET upload_id = randomblob(16) WHERE node = 2")
        .unwrap();
    writer.execute_batch(PENDING_SENT).unwrap();

    let old = Some(drive.path().join("vol"));
    assert_eq!(changed_by_older_release(drive.path()), old);
    assert_eq!(only_copy_elsewhere(drive.path()).unwrap(), old);
}
