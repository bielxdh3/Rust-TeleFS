//! A second PC starts from the first one's catalog snapshot (docs/rust/SYNC.md).

mod common;

use common::*;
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
