//! Disaster recovery: lose the local catalog and cache, rebuild the volume from the channel.

use std::sync::Arc;
use telefs_core::volume::{UploadOutcome, Volume, VolumeConfig};
use telefs_telegram::snapshot::{SnapshotStore, catalog_bytes};
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use telefs_telegram::testing::FakeTransport;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn a_volume_is_rebuilt_from_the_remote_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let t = Arc::new(FakeTransport::new());
    let ch = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let storage = TelegramStorage::new(
        t.clone(),
        ch,
        StorageConfig::default(),
        CancellationToken::new(),
    );
    let cfg = VolumeConfig {
        part_size: 1_000_000,
        ..VolumeConfig::default()
    };
    let data: Vec<u8> = (0..2_500_000).map(|i| (i % 253) as u8).collect();

    let root = dir.path().join("a");
    let vol = Volume::open(&root, Arc::new(storage.clone()), cfg.clone()).unwrap();
    vol.mkdir("/docs").unwrap();
    let h = vol.create("/docs/big.bin").unwrap();
    vol.write(h, 0, &data).await.unwrap();
    vol.close(h).unwrap();
    for r in vol.run_uploads(2).await.unwrap() {
        assert_eq!(r.outcome, UploadOutcome::Confirmed);
    }
    let snaps = SnapshotStore::new(storage.clone(), None);
    let (bytes, taken) = catalog_bytes(&vol, dir.path()).unwrap();
    let head = snaps.publish(&bytes, taken).await.unwrap();
    vol.set_snapshot_floor(Some(head.retention_floor_ms()))
        .unwrap();
    drop(vol);
    std::fs::remove_dir_all(&root).unwrap(); // the PC is gone

    let root = dir.path().join("b");
    std::fs::create_dir_all(&root).unwrap();
    snaps.restore_to(&root.join("catalog.db")).await.unwrap();
    let vol = Volume::open(&root, Arc::new(storage), cfg).unwrap();
    assert_eq!(vol.stat("/docs/big.bin").unwrap().size, data.len() as u64);
    let h = vol.open_file("/docs/big.bin").unwrap();
    assert_eq!(vol.read(h, 0, 3_000_000).await.unwrap(), data);
}
