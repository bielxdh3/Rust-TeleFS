//! Two PCs keeping a drive in step through the channel.

use std::sync::Arc;
use telefs_core::crypto::{KdfParams, MasterKey, MemoryKeyStore, create_key};
use telefs_core::volume::{Volume, VolumeConfig};
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use telefs_telegram::sync_log::SyncLog;
use telefs_telegram::testing::FakeTransport;
use telefs_telegram::transport::ChannelRef;
use tokio_util::sync::CancellationToken;

fn key() -> MasterKey {
    let cheap = KdfParams {
        memory_kib: 8,
        iterations: 1,
        parallelism: 1,
    };
    create_key(&MemoryKeyStore::new(), "password1", cheap).unwrap()
}

fn storage(t: &Arc<FakeTransport>, channel: ChannelRef) -> TelegramStorage<FakeTransport> {
    TelegramStorage::new(
        t.clone(),
        channel,
        StorageConfig::default(),
        CancellationToken::new(),
    )
}

struct Pc {
    _dir: tempfile::TempDir,
    vol: Volume<TelegramStorage<FakeTransport>>,
    log: SyncLog<FakeTransport>,
}

fn pc(t: &Arc<FakeTransport>, channel: ChannelRef, key: Option<&MasterKey>) -> Pc {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(storage(t, channel));
    let cfg = VolumeConfig {
        part_size: 1 << 20,
        ..VolumeConfig::default()
    };
    let path = dir.path().join("vol");
    let vol = match key {
        Some(key) => Volume::open_encrypted(&path, storage, cfg, key),
        None => Volume::open(&path, storage, cfg),
    }
    .unwrap();
    Pc {
        _dir: dir,
        vol,
        log: SyncLog::new(self::storage(t, channel), key.cloned()),
    }
}

async fn publish_all(from: &str, pc: &Pc) -> Vec<i64> {
    pc.vol.run_uploads(2).await.unwrap();
    let mut revisions = Vec::new();
    for record in pc.vol.sync_pending().unwrap() {
        let revision = pc.log.publish(from, &record).await.unwrap();
        assert_eq!(
            pc.log.publish(from, &record).await.unwrap(),
            revision,
            "posting it again adds nothing"
        );
        pc.vol.sync_sent(&record, revision).unwrap();
        revisions.push(revision);
    }
    revisions
}

async fn records_travel_between_pcs(key: Option<MasterKey>) {
    let t = Arc::new(FakeTransport::new());
    let channel = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let (a, b) = (pc(&t, channel, key.as_ref()), pc(&t, channel, key.as_ref()));
    a.vol.mkdir("/d").unwrap();
    let h = a.vol.create("/d/f.txt").unwrap();
    a.vol.write(h, 0, b"hello").await.unwrap();
    a.vol.close(h).unwrap();
    let sent = publish_all("PC-A", &a).await;
    assert_eq!(sent.len(), 2);

    let entries = b.log.read_after(0).await.unwrap();
    assert_eq!(entries.iter().map(|e| e.revision).collect::<Vec<_>>(), sent);
    for entry in &entries {
        assert_eq!(entry.from, "PC-A");
        b.vol
            .sync_merge(&entry.record, entry.revision, &entry.from, "PC-B")
            .unwrap();
    }

    let h = b.vol.open_file("/d/f.txt").unwrap();
    assert_eq!(b.vol.read(h, 0, 5).await.unwrap(), b"hello");
    assert!(b.log.read_after(sent[1]).await.unwrap().is_empty());
    assert_eq!(b.log.read_after(sent[0]).await.unwrap().len(), 1);
}

#[tokio::test]
async fn records_travel_between_pcs_in_the_clear() {
    records_travel_between_pcs(None).await;
}

#[tokio::test]
async fn records_travel_between_pcs_sealed() {
    records_travel_between_pcs(Some(key())).await;
}

#[tokio::test]
async fn an_encrypted_drive_refuses_a_record_it_cannot_trust() {
    let t = Arc::new(FakeTransport::new());
    let channel = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let forger = pc(&t, channel, None);
    forger.vol.mkdir("/planted").unwrap();
    publish_all("PC-X", &forger).await;

    let reader = pc(&t, channel, Some(&key()));

    assert!(reader.log.read_after(0).await.is_err());
}
