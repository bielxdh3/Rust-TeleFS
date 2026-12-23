//! Small files bundled into one remote document (issue #35).

mod common;

use common::*;
use telefs_core::storage::RemoteStorage;

/// A catalog whose members share one document, each at its own `ref_offset`, reads every file.
#[tokio::test]
async fn members_of_a_bundle_are_read_from_their_offset() {
    let mut fx = Fx::new(1 << 20, 1 << 20);
    fx.put_file("/a.bin", &[1; 300]).await;
    fx.put_file("/b.bin", &[2; 500]).await;
    fx.vol.run_uploads(1).await.unwrap();

    let bundle = [[1u8; 300].as_slice(), [2u8; 500].as_slice()].concat();
    let remote = fx.storage.put_part(800, bundle.as_slice()).await.unwrap();
    let db = rusqlite::Connection::open(fx.root().join("catalog.db")).unwrap();
    for (name, at) in [("a.bin", 0), ("b.bin", 300)] {
        db.execute(
            "UPDATE parts SET remote_ref = ?1, ref_offset = ?2
             WHERE node = (SELECT id FROM nodes WHERE name = ?3)",
            (&remote.0, at, name),
        )
        .unwrap();
    }
    drop(db);
    fx.vol.clear_read_cache().unwrap();
    fx.reopen();

    for (path, byte, len) in [("/a.bin", 1u8, 300), ("/b.bin", 2, 500)] {
        let h = fx.vol.open_file(path).unwrap();
        assert_eq!(
            fx.vol.read(h, 0, len).await.unwrap(),
            vec![byte; len],
            "{path}"
        );
    }
}

/// A later version that keeps a bundled part must keep where it sits in the bundle.
#[tokio::test]
async fn a_reused_part_keeps_its_offset_in_the_bundle() {
    let mut fx = Fx::new(1024, 1 << 20);
    fx.put_file("/a.bin", &[9; 1024]).await;
    fx.vol.run_uploads(1).await.unwrap();

    let bundle = [[0u8; 100].as_slice(), [9u8; 1024].as_slice()].concat();
    let remote = fx.storage.put_part(1124, bundle.as_slice()).await.unwrap();
    let db = rusqlite::Connection::open(fx.root().join("catalog.db")).unwrap();
    db.execute(
        "UPDATE parts SET remote_ref = ?1, ref_offset = 100",
        [&remote.0],
    )
    .unwrap();
    drop(db);
    fx.vol.clear_read_cache().unwrap();
    fx.reopen();

    let h = fx.vol.open_file("/a.bin").unwrap();
    fx.vol.write(h, 1024, &[5; 10]).await.unwrap();
    fx.vol.close(h).unwrap();
    fx.vol.run_uploads(1).await.unwrap();
    fx.vol.clear_read_cache().unwrap();
    fx.reopen();

    let h = fx.vol.open_file("/a.bin").unwrap();
    assert_eq!(fx.vol.read(h, 0, 1024).await.unwrap(), vec![9; 1024]);
}
