//! A file copied inside the drive reuses the remote parts of the original.

mod common;

use common::*;
use telefs_core::crypto::{KdfParams, MemoryKeyStore, create_key};
use telefs_core::storage::{Op, RemoteStorage};

const PART: u64 = 1024;

/// What Explorer does: read the source and write it to a new file, then close it.
async fn copy(fx: &Fx, from: &str, to: &str, len: usize) {
    let source = fx.vol.open_file(from).unwrap();
    let data = fx.vol.read(source, 0, len).await.unwrap();
    fx.vol.close(source).unwrap();
    let target = fx.put_file(to, &data).await;
    fx.vol.close(target).unwrap();
    fx.upload_all().await;
}

async fn contents(fx: &Fx, path: &str, len: usize) -> Vec<u8> {
    let h = fx.vol.open_file(path).unwrap();
    let data = fx.vol.read(h, 0, len).await.unwrap();
    fx.vol.close(h).unwrap();
    data
}

async fn copy_sends_nothing_and_stays_independent(mut fx: Fx) {
    let data = pattern(3 * PART as usize + 100);
    let h = fx.put_file("/a.bin", &data).await;
    fx.vol.close(h).unwrap();
    fx.upload_all().await;
    let sent = fx.storage.calls(Op::Put);

    copy(&fx, "/a.bin", "/b.bin", data.len()).await;
    assert_eq!(fx.storage.calls(Op::Put), sent, "the copy sends no parts");

    fx.reopen_with_cold_cache();
    assert_eq!(contents(&fx, "/b.bin", data.len()).await, data);

    let h = fx.vol.open_file("/b.bin").unwrap();
    fx.vol.write(h, 5, b"changed").await.unwrap();
    fx.vol.flush(h).unwrap();
    fx.vol.close(h).unwrap();
    fx.upload_all().await;
    assert_eq!(fx.storage.calls(Op::Put), sent + 1, "only the edited part");
    fx.reopen_with_cold_cache();
    assert_eq!(contents(&fx, "/a.bin", data.len()).await, data);
    assert_eq!(
        &contents(&fx, "/b.bin", data.len()).await[5..12],
        b"changed"
    );

    // Deleting the original must keep the parts the copy still points at.
    fx.vol.delete("/a.bin").unwrap();
    fx.vol.purge_tombstones().unwrap();
    fx.vol.process_deletions(100).await.unwrap();
    fx.reopen_with_cold_cache();
    let rest = contents(&fx, "/b.bin", data.len()).await;
    assert_eq!(rest[PART as usize..], data[PART as usize..]);
}

#[tokio::test]
async fn a_copy_reuses_the_remote_parts() {
    copy_sends_nothing_and_stays_independent(Fx::new(PART, 1 << 20)).await;
}

#[tokio::test]
async fn a_copy_on_an_encrypted_drive_reuses_the_remote_parts() {
    let cheap = KdfParams {
        memory_kib: 8,
        iterations: 1,
        parallelism: 1,
    };
    let key = create_key(&MemoryKeyStore::new(), "password1", cheap).unwrap();
    copy_sends_nothing_and_stays_independent(Fx::encrypted(PART, 1 << 20, key)).await;
}

/// A copy of a file whose bytes sit inside a bundled document must point at the same place in it.
#[tokio::test]
async fn a_copy_of_a_bundled_file_keeps_its_offset() {
    let mut fx = Fx::new(PART, 1 << 20);
    let data = pattern(600);
    let h = fx.put_file("/a.bin", &data).await;
    fx.vol.close(h).unwrap();
    fx.upload_all().await;
    let bundle = [[0u8; 100].as_slice(), &data].concat();
    let remote = fx
        .storage
        .put_part(bundle.len() as u64, bundle.as_slice())
        .await
        .unwrap();
    let db = rusqlite::Connection::open(fx.root().join("catalog.db")).unwrap();
    db.execute(
        "UPDATE parts SET remote_ref = ?1, ref_offset = 100",
        [&remote.0],
    )
    .unwrap();
    drop(db);
    fx.vol.clear_read_cache().unwrap();
    fx.reopen();
    let sent = fx.storage.calls(Op::Put);

    copy(&fx, "/a.bin", "/b.bin", data.len()).await;
    assert_eq!(fx.storage.calls(Op::Put), sent, "the copy sends no parts");
    fx.reopen_with_cold_cache();

    assert_eq!(contents(&fx, "/b.bin", data.len()).await, data);
}

/// The original's message is gone from the remote while its row still says live: a new copy of
/// the same bytes must be sent, and a later copy must reuse that one.
async fn copy_of_a_lost_part_is_sent_again(mut fx: Fx) {
    let data = pattern(600);
    let h = fx.put_file("/a.bin", &data).await;
    fx.vol.close(h).unwrap();
    fx.upload_all().await;
    let original = telefs_core::storage::RemoteRef("mem-1".into());
    fx.storage.delete(&original).await.unwrap();

    let h = fx.put_file("/b.bin", &data).await;
    fx.vol.close(h).unwrap();
    fx.upload_all().await;
    fx.reopen_with_cold_cache();
    assert_eq!(contents(&fx, "/b.bin", data.len()).await, data);

    let sent = fx.storage.calls(Op::Put);
    let h = fx.put_file("/c.bin", &data).await;
    fx.vol.close(h).unwrap();
    fx.upload_all().await;
    assert_eq!(fx.storage.calls(Op::Put), sent, "the good part is reused");
}

#[tokio::test]
async fn a_copy_of_a_lost_part_is_sent_again() {
    copy_of_a_lost_part_is_sent_again(Fx::new(PART, 1 << 20)).await;
}
