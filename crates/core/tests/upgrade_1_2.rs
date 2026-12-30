//! Upgrading from 1.2 (catalog schema 28) with uploads still pending in a custom cache folder.

mod common;

use common::*;
use std::path::Path;
use std::sync::Arc;
use telefs_core::storage::MemoryStorage;
use telefs_core::upgrade::{custom_cache_dir, upgrade_volume, volume_dir};
use telefs_core::volume::Volume;

async fn read(vol: &Vol, path: &str) -> Vec<u8> {
    let h = vol.open_file(path).unwrap();
    let data = vol.read(h, 0, 4096).await.unwrap();
    vol.close(h).unwrap();
    data.to_vec()
}

async fn write(vol: &Vol, path: &str, data: &[u8]) {
    let h = vol.create(path).unwrap();
    vol.write(h, 0, data).await.unwrap();
    vol.flush(h).unwrap();
    vol.close(h).unwrap();
}

fn open(root: &Path, cache: &Path, storage: &Arc<MemoryStorage>) -> Vol {
    let mut cfg = config(1024, 1 << 20);
    cfg.cache_dir = Some(cache.to_path_buf());
    Volume::open(root, storage.clone(), cfg).unwrap()
}

#[tokio::test]
async fn pending_uploads_in_a_custom_cache_folder_survive_the_upgrade_from_1_2() {
    let drive = tempfile::tempdir().unwrap();
    let base = tempfile::tempdir().unwrap();
    let custom = base.path().join("d1");
    let storage = Arc::new(MemoryStorage::new());
    let old = drive.path().join("vol-v28");
    let old_cache = base.path().join("d1-v28");

    let vol = open(&old, &old_cache, &storage);
    write(&vol, "/sent", &pattern(600)).await;
    vol.run_uploads(2).await.unwrap();
    vol.mkdir("/docs").unwrap();
    write(&vol, "/docs/pending", &pattern(3000)).await;
    write(&vol, "/small", &pattern(10)).await;
    drop(vol);
    // what schemas 29 and 30 added, taken away again
    rusqlite::Connection::open(old.join("catalog.db"))
        .unwrap()
        .execute_batch(
            "DROP VIEW pinned_nodes;
             DROP TABLE offline_pins;
             ALTER TABLE nodes DROP COLUMN trashed_at;
             DELETE FROM schema_migrations WHERE version > 28;",
        )
        .unwrap();

    upgrade_volume(drive.path(), Some(&custom), None).unwrap();

    let new = open(
        &volume_dir(drive.path()),
        &custom_cache_dir(&custom),
        &storage,
    );
    assert_eq!(read(&new, "/docs/pending").await, pattern(3000));
    assert_eq!(read(&new, "/small").await, pattern(10));
    assert_eq!(read(&new, "/sent").await, pattern(600));
    let reports = new.run_uploads(2).await.unwrap();
    assert_eq!(reports.len(), 2, "{reports:?}");
    drop(new);
    // with an empty cache, everything comes from the remote
    std::fs::remove_dir_all(custom_cache_dir(&custom)).unwrap();
    let cold = open(
        &volume_dir(drive.path()),
        &custom_cache_dir(&custom),
        &storage,
    );
    assert_eq!(read(&cold, "/docs/pending").await, pattern(3000));
    assert_eq!(read(&cold, "/small").await, pattern(10));
}
