//! Two PCs keeping a drive in step through the channel.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use telefs_core::crypto::{KdfParams, MasterKey, MemoryKeyStore, create_key};
use telefs_core::volume::{SyncChange, SyncRecord, Volume, VolumeConfig};
use telefs_telegram::storage::{StorageConfig, SyncSendGate, TelegramStorage};
use telefs_telegram::sync_log::SyncLog;
use telefs_telegram::testing::FakeTransport;
use telefs_telegram::transport::{ChannelRef, Transport};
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
        log: SyncLog::new(
            self::storage(t, channel),
            key.cloned(),
            SyncSendGate::new(true),
        ),
    }
}

async fn publish_all(from: &str, pc: &Pc) -> Vec<i64> {
    pc.vol.run_uploads(2).await.unwrap();
    let mut revisions = Vec::new();
    for record in pc.vol.sync_pending().unwrap() {
        let revision = pc
            .log
            .publish(from, &record, || true)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            pc.log
                .publish(from, &record, || true)
                .await
                .unwrap()
                .unwrap(),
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

#[tokio::test]
async fn a_sync_message_without_a_document_does_not_let_the_cursor_pass_it() {
    let t = Arc::new(FakeTransport::new());
    let channel = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let pc = pc(&t, channel, None);
    t.send_text(channel, "telefs:1 kind=sync missing-document")
        .await
        .unwrap();
    let record = SyncRecord {
        uid: "PC-B".into(),
        base: 0,
        change: SyncChange::Ack,
    };
    assert_eq!(
        pc.log.publish("PC-B", &record, || true).await.unwrap(),
        Some(2)
    );

    let result = pc
        .log
        .sync_once(
            &pc.vol,
            || Some("PC-A".to_owned()),
            &CancellationToken::new(),
        )
        .await;
    assert!(
        result.is_err(),
        "the unreadable record must block this pass"
    );
    assert_eq!(pc.vol.sync_position().unwrap(), 0);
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

#[tokio::test]
async fn two_pcs_converge_by_cycling_and_then_go_quiet() {
    let t = Arc::new(FakeTransport::new());
    let channel = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let key = key();
    let (a, b) = (pc(&t, channel, Some(&key)), pc(&t, channel, Some(&key)));
    write(&a, "/f", b"shared").await;
    settle(&a, &b).await;
    assert_eq!(read(&b, "/f").await, b"shared");

    write(&a, "/f", b"from a").await;
    write(&b, "/f", b"from b").await;
    settle(&a, &b).await;

    for pc in [&a, &b] {
        assert_eq!(read(pc, "/f").await, b"from a");
        assert_eq!(read(pc, "/f (conflict from B)").await, b"from b");
    }
    let downloads = t.calls("get_file");
    assert_eq!(cycle(&a, "A").await + cycle(&b, "B").await, 0);
    assert_eq!(t.calls("get_file"), downloads, "nothing is read twice");
}

#[tokio::test]
async fn two_pcs_converge_after_both_create_rename_and_delete_files() {
    let t = Arc::new(FakeTransport::new());
    let channel = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let (a, b) = (pc(&t, channel, None), pc(&t, channel, None));

    write(&a, "/from-a.txt", b"from A").await;
    write(&b, "/from-b.txt", b"from B").await;
    settle(&a, &b).await;

    a.vol
        .rename("/from-a.txt", "/renamed-by-a.txt", false)
        .unwrap();
    b.vol.delete("/from-b.txt").unwrap();
    settle(&a, &b).await;

    for pc in [&a, &b] {
        assert_eq!(read(pc, "/renamed-by-a.txt").await, b"from A");
        assert!(pc.vol.stat("/from-a.txt").is_err());
        assert!(pc.vol.stat("/from-b.txt").is_err());
        assert!(pc.vol.sync_pending().unwrap().is_empty());
    }
}

#[tokio::test]
async fn a_pc_that_misses_an_edit_keeps_both_versions_when_it_rejoins() {
    let t = Arc::new(FakeTransport::new());
    let channel = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let (a, b) = (pc(&t, channel, None), pc(&t, channel, None));
    write(&a, "/nota.txt", b"original").await;
    settle(&a, &b).await;

    write(&a, "/nota.txt", b"edited on A").await;
    cycle(&a, "A").await;
    write(&b, "/nota.txt", b"edited on B").await;
    settle(&a, &b).await;

    for pc in [&a, &b] {
        assert_eq!(read(pc, "/nota.txt").await, b"edited on A");
        assert_eq!(
            read(pc, "/nota (conflict from B).txt").await,
            b"edited on B"
        );
        assert!(pc.vol.sync_pending().unwrap().is_empty());
    }
}

#[tokio::test]
async fn a_shorter_overwrite_reaches_both_pcs_without_the_old_tail() {
    let t = Arc::new(FakeTransport::new());
    let channel = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let (a, b) = (pc(&t, channel, None), pc(&t, channel, None));
    write(&a, "/overwrite.txt", b"the previous content is longer").await;
    settle(&a, &b).await;

    write(&b, "/overwrite.txt", b"short").await;
    settle(&a, &b).await;

    for pc in [&a, &b] {
        assert_eq!(read(pc, "/overwrite.txt").await, b"short");
        let handle = pc.vol.open_file("/overwrite.txt").unwrap();
        assert_eq!(pc.vol.fstat(handle).unwrap().size, 5);
        pc.vol.close(handle).unwrap();
        assert!(pc.vol.stat("/overwrite (conflict from B).txt").is_err());
    }
}

#[tokio::test]
async fn three_hundred_small_files_sync_to_the_other_pc_once() {
    let t = Arc::new(FakeTransport::new());
    let channel = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let (a, b) = (pc(&t, channel, None), pc(&t, channel, None));

    for index in 0..300 {
        let path = format!("/small-{index:03}.txt");
        let data = format!("small file {index}");
        write(&a, &path, data.as_bytes()).await;
    }
    settle(&a, &b).await;

    assert_eq!(a.vol.list("/").unwrap().len(), 300);
    assert_eq!(b.vol.list("/").unwrap().len(), 300);
    for index in 0..300 {
        let path = format!("/small-{index:03}.txt");
        let data = format!("small file {index}");
        assert_eq!(read(&b, &path).await, data.as_bytes(), "{path}");
    }
    let downloads = t.calls("get_file");
    assert_eq!(cycle(&a, "A").await + cycle(&b, "B").await, 0);
    assert_eq!(t.calls("get_file"), downloads, "files are not read twice");
}

#[tokio::test]
async fn a_replaced_part_leaves_the_channel_only_after_the_other_pc_has_acked() {
    let t = Arc::new(FakeTransport::new());
    let channel = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let (a, b) = (pc(&t, channel, None), pc(&t, channel, None));
    write(&a, "/f", b"first").await;
    settle(&a, &b).await;
    write(&a, "/f", b"second").await;
    cycle(&a, "A").await;
    a.vol.purge_tombstones().unwrap();
    assert_eq!(
        a.vol.process_deletions(100).await.unwrap(),
        0,
        "B still reads it"
    );

    settle(&a, &b).await;

    assert_eq!(a.vol.process_deletions(100).await.unwrap(), 1);
    assert_eq!(read(&b, "/f").await, b"second");
}

#[tokio::test(flavor = "current_thread")]
async fn overlapping_sync_batches_do_not_rewind_after_an_older_own_record_resumes() {
    let t = Arc::new(FakeTransport::new());
    let channel = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let pc = pc(&t, channel, None);
    let own = SyncRecord {
        uid: "PC-A".into(),
        base: 0,
        change: SyncChange::Ack,
    };
    let other = SyncRecord {
        uid: "PC-B".into(),
        base: 0,
        change: SyncChange::Ack,
    };
    assert_eq!(
        pc.log.publish("PC-A", &own, || true).await.unwrap(),
        Some(1)
    );

    let (reached, release) = t.pause_next_call("get_file");
    let first_log = SyncLog::new(storage(&t, channel), None, SyncSendGate::new(true));
    let first_volume = pc.vol.clone();
    let first = tokio::spawn(async move {
        first_log
            .sync_once(
                &first_volume,
                || Some("PC-A".to_owned()),
                &CancellationToken::new(),
            )
            .await
    });
    reached.notified().await;

    assert_eq!(
        pc.log.publish("PC-B", &other, || true).await.unwrap(),
        Some(2)
    );
    let second_log = SyncLog::new(storage(&t, channel), None, SyncSendGate::new(true));
    let second_volume = pc.vol.clone();
    let (started, started_rx) = tokio::sync::oneshot::channel();
    let second = tokio::spawn(async move {
        let _ = started.send(());
        second_log
            .sync_once(
                &second_volume,
                || Some("PC-A".to_owned()),
                &CancellationToken::new(),
            )
            .await
    });
    started_rx.await.unwrap();
    let second_finished_before_resume = second.is_finished();

    release.notify_one();
    first.await.unwrap().unwrap();
    second.await.unwrap().unwrap();

    assert!(
        !second_finished_before_resume,
        "the later batch must wait for the paused batch on this volume"
    );
    assert_eq!(pc.vol.sync_position().unwrap(), 2);
}

#[tokio::test(flavor = "current_thread")]
async fn a_cancelled_pass_waiting_for_the_volume_lock_never_enrolls_or_reads() {
    let t = Arc::new(FakeTransport::new());
    let channel = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let pc = pc(&t, channel, None);
    let guard = pc.vol.sync_lock().await;
    let cancel = CancellationToken::new();
    let log = SyncLog::new(storage(&t, channel), None, SyncSendGate::new(true));
    let volume = pc.vol.clone();
    let (started, started_rx) = tokio::sync::oneshot::channel();
    let pass_cancel = cancel.clone();
    let pass = tokio::spawn(async move {
        let _ = started.send(());
        log.sync_once(&volume, || Some("PC-A".to_owned()), &pass_cancel)
            .await
    });
    started_rx.await.unwrap();

    cancel.cancel();
    drop(guard);

    assert!(pass.await.unwrap().unwrap().is_none());
    assert!(pc.vol.sync_devices().unwrap().is_empty());
    assert_eq!(t.calls("history_after"), 0);
    assert_eq!(t.calls("send_document"), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn sync_off_after_marker_search_skips_the_pending_record_publication() {
    let t = Arc::new(FakeTransport::new());
    let channel = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let pc = pc(&t, channel, None);
    pc.vol.mkdir("/pending").unwrap();
    let enabled = Arc::new(AtomicBool::new(true));
    let check = enabled.clone();
    let cancel = CancellationToken::new();
    let log = SyncLog::new(storage(&t, channel), None, SyncSendGate::new(true));
    let volume = pc.vol.clone();
    let (reached, release) = t.pause_next_call("find_document_by_marker");
    let pass = tokio::spawn(async move {
        log.sync_once(
            &volume,
            || check.load(Ordering::SeqCst).then(|| "PC-A".to_owned()),
            &cancel,
        )
        .await
    });
    reached.notified().await;

    enabled.store(false, Ordering::SeqCst);
    release.notify_one();

    assert!(pass.await.unwrap().unwrap().is_none());
    assert_eq!(t.calls("send_document"), 0);
    assert!(!pc.vol.sync_pending().unwrap().is_empty());
}

#[tokio::test]
async fn nothing_is_applied_or_posted_beside_a_newer_file_list() {
    use telefs_telegram::snapshot::SnapshotError;
    use telefs_telegram::sync_log::SyncError;
    let t = Arc::new(FakeTransport::new());
    let channel = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let (a, b) = (pc(&t, channel, None), pc(&t, channel, None));
    a.vol.mkdir("/theirs").unwrap();
    publish_all("PC-A", &a).await;
    // as a later TeleFS might write it: only `v` is sure to be there
    let newer = t
        .send_text(channel, "telefs:1 head {\"v\":3}")
        .await
        .unwrap();
    t.pin_message(channel, newer.id).await.unwrap();
    b.vol.mkdir("/mine").unwrap();
    let posted = t.message_ids(channel.id);
    let device = || Some("PC-B".to_owned());
    let cancel = CancellationToken::new();

    let refused = b.log.sync_once(&b.vol, device, &cancel).await;
    assert!(
        matches!(
            refused,
            Err(SyncError::Log(SnapshotError::UnsupportedVersion(3)))
        ),
        "{refused:?}"
    );
    assert!(b.vol.stat("/theirs").is_err());
    assert_eq!(t.message_ids(channel.id), posted);

    t.unpin_for_test(channel.id, newer.id);
    b.log.sync_once(&b.vol, device, &cancel).await.unwrap();
    assert!(b.vol.stat("/theirs").is_ok());
    assert!(t.message_ids(channel.id).len() > posted.len());
}
