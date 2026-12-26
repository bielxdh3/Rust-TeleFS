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

async fn top_level_files(pc: &Pc) -> Vec<(String, Vec<u8>)> {
    let mut files = Vec::new();
    for name in names(pc) {
        files.push((name.clone(), read(pc, &format!("/{name}")).await));
    }
    files.sort();
    files
}

#[tokio::test]
async fn both_pcs_keep_offline_edits_against_deletes_after_a_long_offline_period() {
    let (_t, _channel, _key, a, b) = two_pcs().await;
    for path in ["/shared.txt", "/deleted-by-a.txt", "/deleted-by-b.txt"] {
        write(&a, path, b"common version").await;
    }
    settle(&a, &b).await;

    // Neither PC runs sync while each side makes several changes.
    write(&a, "/shared.txt", b"A intermediate").await;
    write(&a, "/shared.txt", b"A final").await;
    a.vol.delete("/deleted-by-a.txt").unwrap();
    write(&a, "/deleted-by-b.txt", b"kept from A").await;

    write(&b, "/shared.txt", b"B intermediate").await;
    write(&b, "/shared.txt", b"B final").await;
    write(&b, "/deleted-by-a.txt", b"kept from B").await;
    b.vol.delete("/deleted-by-b.txt").unwrap();

    settle(&a, &b).await;
    let on_a = top_level_files(&a).await;
    let on_b = top_level_files(&b).await;
    assert_eq!(on_a, on_b, "both PCs must converge after reconnecting");
    let mut shared_edits: Vec<_> = on_a
        .iter()
        .filter(|(name, _)| name.starts_with("shared"))
        .map(|(_, bytes)| bytes.as_slice())
        .collect();
    shared_edits.sort_unstable();
    assert_eq!(shared_edits, [b"A final".as_slice(), b"B final".as_slice()]);
    assert_eq!(
        on_a.iter()
            .filter(|(name, _)| name.starts_with("deleted-by-a"))
            .map(|(_, bytes)| bytes.as_slice())
            .collect::<Vec<_>>(),
        [b"kept from B".as_slice()]
    );
    assert_eq!(
        on_a.iter()
            .filter(|(name, _)| name.starts_with("deleted-by-b"))
            .map(|(_, bytes)| bytes.as_slice())
            .collect::<Vec<_>>(),
        [b"kept from A".as_slice()]
    );
    assert!(a.vol.sync_pending().unwrap().is_empty());
    assert!(b.vol.sync_pending().unwrap().is_empty());

    settle(&a, &b).await;
    assert_eq!(
        top_level_files(&a).await,
        on_a,
        "a repeated pass adds no copy"
    );
    assert_eq!(
        top_level_files(&b).await,
        on_b,
        "a repeated pass adds no copy"
    );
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
