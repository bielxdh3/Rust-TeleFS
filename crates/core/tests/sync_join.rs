//! A second PC starts from the first one's catalog snapshot (docs/rust/SYNC.md).

mod common;

use common::*;
use telefs_core::storage::Op;
use telefs_core::volume::{SyncRecord, Volume};

const PART: u64 = 1024;

async fn write(vol: &Vol, path: &str, data: &[u8]) {
    let h = vol.create(path).unwrap();
    vol.write(h, 0, data).await.unwrap();
    vol.close(h).unwrap();
}

fn publish(vol: &Vol, log: &mut Vec<(i64, SyncRecord)>) {
    loop {
        let pending = vol.sync_pending().unwrap();
        if pending.is_empty() {
            return;
        }
        for record in pending {
            let revision = log.len() as i64 + 1;
            vol.sync_sent(&record, revision).unwrap();
            log.push((revision, record));
        }
    }
}

fn names(vol: &Vol) -> Vec<String> {
    let mut all: Vec<String> = vol.list("/").unwrap().into_iter().map(|n| n.name).collect();
    all.extend(
        vol.list("/d")
            .unwrap()
            .into_iter()
            .map(|n| format!("d/{}", n.name)),
    );
    all.sort();
    all
}

fn joining(a: &Fx) -> (tempfile::TempDir, Vol) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vol");
    std::fs::create_dir_all(&root).unwrap();
    a.vol.export_catalog(&root.join("catalog.db")).unwrap();
    let b = Volume::open(&root, a.storage.clone(), a.cfg.clone()).unwrap();
    (dir, b)
}

fn local_counts(root: &std::path::Path, name: &str) -> (i64, i64) {
    let db = rusqlite::Connection::open(root.join("catalog.db")).unwrap();
    let node: i64 = db
        .query_row(
            "SELECT id FROM nodes WHERE parent = 1 AND name = ?1",
            [name],
            |r| r.get(0),
        )
        .unwrap();
    let jobs = db
        .query_row(
            "SELECT COUNT(*) FROM upload_jobs WHERE node = ?1",
            [node],
            |r| r.get(0),
        )
        .unwrap();
    let cache = db
        .query_row(
            "SELECT COUNT(*) FROM cache_entries WHERE node = ?1",
            [node],
            |r| r.get(0),
        )
        .unwrap();
    (jobs, cache)
}

async fn contents(vol: &Vol, path: &str, len: usize) -> Vec<u8> {
    let h = vol.open_file(path).unwrap();
    let data = vol.read(h, 0, len).await.unwrap();
    vol.close(h).unwrap();
    data
}

#[tokio::test]
async fn enrolling_keeps_a_completed_direct_import_without_a_job_or_cache_entry() {
    let a = Fx::new(PART, 1 << 20);
    a.vol.sync_enroll("A").unwrap();
    let (dir, b) = joining(&a);
    let source = dir.path().join("source.bin");
    let data = pattern(1_500);
    std::fs::write(&source, &data).unwrap();
    let empty_source = dir.path().join("empty-source.bin");
    std::fs::write(&empty_source, []).unwrap();

    b.import_file(&source, "/imported.bin", &Default::default())
        .await
        .unwrap();
    b.import_file(&empty_source, "/imported-empty.bin", &Default::default())
        .await
        .unwrap();
    assert_eq!(
        local_counts(&dir.path().join("vol"), "imported.bin"),
        (0, 0)
    );
    assert_eq!(
        local_counts(&dir.path().join("vol"), "imported-empty.bin"),
        (0, 0)
    );

    b.sync_enroll("B").unwrap();

    assert_eq!(contents(&b, "/imported.bin", data.len()).await, data);
    assert_eq!(b.stat("/imported-empty.bin").unwrap().size, 0);
}

#[tokio::test]
async fn failed_enrollment_owner_write_rolls_back_join_for_safe_retry() {
    let a = Fx::new(PART, 1 << 20);
    a.vol.sync_enroll("A").unwrap();
    let (dir, b) = joining(&a);
    let source = dir.path().join("local.bin");
    let data = pattern(1_500);
    std::fs::write(&source, &data).unwrap();
    b.import_file(&source, "/local.bin", &Default::default())
        .await
        .unwrap();
    assert_eq!(local_counts(&dir.path().join("vol"), "local.bin"), (0, 0));

    let db = rusqlite::Connection::open(dir.path().join("vol/catalog.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER stop_enrollment BEFORE INSERT ON meta_text
         WHEN NEW.key = 'sync_device'
         BEGIN SELECT RAISE(ABORT, 'simulated stop during enrollment'); END;",
    )
    .unwrap();
    assert!(b.sync_enroll("B").is_err());
    let has_floor: bool = db
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM meta WHERE key = 'sync_join_node_floor')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        has_floor,
        "failed enrollment must retain its snapshot boundary"
    );
    let joined_devices: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM sync_devices WHERE device = 'A'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        joined_devices, 0,
        "join writes must roll back with enrollment"
    );

    db.execute_batch("DROP TRIGGER stop_enrollment").unwrap();
    b.sync_enroll("B").unwrap();

    assert_eq!(contents(&b, "/local.bin", data.len()).await, data);
}

#[tokio::test]
async fn enrolling_keeps_an_empty_file_without_a_job_or_cache_entry() {
    let a = Fx::new(PART, 1 << 20);
    a.vol.sync_enroll("A").unwrap();
    let (dir, b) = joining(&a);
    let h = b.create("/empty.txt").unwrap();
    b.close(h).unwrap();
    assert_eq!(local_counts(&dir.path().join("vol"), "empty.txt"), (0, 0));

    b.sync_enroll("B").unwrap();

    assert_eq!(b.stat("/empty.txt").unwrap().size, 0);
}

#[tokio::test]
async fn enrolling_keeps_a_copy_that_reused_remote_parts() {
    let a = Fx::new(PART, 1 << 20);
    let mut log = Vec::new();
    a.vol.sync_enroll("A").unwrap();
    let data = pattern(1_500);
    write(&a.vol, "/source.bin", &data).await;
    a.upload_all().await;
    publish(&a.vol, &mut log);
    let (dir, b) = joining(&a);
    let sent = a.storage.calls(Op::Put);

    let h = b.open_file("/source.bin").unwrap();
    let copied = b.read(h, 0, data.len()).await.unwrap();
    b.close(h).unwrap();
    write(&b, "/copy.bin", &copied).await;
    b.run_uploads(2).await.unwrap();
    assert_eq!(a.storage.calls(Op::Put), sent, "copy reused remote parts");
    assert!(local_counts(&dir.path().join("vol"), "copy.bin").0 > 0);

    b.sync_enroll("B").unwrap();

    assert_eq!(contents(&b, "/copy.bin", data.len()).await, data);
}

#[tokio::test]
async fn enrolling_keeps_members_of_a_confirmed_bundle() {
    let a = Fx::new(PART, 1 << 20);
    a.vol.sync_enroll("A").unwrap();
    let (dir, b) = joining(&a);
    b.set_bundle_limit(512);
    write(&b, "/bundle-a.bin", &[1; 100]).await;
    write(&b, "/bundle-b.bin", &[2; 200]).await;
    let sent = a.storage.calls(Op::Put);

    b.run_uploads(2).await.unwrap();
    assert_eq!(a.storage.calls(Op::Put), sent + 1);
    assert!(local_counts(&dir.path().join("vol"), "bundle-a.bin").0 > 0);
    assert!(local_counts(&dir.path().join("vol"), "bundle-b.bin").0 > 0);

    b.sync_enroll("B").unwrap();

    assert_eq!(contents(&b, "/bundle-a.bin", 100).await, vec![1; 100]);
    assert_eq!(contents(&b, "/bundle-b.bin", 200).await, vec![2; 200]);
}

#[tokio::test]
async fn enrolling_keeps_a_local_file_truncated_to_zero() {
    let a = Fx::new(PART, 1 << 20);
    a.vol.sync_enroll("A").unwrap();
    let (dir, b) = joining(&a);
    write(&b, "/truncated.bin", &pattern(200)).await;
    b.run_uploads(2).await.unwrap();
    let h = b.open_file("/truncated.bin").unwrap();
    b.truncate(h, 0).await.unwrap();
    b.close(h).unwrap();
    b.run_uploads(2).await.unwrap();
    assert!(local_counts(&dir.path().join("vol"), "truncated.bin").0 > 0);

    b.sync_enroll("B").unwrap();

    assert_eq!(b.stat("/truncated.bin").unwrap().size, 0);
}

#[tokio::test]
async fn a_pc_that_joins_neither_repeats_nor_invents_what_the_first_one_did() {
    let a = Fx::new(PART, 1 << 20);
    let mut log = Vec::new();
    a.vol.mkdir("/d").unwrap();
    write(&a.vol, "/d/f", &pattern(100)).await;
    write(&a.vol, "/g", &pattern(200)).await;
    write(&a.vol, "/gone", &pattern(10)).await;
    a.upload_all().await;
    publish(&a.vol, &mut log);
    // what A has not published when the snapshot is taken
    a.vol.rename("/g", "/h", false).unwrap();
    a.vol.delete("/gone").unwrap();
    write(&a.vol, "/done", &pattern(30)).await;
    a.upload_all().await;
    write(&a.vol, "/uploading", &pattern(40)).await;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vol");
    std::fs::create_dir_all(&root).unwrap();
    a.vol.export_catalog(&root.join("catalog.db")).unwrap();
    let b = Volume::open(&root, a.storage.clone(), a.cfg.clone()).unwrap();
    b.sync_join("A").unwrap();

    assert!(
        b.sync_pending().unwrap().is_empty(),
        "B has said nothing yet"
    );
    assert!(b.stat("/uploading").is_err(), "A has not finished it");

    a.upload_all().await;
    publish(&a.vol, &mut log);
    for (revision, record) in &log {
        b.sync_merge(record, *revision, "A", "B").unwrap();
    }

    assert_eq!(names(&b), names(&a.vol));
    assert!(b.sync_pending().unwrap().is_empty(), "no conflict copies");
}

#[tokio::test]
async fn a_pc_that_joins_deletes_nothing_until_it_hears_from_the_first_one() {
    let a = Fx::new(PART, 1 << 20);
    let mut log = Vec::new();
    write(&a.vol, "/f", &pattern(100)).await;
    a.upload_all().await;
    publish(&a.vol, &mut log);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vol");
    std::fs::create_dir_all(&root).unwrap();
    a.vol.export_catalog(&root.join("catalog.db")).unwrap();
    let b = Volume::open(&root, a.storage.clone(), a.cfg.clone()).unwrap();
    b.sync_join("A").unwrap();

    b.delete("/f").unwrap();
    publish(&b, &mut log);
    b.purge_tombstones().unwrap();

    assert_eq!(b.process_deletions(100).await.unwrap(), 0, "A still has it");
}

#[tokio::test]
async fn enrolling_joins_once_and_keeps_what_this_pc_made_itself() {
    let a = Fx::new(PART, 1 << 20);
    let mut log = Vec::new();
    a.vol.sync_enroll("A").unwrap();
    write(&a.vol, "/f", &pattern(100)).await;
    a.upload_all().await;
    publish(&a.vol, &mut log);
    write(&a.vol, "/theirs-unfinished", &pattern(40)).await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vol");
    std::fs::create_dir_all(&root).unwrap();
    a.vol.export_catalog(&root.join("catalog.db")).unwrap();
    let b = Volume::open(&root, a.storage.clone(), a.cfg.clone()).unwrap();
    // B uses the drive for a while before sync is switched on there
    write(&b, "/mine-waiting", &pattern(20)).await;
    write(&b, "/mine-uploaded", &pattern(30)).await;
    b.run_uploads(2).await.unwrap();
    write(&b, "/mine-new", &pattern(5)).await;

    b.sync_enroll("B").unwrap();
    b.sync_enroll("B").unwrap();
    b.run_uploads(2).await.unwrap();

    let mut sent: Vec<_> = Vec::new();
    publish(&b, &mut sent);
    assert!(
        b.stat("/theirs-unfinished").is_err(),
        "A has not finished it"
    );
    assert_eq!(sent.len(), 3, "{sent:?}");
    for name in ["/f", "/mine-waiting", "/mine-uploaded", "/mine-new"] {
        assert!(b.stat(name).is_ok(), "{name}");
    }
}

#[tokio::test]
async fn a_file_trashed_on_another_pc_expires_here_too() {
    const DAY_MS: i64 = 24 * 3600 * 1000;
    let a = Fx::new(PART, 1 << 20);
    let mut log = Vec::new();
    a.vol.set_trash_days(30).unwrap();
    write(&a.vol, "/f", &pattern(100)).await;
    a.upload_all().await;
    publish(&a.vol, &mut log);
    let (_dir, b) = joining(&a);
    b.sync_join("A").unwrap();

    a.vol.delete("/f").unwrap();
    publish(&a.vol, &mut log);
    for (revision, record) in &log {
        b.sync_merge(record, *revision, "A", "B").unwrap();
    }
    assert_eq!(b.trash().unwrap().len(), 1);

    let seen = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    assert_eq!(b.expire_trash(seen).unwrap(), 0);
    assert_eq!(b.expire_trash(seen + 31 * DAY_MS).unwrap(), 1);
}
