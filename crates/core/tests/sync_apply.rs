//! One PC applying what another published (docs/rust/SYNC.md).

mod common;

use common::*;
use telefs_core::crypto::{KdfParams, MemoryKeyStore, create_key};
use telefs_core::storage::RemoteStorage;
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
