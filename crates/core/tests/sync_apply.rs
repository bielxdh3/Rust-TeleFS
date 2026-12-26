//! One PC applying what another published (docs/rust/SYNC.md).

mod common;

use common::*;
use telefs_core::catalog::RemoteViewFile;
use telefs_core::crypto::{KdfParams, MemoryKeyStore, create_key};
use telefs_core::storage::{RemoteRef, RemoteStorage};
use telefs_core::volume::{Applied, SyncRecord, Volume};

const PART: u64 = 1024;

/// Two PCs on one drive: `a` and a second volume over the same remote storage.
struct Pair {
    a: Fx,
    _dir: tempfile::TempDir,
    b: Vol,
    log: Vec<(i64, SyncRecord)>,
}

impl Pair {
    fn new(a: Fx) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vol");
        let b = match &a.key {
            Some(key) => Volume::open_encrypted(&path, a.storage.clone(), a.cfg.clone(), key),
            None => Volume::open(&path, a.storage.clone(), a.cfg.clone()),
        }
        .unwrap();
        Self {
            a,
            _dir: dir,
            b,
            log: Vec::new(),
        }
    }

    /// Upload on `a`, publish all it has, and let `b` apply it.
    async fn a_to_b(&mut self) {
        self.a.upload_all().await;
        loop {
            let pending = self.a.vol.sync_pending().unwrap();
            if pending.is_empty() {
                return;
            }
            for record in pending {
                let revision = self.log.len() as i64 + 1;
                self.a.vol.sync_sent(&record, revision).unwrap();
                assert_eq!(
                    self.b.sync_apply(&record, revision).unwrap(),
                    Applied::Done,
                    "{record:?}"
                );
                self.log.push((revision, record));
            }
        }
    }
}

async fn write(vol: &Vol, path: &str, data: &[u8]) {
    let h = match vol.open_file(path) {
        Ok(h) => h,
        Err(_) => vol.create(path).unwrap(),
    };
    vol.truncate(h, 0).await.unwrap();
    vol.write(h, 0, data).await.unwrap();
    vol.close(h).unwrap();
}

async fn read(vol: &Vol, path: &str) -> Vec<u8> {
    let h = vol.open_file(path).unwrap();
    let size = vol.fstat(h).unwrap().size as usize;
    let data = vol.read(h, 0, size).await.unwrap();
    vol.close(h).unwrap();
    data
}

async fn changes_reach_the_other_pc(a: Fx) {
    let mut pcs = Pair::new(a);
    let data = pattern(2 * PART as usize + 7);
    pcs.a.vol.mkdir("/d").unwrap();
    write(&pcs.a.vol, "/d/f.bin", &data).await;
    pcs.a_to_b().await;
    assert_eq!(read(&pcs.b, "/d/f.bin").await, data);
    assert!(
        pcs.b.sync_pending().unwrap().is_empty(),
        "nothing to echo back"
    );

    write(&pcs.a.vol, "/d/f.bin", b"second").await;
    pcs.a_to_b().await;
    assert_eq!(read(&pcs.b, "/d/f.bin").await, b"second");

    pcs.a.vol.rename("/d/f.bin", "/g.bin", false).unwrap();
    pcs.a.vol.delete("/d").unwrap();
    pcs.a_to_b().await;
    assert_eq!(read(&pcs.b, "/g.bin").await, b"second");
    assert!(pcs.b.stat("/d").is_err());

    pcs.a.vol.delete("/g.bin").unwrap();
    pcs.a_to_b().await;
    assert!(pcs.b.list("/").unwrap().is_empty());

    // the channel may hand a record over twice
    for (revision, record) in pcs.log.clone() {
        assert_eq!(pcs.b.sync_apply(&record, revision).unwrap(), Applied::Done);
    }
    assert!(
        pcs.b.list("/").unwrap().is_empty(),
        "a replay brings nothing back"
    );
    assert!(pcs.b.sync_pending().unwrap().is_empty());
}

#[tokio::test]
async fn changes_reach_the_other_pc_plain() {
    changes_reach_the_other_pc(Fx::new(PART, 1 << 20)).await;
}

#[tokio::test]
async fn changes_reach_the_other_pc_encrypted() {
    let cheap = KdfParams {
        memory_kib: 8,
        iterations: 1,
        parallelism: 1,
    };
    let key = create_key(&MemoryKeyStore::new(), "password1", cheap).unwrap();
    changes_reach_the_other_pc(Fx::encrypted(PART, 1 << 20, key)).await;
}

#[tokio::test]
async fn a_record_that_collides_with_a_local_change_leaves_the_local_bytes_alone() {
    let mut pcs = Pair::new(Fx::new(PART, 1 << 20));
    write(&pcs.a.vol, "/f.txt", b"shared").await;
    pcs.a_to_b().await;

    // both PCs change the file before seeing each other
    write(&pcs.b, "/f.txt", b"mine, not uploaded").await;
    write(&pcs.a.vol, "/f.txt", b"theirs").await;
    write(&pcs.a.vol, "/n.txt", b"new on a").await;
    write(&pcs.b, "/n.txt", b"new on b").await;
    pcs.a.upload_all().await;

    for record in pcs.a.vol.sync_pending().unwrap() {
        assert_eq!(pcs.b.sync_apply(&record, 100).unwrap(), Applied::Conflict);
    }
    assert_eq!(read(&pcs.b, "/f.txt").await, b"mine, not uploaded");
    assert_eq!(read(&pcs.b, "/n.txt").await, b"new on b");
}

#[tokio::test]
async fn a_new_empty_file_reaches_the_other_pc() {
    let mut pcs = Pair::new(Fx::new(PART, 1 << 20));
    let h = pcs.a.vol.create("/empty.txt").unwrap();
    pcs.a.vol.close(h).unwrap();
    pcs.a_to_b().await;
    assert_eq!(read(&pcs.b, "/empty.txt").await, b"");

    write(&pcs.a.vol, "/empty.txt", b"not any more").await;
    pcs.a_to_b().await;
    assert_eq!(read(&pcs.b, "/empty.txt").await, b"not any more");
}

#[tokio::test]
async fn a_full_catalog_during_sync_keeps_the_record_retryable_after_restart() {
    let mut pcs = Pair::new(Fx::new(PART, 1 << 20));
    pcs.a.vol.sync_enroll("A").unwrap();
    pcs.b.sync_enroll("B").unwrap();
    let data = pattern(1_500);
    write(&pcs.a.vol, "/disk-full.bin", &data).await;
    pcs.a.upload_all().await;
    let record = pcs.a.vol.sync_pending().unwrap().pop().unwrap();
    let revision = 1;
    pcs.a.vol.sync_sent(&record, revision).unwrap();

    let root = pcs._dir.path().join("vol");
    let db = rusqlite::Connection::open(root.join("catalog.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER disk_full BEFORE INSERT ON nodes
         WHEN NEW.name = 'disk-full.bin'
         BEGIN SELECT RAISE(ABORT, 'database or disk is full'); END;",
    )
    .unwrap();

    let error = pcs.b.sync_apply(&record, revision).unwrap_err();
    assert!(error.to_string().contains("disk is full"), "{error}");
    assert_eq!(pcs.b.sync_position().unwrap(), 0);
    assert!(pcs.b.stat("/disk-full.bin").is_err());

    db.execute_batch("DROP TRIGGER disk_full").unwrap();
    drop(db);
    drop(pcs.b);
    pcs.b = Volume::open(&root, pcs.a.storage.clone(), pcs.a.cfg.clone()).unwrap();
    assert_eq!(pcs.b.sync_position().unwrap(), 0);
    assert_eq!(pcs.b.sync_apply(&record, revision).unwrap(), Applied::Done);
    assert_eq!(pcs.b.sync_position().unwrap(), revision);
    assert_eq!(read(&pcs.b, "/disk-full.bin").await, data);
}

/// Put the bytes of every part of `name` 100 bytes into a shared document, as bundling does.
async fn move_into_a_bundle(fx: &mut Fx, name: &str, data: &[u8]) {
    let bundle = [[0u8; 100].as_slice(), data].concat();
    let remote = fx
        .storage
        .put_part(bundle.len() as u64, bundle.as_slice())
        .await
        .unwrap();
    let db = rusqlite::Connection::open(fx.root().join("catalog.db")).unwrap();
    db.execute(
        "UPDATE parts SET remote_ref = ?1, ref_offset = 100
         WHERE node = (SELECT id FROM nodes WHERE name = ?2)",
        (&remote.0, name),
    )
    .unwrap();
    drop(db);
    fx.vol.clear_read_cache().unwrap();
    fx.reopen();
}

#[tokio::test]
async fn a_synced_bundled_part_is_read_from_its_offset() {
    let mut pcs = Pair::new(Fx::new(PART, 1 << 20));
    let data = pattern(600);
    write(&pcs.a.vol, "/b.bin", &data).await;
    pcs.a.upload_all().await;
    move_into_a_bundle(&mut pcs.a, "b.bin", &data).await;

    pcs.a_to_b().await;

    assert_eq!(read(&pcs.b, "/b.bin").await, data);
}

/// Regression: a folder whose only child is this PC's imported chat view was kept when the other
/// PC deleted it (and then offered back as new), although deleting it here is allowed.
async fn deleted_folder_with_only_a_view(concurrent: bool, user_child: bool) {
    let mut pcs = Pair::new(Fx::new(PART, 1 << 20));
    pcs.a.vol.mkdir("/d").unwrap();
    pcs.a_to_b().await;
    let folder = pcs.b.stat("/d").unwrap().id;
    let chat_file = RemoteViewFile {
        path: "chat.txt".into(),
        size: 4,
        remote: RemoteRef("chat-message".into()),
    };
    pcs.b
        .replace_readonly_remote_view(folder, "Telegram", &[], &[chat_file])
        .unwrap();
    if user_child {
        write(&pcs.b, "/d/mine.txt", b"mine").await;
    }

    pcs.a.vol.delete("/d").unwrap();
    let mut record = pcs.a.vol.sync_pending().unwrap().remove(0);
    let revision = pcs.log.len() as i64 + 1;
    if concurrent {
        // based on another revision than the one here: this is settled by the merge
        record.base += 1;
        pcs.b.sync_merge(&record, revision, "A", "B").unwrap();
    } else {
        let applied = pcs.b.sync_apply(&record, revision).unwrap();
        let expected = if user_child {
            Applied::Conflict
        } else {
            Applied::Done
        };
        assert_eq!(applied, expected);
        if user_child {
            pcs.b.sync_merge(&record, revision, "A", "B").unwrap();
        }
    }

    if user_child {
        assert_eq!(read(&pcs.b, "/d/mine.txt").await, b"mine");
        assert_eq!(pcs.b.list("/d").unwrap().len(), 2, "the view stays too");
    } else {
        assert!(pcs.b.stat("/d").is_err(), "the folder is gone here too");
        assert!(pcs.b.list("/").unwrap().is_empty());
        assert!(
            pcs.b.sync_pending().unwrap().is_empty(),
            "the folder is not offered back"
        );
    }
}

#[tokio::test]
async fn a_synced_delete_removes_a_folder_that_only_holds_the_chat_view() {
    deleted_folder_with_only_a_view(false, false).await;
}

#[tokio::test]
async fn a_merged_delete_removes_a_folder_that_only_holds_the_chat_view() {
    deleted_folder_with_only_a_view(true, false).await;
}

#[tokio::test]
async fn a_synced_delete_keeps_a_folder_with_a_file_of_this_pc() {
    deleted_folder_with_only_a_view(false, true).await;
    deleted_folder_with_only_a_view(true, true).await;
}

/// Regression: a file still to be uploaded is in no record, so nothing said it was missing on the
/// other PCs.
#[tokio::test]
async fn a_file_not_uploaded_yet_is_counted_as_waiting() {
    let mut pcs = Pair::new(Fx::new(PART, 1 << 20));
    write(&pcs.a.vol, "/old.txt", b"old").await;
    pcs.a_to_b().await;
    assert_eq!(pcs.a.vol.sync_waiting().unwrap(), 0);

    write(&pcs.a.vol, "/new.txt", b"new").await;
    let h = pcs.a.vol.open_file("/old.txt").unwrap();
    pcs.a.vol.write(h, 0, b"OLD").await.unwrap();
    assert_eq!(pcs.a.vol.sync_waiting().unwrap(), 2, "one queued, one open");

    pcs.a.vol.close(h).unwrap();
    pcs.a_to_b().await;
    assert_eq!(pcs.a.vol.sync_waiting().unwrap(), 0);
}

/// Regression: the two counts were read one after the other, so a file whose upload was confirmed
/// in between was in neither, and the drive was shown as up to date.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_never_sent_is_always_pending_or_waiting() {
    let fx = Fx::new(PART, 1 << 20);
    write(&fx.vol, "/new.txt", b"first").await;
    let vol = fx.vol.clone();
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop = done.clone();
    let reader = std::thread::spawn(move || {
        let mut missed = 0;
        while !stop.load(std::sync::atomic::Ordering::SeqCst) {
            let (pending, waiting) = vol.sync_unsent().unwrap();
            missed += u32::from(pending.is_empty() && waiting == 0);
        }
        missed
    });
    let h = fx.vol.open_file("/new.txt").unwrap();
    for _ in 0..40 {
        fx.vol.write(h, 0, b"again").await.unwrap();
        fx.vol.flush(h).unwrap();
        fx.vol.run_uploads(1).await.unwrap();
    }
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(reader.join().unwrap(), 0, "the file was in neither count");

    fx.vol.close(h).unwrap();
    fx.vol.run_uploads(1).await.unwrap();
    let (pending, waiting) = fx.vol.sync_unsent().unwrap();
    assert_eq!((pending.len(), waiting), (1, 0), "from waiting to ready");
}
