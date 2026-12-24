//! A PC that dies in the middle of the live sync cycle: after a record reached the channel and
//! before it was noted as published, or between two records it was applying.

use std::sync::Arc;
use telefs_core::crypto::{KdfParams, MasterKey, MemoryKeyStore, create_key};
use telefs_core::volume::{Volume, VolumeConfig};
use telefs_telegram::storage::{StorageConfig, SyncSendGate, TelegramStorage};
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
    dir: tempfile::TempDir,
    vol: Volume<TelegramStorage<FakeTransport>>,
    log: SyncLog<FakeTransport>,
}

fn pc(t: &Arc<FakeTransport>, channel: ChannelRef, key: Option<&MasterKey>) -> Pc {
    open(t, channel, key, tempfile::tempdir().unwrap())
}

fn open(
    t: &Arc<FakeTransport>,
    channel: ChannelRef,
    key: Option<&MasterKey>,
    dir: tempfile::TempDir,
) -> Pc {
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
        dir,
        vol,
        log: SyncLog::new(
            self::storage(t, channel),
            key.cloned(),
            SyncSendGate::new(true),
        ),
    }
}

async fn write(pc: &Pc, path: &str, data: &[u8]) {
    let h = match pc.vol.open_file(path) {
        Ok(h) => h,
        Err(_) => pc.vol.create(path).unwrap(),
    };
    pc.vol.truncate(h, 0).await.unwrap();
    pc.vol.write(h, 0, data).await.unwrap();
    pc.vol.close(h).unwrap();
}

async fn read(pc: &Pc, path: &str) -> Vec<u8> {
    let h = pc.vol.open_file(path).unwrap();
    let size = pc.vol.fstat(h).unwrap().size as usize;
    let data = pc.vol.read(h, 0, size).await.unwrap();
    pc.vol.close(h).unwrap();
    data
}

/// Upload what is pending, then run one sync cycle. Returns how many records moved.
async fn cycle(pc: &Pc, name: &str) -> usize {
    pc.vol.run_uploads(2).await.unwrap();
    pc.log
        .sync_once(&pc.vol, || Some(name.to_owned()), &CancellationToken::new())
        .await
        .unwrap()
        .unwrap_or_default()
}

async fn settle(a: &Pc, b: &Pc) {
    for _ in 0..6 {
        if cycle(a, "A").await + cycle(b, "B").await == 0 {
            return;
        }
    }
    panic!("the PCs never go quiet");
}

/// The next cycle of `pc` sends its first pending record, and the PC dies before noting that.
async fn die_after_publishing(
    t: &Arc<FakeTransport>,
    channel: ChannelRef,
    key: &MasterKey,
    pc: Pc,
    name: &str,
) -> Pc {
    pc.vol.run_uploads(2).await.unwrap();
    let pending = pc.vol.sync_pending().unwrap();
    pc.log.publish(name, &pending[0], || true).await.unwrap();
    let Pc { dir, vol, log } = pc;
    drop((vol, log));
    open(t, channel, Some(key), dir)
}

async fn two_pcs() -> (Arc<FakeTransport>, ChannelRef, MasterKey, Pc, Pc) {
    let t = Arc::new(FakeTransport::new());
    let channel = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let key = key();
    let (a, b) = (pc(&t, channel, Some(&key)), pc(&t, channel, Some(&key)));
    (t, channel, key, a, b)
}

fn names(pc: &Pc) -> Vec<String> {
    let mut names: Vec<String> = pc
        .vol
        .list("/")
        .unwrap()
        .into_iter()
        .map(|n| n.name)
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn a_new_file_deleted_after_the_crash_is_deleted_on_the_other_pc_too() {
    let (t, channel, key, a, b) = two_pcs().await;
    write(&a, "/f", b"new").await;
    let a = die_after_publishing(&t, channel, &key, a, "A").await;

    a.vol.delete("/f").unwrap();
    settle(&a, &b).await;

    assert_eq!(names(&a), Vec::<String>::new());
    assert_eq!(names(&b), Vec::<String>::new());
}

#[tokio::test]
async fn a_new_file_edited_after_the_crash_stays_one_file() {
    let (t, channel, key, a, b) = two_pcs().await;
    write(&a, "/f", b"first").await;
    let a = die_after_publishing(&t, channel, &key, a, "A").await;

    write(&a, "/f", b"second").await;
    settle(&a, &b).await;

    assert_eq!(names(&a), ["f"]);
    assert_eq!(names(&b), ["f"]);
    assert_eq!(read(&b, "/f").await, b"second");
}

#[tokio::test]
async fn a_rename_published_just_before_the_crash_can_be_undone() {
    let (t, channel, key, a, b) = two_pcs().await;
    write(&a, "/f", b"shared").await;
    settle(&a, &b).await;
    a.vol.rename("/f", "/g", false).unwrap();
    let a = die_after_publishing(&t, channel, &key, a, "A").await;

    a.vol.rename("/g", "/f", false).unwrap();
    settle(&a, &b).await;

    assert_eq!(names(&a), ["f"]);
    assert_eq!(names(&b), ["f"]);
}

#[tokio::test]
async fn a_delete_published_just_before_the_crash_is_not_sent_twice() {
    let (t, channel, key, a, b) = two_pcs().await;
    write(&a, "/f", b"shared").await;
    settle(&a, &b).await;
    a.vol.delete("/f").unwrap();
    let a = die_after_publishing(&t, channel, &key, a, "A").await;

    settle(&a, &b).await;

    assert!(a.vol.sync_pending().unwrap().is_empty());
    assert_eq!(names(&b), Vec::<String>::new());
}

/// Each record is applied with the read position in one step, so a PC that stops between two
/// goes on from the second.
#[tokio::test]
async fn a_pc_that_dies_between_two_records_applies_the_rest_when_it_returns() {
    let (t, channel, key, a, b) = two_pcs().await;
    write(&a, "/one", b"1").await;
    write(&a, "/two", b"2").await;
    while cycle(&a, "A").await > 0 {}
    let first = &b.log.read_after(0).await.unwrap()[0];
    b.vol
        .sync_merge(&first.record, first.revision, &first.from, "B")
        .unwrap();
    let Pc { dir, vol, log } = b;
    drop((vol, log));
    let b = open(&t, channel, Some(&key), dir);

    settle(&a, &b).await;

    assert_eq!(names(&b), ["one", "two"]);
    assert_eq!(read(&b, "/two").await, b"2");
}
