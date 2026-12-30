//! Two PCs that change the same things before seeing each other end up with the same drive
//! (docs/rust/SYNC.md).

mod common;

use common::*;
use std::collections::BTreeMap;
use telefs_core::volume::{Applied, SyncChange, SyncContent, SyncRecord, Volume};

const PART: u64 = 1024;
const NAMES: [&str; 2] = ["A", "B"];

struct Pcs {
    a: Fx,
    _dir: tempfile::TempDir,
    b: Vol,
    /// The channel: record `i` is message `i + 1`.
    log: Vec<(usize, SyncRecord)>,
    read: [usize; 2],
}

impl Pcs {
    fn new() -> Self {
        let a = Fx::new(PART, 1 << 20);
        let dir = tempfile::tempdir().unwrap();
        let b = Volume::open(&dir.path().join("vol"), a.storage.clone(), a.cfg.clone()).unwrap();
        Self {
            a,
            _dir: dir,
            b,
            log: Vec::new(),
            read: [0, 0],
        }
    }

    fn vol(&self, pc: usize) -> &Vol {
        if pc == 0 { &self.a.vol } else { &self.b }
    }

    async fn publish(&mut self, pc: usize) {
        self.vol(pc).run_uploads(2).await.unwrap();
        for _ in 0..10 {
            let pending = self.vol(pc).sync_pending().unwrap();
            if pending.is_empty() {
                return;
            }
            for record in pending {
                let revision = self.log.len() as i64 + 1;
                self.vol(pc).sync_sent(&record, revision).unwrap();
                self.log.push((pc, record));
            }
        }
        panic!("PC {pc} never runs out of things to publish");
    }

    fn receive(&mut self, pc: usize) {
        for i in self.read[pc]..self.log.len() {
            let (from, record) = &self.log[i];
            if *from != pc {
                self.vol(pc)
                    .sync_merge(record, i as i64 + 1, NAMES[*from], NAMES[pc])
                    .unwrap();
            }
        }
        self.read[pc] = self.log.len();
    }

    /// Both publish before either reads, then keep going until neither has anything to say.
    async fn settle(&mut self) {
        for _ in 0..5 {
            let before = self.log.len();
            for pc in 0..2 {
                self.publish(pc).await;
            }
            for pc in 0..2 {
                self.receive(pc);
            }
            if self.log.len() == before && self.read == [before, before] {
                return;
            }
        }
        panic!("the two PCs keep answering each other: {:?}", self.log);
    }

    /// The drive as both PCs see it: path -> contents (`None` for a folder).
    async fn agreed_tree(&self) -> BTreeMap<String, Option<String>> {
        let a = tree(&self.a.vol).await;
        assert_eq!(
            a,
            tree(&self.b).await,
            "the PCs disagree; log: {:#?}",
            self.log
        );
        a
    }
}

async fn tree(vol: &Vol) -> BTreeMap<String, Option<String>> {
    let mut out = BTreeMap::new();
    let mut folders = vec![String::new()];
    while let Some(folder) = folders.pop() {
        let at = if folder.is_empty() { "/" } else { &folder };
        for node in vol.list(at).unwrap() {
            let path = format!("{folder}/{}", node.name);
            if vol.list(&path).is_ok() {
                folders.push(path.clone());
                out.insert(path, None);
            } else {
                let h = vol.open_file(&path).unwrap();
                let data = vol.read(h, 0, node.size as usize).await.unwrap();
                vol.close(h).unwrap();
                out.insert(path, Some(String::from_utf8(data).unwrap()));
            }
        }
    }
    out
}

async fn write(vol: &Vol, path: &str, data: &str) {
    let h = match vol.open_file(path) {
        Ok(h) => h,
        Err(_) => vol.create(path).unwrap(),
    };
    vol.truncate(h, 0).await.unwrap();
    vol.write(h, 0, data.as_bytes()).await.unwrap();
    vol.close(h).unwrap();
}

fn files(list: &[(&str, &str)]) -> BTreeMap<String, Option<String>> {
    list.iter()
        .map(|(path, data)| ((*path).into(), Some((*data).into())))
        .collect()
}

/// Both PCs start with `/f.txt`.
async fn shared() -> Pcs {
    let mut pcs = Pcs::new();
    write(&pcs.a.vol, "/f.txt", "shared").await;
    pcs.settle().await;
    pcs
}

#[tokio::test]
async fn two_edits_keep_both_and_the_earlier_one_keeps_the_name() {
    let mut pcs = shared().await;
    write(&pcs.a.vol, "/f.txt", "from a").await;
    write(&pcs.b, "/f.txt", "from b").await;
    pcs.settle().await;
    assert_eq!(
        pcs.agreed_tree().await,
        files(&[("/f.txt", "from a"), ("/f (conflict from B).txt", "from b")])
    );
}

#[tokio::test]
async fn a_pc_that_edited_twice_before_reading_gets_one_conflict_copy() {
    let mut pcs = shared().await;
    write(&pcs.a.vol, "/f.txt", "from a").await;
    pcs.publish(0).await;
    write(&pcs.b, "/f.txt", "b one").await;
    pcs.publish(1).await;
    write(&pcs.a.vol, "/f.txt", "a again").await;
    pcs.publish(0).await;
    write(&pcs.b, "/f.txt", "b two").await;
    pcs.settle().await;
    assert_eq!(
        pcs.agreed_tree().await,
        files(&[("/f.txt", "a again"), ("/f (conflict from B).txt", "b two")])
    );
}

#[tokio::test]
async fn two_new_items_with_one_name_keep_both() {
    let mut pcs = Pcs::new();
    write(&pcs.a.vol, "/n.txt", "from a").await;
    write(&pcs.b, "/n.txt", "from b").await;
    pcs.a.vol.mkdir("/d").unwrap();
    pcs.b.mkdir("/d").unwrap();
    write(&pcs.b, "/d/inside", "x").await;
    pcs.settle().await;
    let mut expected = files(&[
        ("/n.txt", "from a"),
        ("/n (conflict from B).txt", "from b"),
        ("/d (conflict from B)/inside", "x"),
    ]);
    expected.insert("/d".into(), None);
    expected.insert("/d (conflict from B)".into(), None);
    assert_eq!(pcs.agreed_tree().await, expected);
}

#[tokio::test]
async fn an_edit_survives_a_delete_in_either_order() {
    for editor in [0, 1] {
        let mut pcs = shared().await;
        write(pcs.vol(editor), "/f.txt", "edited").await;
        pcs.vol(1 - editor).delete("/f.txt").unwrap();
        pcs.settle().await;
        assert_eq!(
            pcs.agreed_tree().await,
            files(&[("/f.txt", "edited")]),
            "PC {editor} edited"
        );
    }
}

#[tokio::test]
async fn the_earlier_of_two_moves_stays_and_a_move_merges_with_an_edit() {
    let mut pcs = shared().await;
    pcs.a.vol.rename("/f.txt", "/a.txt", false).unwrap();
    pcs.b.rename("/f.txt", "/b.txt", false).unwrap();
    pcs.settle().await;
    assert_eq!(pcs.agreed_tree().await, files(&[("/a.txt", "shared")]));

    for mover in [0, 1] {
        let mut pcs = shared().await;
        pcs.vol(mover)
            .rename("/f.txt", "/moved.txt", false)
            .unwrap();
        write(pcs.vol(1 - mover), "/f.txt", "edited").await;
        pcs.settle().await;
        assert_eq!(
            pcs.agreed_tree().await,
            files(&[("/moved.txt", "edited")]),
            "PC {mover} moved"
        );
    }
}

#[tokio::test]
async fn an_unpublished_local_file_steps_aside_and_is_published_after() {
    let mut pcs = shared().await;
    write(&pcs.a.vol, "/f.txt", "from a").await;
    pcs.publish(0).await;
    // B has not uploaded or published when A's record arrives
    write(&pcs.b, "/f.txt", "b, local only").await;
    pcs.receive(1);
    pcs.settle().await;
    assert_eq!(
        pcs.agreed_tree().await,
        files(&[
            ("/f.txt", "from a"),
            ("/f (conflict from B).txt", "b, local only")
        ])
    );
}

#[tokio::test]
async fn a_folder_that_got_a_new_file_survives_its_delete() {
    for adder in [0, 1] {
        let mut pcs = Pcs::new();
        pcs.a.vol.mkdir("/d").unwrap();
        pcs.settle().await;
        write(pcs.vol(adder), "/d/new", "kept").await;
        pcs.vol(1 - adder).delete("/d").unwrap();
        pcs.settle().await;
        let mut expected = files(&[("/d/new", "kept")]);
        expected.insert("/d".into(), None);
        assert_eq!(pcs.agreed_tree().await, expected, "PC {adder} added");
    }
}

#[tokio::test]
async fn conflict_copy_trims_a_truncated_extension_before_validating() {
    let mut pcs = Pcs::new();
    let name = format!("f.x{}y", " ".repeat(240));
    let path = format!("/{name}");
    write(&pcs.a.vol, &path, "from a").await;
    write(&pcs.b, &path, "from b").await;

    pcs.settle().await;

    let expected = BTreeMap::from([
        (path, Some("from a".to_owned())),
        (
            "/f (conflict from B).x".to_owned(),
            Some("from b".to_owned()),
        ),
    ]);
    assert_eq!(pcs.agreed_tree().await, expected);
}

#[tokio::test]
async fn a_moved_file_survives_a_delete_in_either_order() {
    for mover in [0, 1] {
        let mut pcs = shared().await;
        pcs.vol(mover)
            .rename("/f.txt", "/moved.txt", false)
            .unwrap();
        pcs.vol(1 - mover).delete("/f.txt").unwrap();
        pcs.settle().await;
        assert_eq!(
            pcs.agreed_tree().await,
            files(&[("/moved.txt", "shared")]),
            "PC {mover} moved"
        );
    }

    let mut pcs = shared().await;
    pcs.a.vol.delete("/f.txt").unwrap();
    assert_eq!(pcs.a.vol.purge_tombstones().unwrap(), 1);
    pcs.b.rename("/f.txt", "/moved.txt", false).unwrap();
    pcs.publish(1).await;
    pcs.a.reopen_with_cold_cache();
    pcs.receive(0);

    let h = pcs.a.vol.open_file("/moved.txt").unwrap();
    assert_eq!(pcs.a.vol.read(h, 0, 6).await.unwrap(), b"shared");
}

#[tokio::test]
async fn a_move_of_a_deleted_file_without_parts_is_consumed_before_later_records() {
    let mut pcs = shared().await;
    pcs.a.vol.delete("/f.txt").unwrap();
    assert_eq!(pcs.a.vol.purge_tombstones().unwrap(), 1);
    let db = rusqlite::Connection::open(pcs.a.root().join("catalog.db")).unwrap();
    db.execute(
        "DELETE FROM parts WHERE node = (SELECT id FROM nodes WHERE name = 'f.txt' AND deleted = 1)",
        [],
    )
    .unwrap();

    pcs.b.rename("/f.txt", "/moved.txt", false).unwrap();
    pcs.publish(1).await;
    write(&pcs.b, "/later.txt", "later").await;
    pcs.publish(1).await;
    pcs.receive(0);

    assert_eq!(pcs.a.vol.sync_position().unwrap(), pcs.log.len() as i64);
    assert!(pcs.a.vol.stat("/f.txt").is_err());
    assert!(pcs.a.vol.stat("/moved.txt").is_err());
    let h = pcs.a.vol.open_file("/later.txt").unwrap();
    assert_eq!(pcs.a.vol.read(h, 0, 5).await.unwrap(), b"later");
}

#[tokio::test]
async fn an_edit_with_incomplete_parts_is_consumed_without_losing_the_file() {
    let pcs = shared().await;
    let (_, mut edit) = pcs.log[0].clone();
    edit.base = 1;
    let SyncChange::Put { content, .. } = &mut edit.change else {
        panic!("the initial file record is a Put");
    };
    *content = Some(SyncContent {
        version: 2,
        size: 6,
        parts: Vec::new(),
    });

    let invalid_revision = pcs.b.sync_position().unwrap() + 1;
    assert_eq!(
        pcs.b.sync_apply(&edit, invalid_revision).unwrap(),
        Applied::Done
    );
    assert_eq!(pcs.b.sync_position().unwrap(), invalid_revision);

    let parent = match &pcs.log[0].1.change {
        SyncChange::Put { parent, .. } => parent.clone(),
        _ => panic!("the initial file record is a Put"),
    };
    let later = SyncRecord {
        uid: "unrelated-record".into(),
        base: 0,
        change: SyncChange::Put {
            parent,
            name: "later.txt".into(),
            dir: false,
            mtime_ms: 0,
            ctime_ms: 0,
            readonly: false,
            content: Some(SyncContent {
                version: 1,
                size: 0,
                parts: Vec::new(),
            }),
        },
    };
    assert_eq!(
        pcs.b.sync_apply(&later, invalid_revision + 1).unwrap(),
        Applied::Done
    );
    let h = pcs.b.open_file("/f.txt").unwrap();
    assert_eq!(pcs.b.read(h, 0, 6).await.unwrap(), b"shared");
    assert!(pcs.b.stat("/later.txt").is_ok());
}

#[tokio::test]
async fn a_conflict_copy_of_a_near_limit_unicode_name_stays_openable() {
    let mut pcs = Pcs::new();
    let name = format!("{}.txt", "😀".repeat(125));
    assert_eq!(name.encode_utf16().count(), 254);
    let path = format!("/{name}");
    write(&pcs.a.vol, &path, "shared").await;
    pcs.settle().await;

    write(&pcs.a.vol, &path, "from A").await;
    pcs.publish(0).await;
    write(&pcs.b, &path, "from B").await;
    pcs.receive(1);

    let conflict = pcs
        .b
        .list("/")
        .unwrap()
        .into_iter()
        .find(|node| node.name.contains("(conflict from B)"))
        .expect("the local edit is kept as a conflict copy");
    assert!(conflict.name.encode_utf16().count() <= 255);
    let h = pcs.b.open_file(&format!("/{}", conflict.name)).unwrap();
    assert_eq!(pcs.b.read(h, 0, 6).await.unwrap(), b"from B");
}

/// B renamed the folder both PCs made before it read A's: that is a change on top of the shared
/// folder, not a second place to choose between.
#[tokio::test]
async fn a_shared_folder_renamed_before_it_was_published_keeps_the_new_name() {
    let mut pcs = Pcs::new();
    let uid = "0123456789abcdef0123456789abcdef";
    pcs.a.vol.mkdir_with_uid("/Trip", uid).unwrap();
    pcs.b.mkdir_with_uid("/Trip", uid).unwrap();
    pcs.b.rename("/Trip", "/Holidays", false).unwrap();
    pcs.publish(0).await;
    pcs.receive(1);
    assert!(pcs.b.stat("/Holidays").is_ok());
    pcs.settle().await;
    assert_eq!(
        pcs.agreed_tree().await,
        BTreeMap::from([("/Holidays".to_owned(), None)])
    );
}

#[tokio::test]
async fn a_stale_new_folder_does_not_bring_back_its_deleted_parent() {
    let mut pcs = Pcs::new();
    pcs.a.vol.mkdir("/P").unwrap();
    pcs.a
        .vol
        .mkdir_with_uid("/P/F", "0123456789abcdef0123456789abcdef")
        .unwrap();
    pcs.publish(0).await;
    let (_, stale) = pcs.log[1].clone();
    pcs.a.vol.rename("/P/F", "/F", false).unwrap();
    pcs.a.vol.delete("/P").unwrap();
    pcs.publish(0).await;

    pcs.a.vol.sync_merge(&stale, 20, "B", "A").unwrap();

    assert!(pcs.a.vol.stat("/P").is_err());
    assert!(pcs.a.vol.stat("/F").is_ok());
}

/// B deleted the folder both PCs made before it was ever published: the other PC's record must not
/// make it again there, and the deletion goes out to the PC that still has it.
#[tokio::test]
async fn a_shared_folder_deleted_before_it_was_published_stays_deleted() {
    let mut pcs = Pcs::new();
    let uid = "0123456789abcdef0123456789abcdef";
    pcs.a.vol.mkdir_with_uid("/Trip", uid).unwrap();
    pcs.b.mkdir_with_uid("/Trip", uid).unwrap();
    pcs.b.delete("/Trip").unwrap();
    pcs.publish(0).await;
    pcs.receive(1);
    assert!(pcs.b.stat("/Trip").is_err());
    pcs.settle().await;
    assert_eq!(pcs.agreed_tree().await, BTreeMap::new());
}

/// The deletion does not win over what the other PC put inside the folder.
#[tokio::test]
async fn a_shared_folder_deleted_before_it_was_published_keeps_the_other_pcs_files() {
    let mut pcs = Pcs::new();
    let uid = "0123456789abcdef0123456789abcdef";
    pcs.a.vol.mkdir_with_uid("/Trip", uid).unwrap();
    write(&pcs.a.vol, "/Trip/photo", "kept").await;
    pcs.b.mkdir_with_uid("/Trip", uid).unwrap();
    pcs.b.delete("/Trip").unwrap();
    pcs.settle().await;
    let mut expected = files(&[("/Trip/photo", "kept")]);
    expected.insert("/Trip".into(), None);
    assert_eq!(pcs.agreed_tree().await, expected);
}

/// `/f.txt` on both PCs, each with the recycle bin on: deleting it there is a move.
async fn shared_with_trash() -> Pcs {
    let pcs = shared().await;
    pcs.a.vol.set_trash_days(30).unwrap();
    pcs.b.set_trash_days(30).unwrap();
    pcs
}

/// The files both PCs see, folders left out.
async fn agreed_files(pcs: &Pcs) -> BTreeMap<String, Option<String>> {
    let mut tree = pcs.agreed_tree().await;
    tree.retain(|_, data| data.is_some());
    tree
}

#[tokio::test]
async fn an_edit_is_not_left_in_the_other_pcs_recycle_bin() {
    for editor in [0, 1] {
        let mut pcs = shared_with_trash().await;
        write(pcs.vol(editor), "/f.txt", "edited").await;
        pcs.vol(1 - editor).delete("/f.txt").unwrap();
        pcs.settle().await;
        assert_eq!(
            agreed_files(&pcs).await,
            files(&[("/f.txt", "edited")]),
            "PC {editor} edited"
        );
    }
}

#[tokio::test]
async fn an_edit_published_after_reading_the_delete_is_not_left_in_the_recycle_bin() {
    let mut pcs = shared_with_trash().await;
    write(&pcs.b, "/f.txt", "edited").await;
    pcs.a.vol.delete("/f.txt").unwrap();
    pcs.publish(0).await;
    pcs.receive(1);
    pcs.settle().await;
    assert_eq!(agreed_files(&pcs).await, files(&[("/f.txt", "edited")]));
}

#[tokio::test]
async fn an_edit_survives_the_other_pc_emptying_its_recycle_bin() {
    let mut pcs = shared_with_trash().await;
    write(&pcs.b, "/f.txt", "edited").await;
    pcs.a.vol.delete("/f.txt").unwrap();
    pcs.publish(0).await;
    pcs.a.vol.empty_trash().unwrap();
    pcs.publish(1).await;
    pcs.receive(0);
    pcs.settle().await;
    assert_eq!(agreed_files(&pcs).await, files(&[("/f.txt", "edited")]));
}

/// Emptying the bin, like restoring from it, drops the bin folders left empty; the next delete
/// makes them again.
#[tokio::test]
async fn an_edit_is_not_left_in_a_recycle_bin_folder_made_again() {
    for editor in [0, 1] {
        let mut pcs = shared_with_trash().await;
        pcs.a.vol.mkdir("/Photos").unwrap();
        write(&pcs.a.vol, "/Photos/a.jpg", "a").await;
        write(&pcs.a.vol, "/Photos/b.jpg", "b").await;
        pcs.settle().await;
        pcs.a.vol.delete("/Photos/b.jpg").unwrap();
        pcs.settle().await;
        pcs.a.vol.empty_trash().unwrap();
        pcs.settle().await;

        write(pcs.vol(editor), "/Photos/a.jpg", "edited").await;
        pcs.vol(1 - editor).delete("/Photos/a.jpg").unwrap();
        pcs.settle().await;
        assert_eq!(
            agreed_files(&pcs).await,
            files(&[("/Photos/a.jpg", "edited"), ("/f.txt", "shared")]),
            "PC {editor} edited"
        );
    }
}
