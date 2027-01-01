//! Opening a drive from the bridge: the registry, the phone's limits and node identities, over
//! the Telegram storage with the fake transport.

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;
use telefs_android_bridge::drives::{Device, DriveRecord, Registry, SyncState, storage_config};
use telefs_android_bridge::error::{BridgeError, ErrorCode};
use telefs_android_bridge::facade::Drive;
use telefs_android_bridge::ffi;
use telefs_android_bridge::runtime::Cancellation;
use telefs_core::catalog::{ROOT_ID, RemoteViewFile};
use telefs_core::crypto::{
    KdfParams, KeyStore, MemoryKeyStore, change_password, create_key, unlock_key,
};
use telefs_core::storage::RemoteStorage;
use telefs_core::volume::{DeviceResourceProfile, UploadOutcome, Volume, VolumeConfig};
use telefs_telegram::error::TgError;
use telefs_telegram::snapshot::{RemoteRouting, SnapshotStore, catalog_bytes};
use telefs_telegram::storage::{StorageConfig, SyncSendGate, TelegramStorage, encode_dialog_ref};
use telefs_telegram::sync_log::SyncLog;
use telefs_telegram::testing::FakeTransport;
use telefs_telegram::transport::{ChannelRef, ChannelRoute, Transport};
use tokio_util::sync::CancellationToken;

const GIB: u64 = 1 << 30;

fn device() -> Device {
    Device {
        total_memory_bytes: 2 * GIB,
        free_storage_bytes: 16 * GIB,
        boot_count: Some(1),
    }
}

fn registry(dir: &Path, fake: &Arc<FakeTransport>) -> Registry<FakeTransport> {
    Registry::new(dir, fake.clone(), device())
}

fn record(fake: &FakeTransport, id: &str, encrypted: bool) -> DriveRecord {
    let channel = fake.seed_channel(id, "telefs-volume:1:bridge").channel;
    DriveRecord {
        id: id.into(),
        name: format!("Drive {id}"),
        channel_id: channel.id,
        access_hash: channel.access_hash,
        encrypted,
        password_removed: false,
    }
}

fn cheap() -> KdfParams {
    KdfParams {
        memory_kib: 64,
        iterations: 1,
        parallelism: 1,
    }
}

fn code<T>(result: Result<T, BridgeError>) -> ErrorCode {
    match result {
        Ok(_) => panic!("expected an error"),
        Err(error) => error.code,
    }
}

#[test]
fn added_drives_are_kept_across_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let first = registry(dir.path(), &fake);
    assert!(first.drives().unwrap().is_empty());
    let (a, b) = (record(&fake, "aa", false), record(&fake, "bb", true));
    first.add(a.clone()).unwrap();
    first.add(b.clone()).unwrap();
    assert_eq!(code(first.add(a.clone())), ErrorCode::AlreadyExists);

    assert_eq!(registry(dir.path(), &fake).drives().unwrap(), [a, b]);
}

#[test]
fn an_id_that_is_not_a_plain_folder_name_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let registry = registry(dir.path(), &fake);
    for id in ["", "..", "a/b", "a\\b", "a:b"] {
        let refused = registry.add(record(&fake, id, false));
        assert_eq!(code(refused), ErrorCode::InvalidName, "{id:?}");
    }
    assert!(registry.drives().unwrap().is_empty());
}

#[test]
fn a_damaged_or_newer_list_is_reported_and_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let registry = registry(dir.path(), &fake);
    let file = dir.path().join("drives.json");
    for (content, expected) in [
        ("{", ErrorCode::Integrity),
        (r#"{"version":2,"drives":[]}"#, ErrorCode::UnsupportedSchema),
    ] {
        std::fs::write(&file, content).unwrap();
        assert_eq!(code(registry.drives()), expected);
        assert_eq!(code(registry.add(record(&fake, "aa", false))), expected);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), content);
    }
}

#[test]
fn an_unknown_drive_is_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    assert_eq!(
        code(registry(dir.path(), &fake).open("aa", None, &Cancellation::new())),
        ErrorCode::NotFound
    );
}

#[test]
fn drives_get_the_phone_limits_and_share_one_ram_budget_with_telegram() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let registry = registry(dir.path(), &fake);
    let expected = DeviceResourceProfile::from_snapshot(2 * GIB, 16 * GIB);
    let (first, second) = (registry.volume_config(), registry.volume_config());

    assert_eq!(first.cache_limit, expected.cache_limit);
    assert_eq!(first.staging_limit, Some(expected.staging_limit));
    assert_eq!(first.part_size, expected.part_size);
    assert_eq!(
        first.max_remote_concurrency,
        expected.max_remote_concurrency
    );
    // The upload buffer is on the disk, never only in RAM.
    assert!(!first.memory_staging);
    assert!(first.boot_id.is_some());
    let budget = first.ram_budget.as_ref().unwrap();
    assert!(Arc::ptr_eq(budget, second.ram_budget.as_ref().unwrap()));
    let storage = storage_config(&first);
    assert!(Arc::ptr_eq(
        budget,
        storage.upload_ram_budget.as_ref().unwrap()
    ));
}

#[tokio::test]
async fn an_open_drive_has_one_volume_in_the_process() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let registry = registry(dir.path(), &fake);
    registry.add(record(&fake, "aa", false)).unwrap();
    let writer = registry.open("aa", None, &Cancellation::new()).unwrap();
    let file = writer.create_file(ROOT_ID, "a").unwrap();
    let id = file.stat().unwrap().id;
    file.write_at(0, b"in ram".to_vec(), &Cancellation::new())
        .await
        .unwrap();

    // Not closed or uploaded: the bytes are only in the writer's volume.
    let reader = registry
        .open("aa", None, &Cancellation::new())
        .unwrap()
        .open(id)
        .unwrap();
    assert_eq!(
        reader.read_at(0, 100, &Cancellation::new()).await.unwrap(),
        b"in ram"
    );
    file.close().unwrap();
    reader.close().unwrap();
}

#[tokio::test]
async fn an_opened_drive_uploads_to_its_channel() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let registry = registry(dir.path(), &fake);
    registry.add(record(&fake, "aa", false)).unwrap();
    let drive = registry.open("aa", None, &Cancellation::new()).unwrap();
    let file = drive.create_file(ROOT_ID, "a").unwrap();
    file.write_at(0, vec![7; 600], &Cancellation::new())
        .await
        .unwrap();
    file.close().unwrap();

    assert!(
        drive
            .run_uploads(|| true, &Cancellation::new())
            .await
            .unwrap()
    );
    assert_eq!(drive.next_upload_due().unwrap(), None);
    assert!(fake.calls("send_document") > 0);
}

#[test]
fn an_encrypted_drive_opens_only_with_its_password() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let registry = registry(dir.path(), &fake);
    registry.add(record(&fake, "aa", true)).unwrap();
    let keys = MemoryKeyStore::new();

    assert_eq!(
        code(registry.open("aa", None, &Cancellation::new())),
        ErrorCode::KeyUnavailable
    );
    let no_key = registry.open(
        "aa",
        Some((&keys, "made-up-password")),
        &Cancellation::new(),
    );
    assert_eq!(code(no_key), ErrorCode::KeyUnavailable);
    let cheap = KdfParams {
        memory_kib: 64,
        iterations: 1,
        parallelism: 1,
    };
    create_key(&keys, "made-up-password", cheap).unwrap();
    let wrong = registry.open(
        "aa",
        Some((&keys, "another-password")),
        &Cancellation::new(),
    );
    assert_eq!(code(wrong), ErrorCode::BadPassword);

    registry
        .open(
            "aa",
            Some((&keys, "made-up-password")),
            &Cancellation::new(),
        )
        .unwrap();
    // Unlocked once, it stays so while the process lives.
    registry.open("aa", None, &Cancellation::new()).unwrap();
}

#[test]
fn a_node_uid_finds_the_node_again_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let first = registry(dir.path(), &fake);
    first.add(record(&fake, "aa", false)).unwrap();
    let drive = first.open("aa", None, &Cancellation::new()).unwrap();
    let folder = drive.mkdir(ROOT_ID, "docs").unwrap();
    let uid = drive.uid(folder.id).unwrap();
    drop((drive, first));

    let drive = registry(dir.path(), &fake)
        .open("aa", None, &Cancellation::new())
        .unwrap();
    assert_eq!(drive.by_uid(&uid).unwrap().id, folder.id);
    assert_eq!(code(drive.by_uid("no-such-uid")), ErrorCode::NotFound);
    assert_eq!(code(drive.uid(9999)), ErrorCode::NotFound);

    let exported = ffi::Drive::wrap(drive);
    assert_eq!(exported.uid(folder.id).unwrap(), uid);
    assert_eq!(exported.by_uid(uid).unwrap().name, "docs");
}

/// What another PC does: put `/docs/a.bin` into the drive's channel, in a mapped folder's own
/// channel, and publish the catalog snapshot.
async fn published_by_a_pc(dir: &Path, fake: &Arc<FakeTransport>, drive: &DriveRecord) {
    published_by_a_pc_after(dir, fake, drive, |_| {}).await;
}

/// Like [`published_by_a_pc`], with whatever else the PC did before publishing.
async fn published_by_a_pc_after(
    dir: &Path,
    fake: &Arc<FakeTransport>,
    drive: &DriveRecord,
    also: impl FnOnce(&Volume<TelegramStorage<FakeTransport>>),
) {
    let channel = ChannelRef {
        id: drive.channel_id,
        access_hash: drive.access_hash,
    };
    let storage = TelegramStorage::new(
        fake.clone(),
        channel,
        StorageConfig::default(),
        CancellationToken::new(),
    );
    let folder = ChannelRoute {
        dialog_id: 7,
        channel: fake.seed_channel("docs", "telefs-volume:1:docs").channel,
        node_id: None,
    };
    let routing = RemoteRouting {
        folder_channels: [("docs".to_string(), folder)].into(),
        known_channels: vec![folder.channel],
    };
    storage.configure_routes(&routing.folder_channels, &routing.known_channels);
    let root = dir.join("pc");
    let volume = Volume::open(&root, Arc::new(storage.clone()), VolumeConfig::default()).unwrap();
    volume.mkdir("/docs").unwrap();
    let h = volume.create("/docs/a.bin").unwrap();
    volume.write(h, 0, b"from the pc").await.unwrap();
    volume.close(h).unwrap();
    for report in volume.run_uploads(1).await.unwrap() {
        assert_eq!(report.outcome, UploadOutcome::Confirmed);
    }
    also(&volume);
    let (bytes, taken) = catalog_bytes(&volume, dir).unwrap();
    SnapshotStore::new(storage, None)
        .publish_with_routing(&bytes, taken, routing)
        .await
        .unwrap();
}

async fn read_the_pcs_file(registry: &Registry<FakeTransport>) {
    let drive = registry.open("aa", None, &Cancellation::new()).unwrap();
    let docs = drive.list_children(ROOT_ID, 0, 10).unwrap();
    assert_eq!(docs.len(), 1, "the PC's folder is missing");
    let file = drive.list_children(docs[0].id, 0, 10).unwrap().remove(0);
    let open = drive.open(file.id).unwrap();
    let read = open.read_at(0, 100, &Cancellation::new()).await.unwrap();
    assert_eq!(read, b"from the pc");
    open.close().unwrap();
}

#[tokio::test]
async fn a_copy_of_the_pcs_drive_is_kept_until_its_replacement_has_arrived() {
    let (dir, pc) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let fake = Arc::new(FakeTransport::new());
    let drive = record(&fake, "aa", false);
    published_by_a_pc(pc.path(), &fake, &drive).await;
    let first = registry(dir.path(), &fake);
    first.add(drive).unwrap();
    read_the_pcs_file(&first).await;
    drop(first);
    let backup = dir.path().join("drives/aa/vol/catalog.db.before-restore");
    std::fs::write(&backup, b"kept by an earlier recovery").unwrap();

    // The head is found, but its snapshot does not arrive.
    fake.fail_next("get_file", 100, TgError::Io("offline".into()));
    let failed = registry(dir.path(), &fake).open("aa", None, &Cancellation::new());
    assert!(failed.is_err());

    // With nothing to reach, the drive still opens as it was left.
    fake.fail_next("pinned_messages", 1, TgError::Io("offline".into()));
    read_the_pcs_file(&registry(dir.path(), &fake)).await;
    assert!(backup.exists());
}

#[tokio::test]
async fn a_drive_with_no_local_catalog_opens_with_what_the_pc_saved() {
    let (dir, pc) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let fake = Arc::new(FakeTransport::new());
    let drive = record(&fake, "aa", false);
    published_by_a_pc(pc.path(), &fake, &drive).await;
    let first = registry(dir.path(), &fake);
    first.add(drive).unwrap();
    read_the_pcs_file(&first).await;

    // The phone publishes no snapshot, so it may never delete what the PC's ones refer to.
    let catalog = rusqlite::Connection::open(dir.path().join("drives/aa/vol/catalog.db")).unwrap();
    let floor: i64 = catalog
        .query_row(
            "SELECT value FROM meta WHERE key = 'snapshot_floor_ms'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(floor, 0);
    drop((catalog, first));

    // The folder's channel is still known after a restart.
    read_the_pcs_file(&registry(dir.path(), &fake)).await;
}

/// A power loss can keep the name of a catalog and lose its contents.
#[tokio::test]
async fn an_empty_catalog_file_is_restored_from_the_channel() {
    let (dir, pc) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let fake = Arc::new(FakeTransport::new());
    let drive = record(&fake, "aa", false);
    published_by_a_pc(pc.path(), &fake, &drive).await;
    let registry = registry(dir.path(), &fake);
    registry.add(drive).unwrap();
    let root = dir.path().join("drives").join("aa").join("vol");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("catalog.db"), b"").unwrap();

    read_the_pcs_file(&registry).await;
}

#[tokio::test]
async fn an_empty_catalog_next_to_cache_data_is_restored_without_losing_the_cache() {
    let (dir, pc) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let fake = Arc::new(FakeTransport::new());
    let drive = record(&fake, "aa", false);
    published_by_a_pc(pc.path(), &fake, &drive).await;
    let registry = registry(dir.path(), &fake);
    registry.add(drive).unwrap();
    let root = dir.path().join("drives/aa/vol");
    let cache = root.join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::create_dir_all(root.join("cache.before-restore")).unwrap();
    std::fs::write(
        root.join("cache.before-restore").join("earlier.dat"),
        b"earlier cache bytes",
    )
    .unwrap();
    std::fs::write(root.join("catalog.db"), b"").unwrap();
    std::fs::write(cache.join("0000000000000099.dat"), b"unconfirmed bytes").unwrap();

    read_the_pcs_file(&registry).await;

    assert_eq!(
        std::fs::read(root.join("cache.before-restore").join("earlier.dat")).unwrap(),
        b"earlier cache bytes"
    );
    assert_eq!(
        std::fs::read(
            root.join("cache.before-restore.1")
                .join("0000000000000099.dat")
        )
        .unwrap(),
        b"unconfirmed bytes"
    );
}

#[tokio::test]
async fn an_empty_catalog_next_to_sqlite_sidecars_is_restored_without_losing_them() {
    let (dir, pc) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let fake = Arc::new(FakeTransport::new());
    let drive = record(&fake, "aa", false);
    published_by_a_pc(pc.path(), &fake, &drive).await;
    let registry = registry(dir.path(), &fake);
    registry.add(drive).unwrap();
    let root = dir.path().join("drives/aa/vol");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("catalog.db"), b"").unwrap();
    std::fs::write(
        root.join("catalog.db-wal.before-restore"),
        b"earlier WAL data",
    )
    .unwrap();
    for suffix in ["-wal", "-shm", "-journal"] {
        std::fs::write(
            root.join(format!("catalog.db{suffix}")),
            format!("recoverable {suffix} data"),
        )
        .unwrap();
    }

    read_the_pcs_file(&registry).await;

    assert_eq!(
        std::fs::read(root.join("catalog.db.before-restore")).unwrap(),
        b""
    );
    assert_eq!(
        std::fs::read(root.join("catalog.db-wal.before-restore")).unwrap(),
        b"earlier WAL data"
    );
    assert_eq!(
        std::fs::read(root.join("catalog.db-wal.before-restore.1")).unwrap(),
        b"recoverable -wal data"
    );
    for suffix in ["-wal", "-shm", "-journal"] {
        if suffix == "-wal" {
            continue;
        }
        assert_eq!(
            std::fs::read(root.join(format!("catalog.db{suffix}.before-restore"))).unwrap(),
            format!("recoverable {suffix} data").as_bytes()
        );
    }
}

#[tokio::test]
async fn a_drive_is_refused_until_its_catalog_is_recovered() {
    let (dir, pc) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let fake = Arc::new(FakeTransport::new());
    let drive = record(&fake, "aa", false);
    published_by_a_pc(pc.path(), &fake, &drive).await;
    let registry = registry(dir.path(), &fake);
    registry.add(drive).unwrap();

    fake.fail_next("pinned_messages", 1, TgError::Io("offline".into()));
    assert!(
        registry.open("aa", None, &Cancellation::new()).is_err(),
        "opened empty"
    );
    assert!(!dir.path().join("drives/aa/vol/catalog.db").exists());
    read_the_pcs_file(&registry).await;
}

#[test]
fn leftovers_without_a_catalog_are_kept_and_the_drive_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let registry = registry(dir.path(), &fake);
    registry.add(record(&fake, "aa", false)).unwrap();
    let vol = dir.path().join("drives/aa/vol");
    std::fs::create_dir_all(&vol).unwrap();
    std::fs::write(vol.join("catalog.db-wal"), b"left over").unwrap();

    assert_eq!(
        code(registry.open("aa", None, &Cancellation::new())),
        ErrorCode::Integrity
    );
    assert!(!vol.join("catalog.db").exists());
    assert_eq!(
        std::fs::read(vol.join("catalog.db-wal")).unwrap(),
        b"left over"
    );
}

type Opened = Result<(), ErrorCode>;

/// Run a blocking registry call aside, so that one that never returns fails the test instead of
/// hanging it.
fn aside<R: Send + 'static>(call: impl FnOnce() -> R + Send + 'static) -> Receiver<R> {
    let (done, result) = channel();
    std::thread::spawn(move || done.send(call()));
    result
}

fn open_aside(
    registry: &Arc<Registry<FakeTransport>>,
    id: &'static str,
    cancel: &Cancellation,
) -> Receiver<Opened> {
    let (registry, cancel) = (registry.clone(), cancel.clone());
    aside(move || {
        registry
            .open(id, None, &cancel)
            .map(|_| ())
            .map_err(|error| error.code)
    })
}

/// Only reached when the call is stuck behind the closed gate.
fn answer<R>(result: &Receiver<R>) -> Option<R> {
    result.recv_timeout(Duration::from_secs(20)).ok()
}

/// A registry with drive "aa", and drive "bb" held inside its first restore.
fn restoring_bb(
    dir: &Path,
    fake: &Arc<FakeTransport>,
    cancel: &Cancellation,
) -> (Arc<Registry<FakeTransport>>, Receiver<Opened>) {
    let registry = Arc::new(registry(dir, fake));
    registry.add(record(fake, "aa", false)).unwrap();
    registry.add(record(fake, "bb", false)).unwrap();
    registry.open("aa", None, &Cancellation::new()).unwrap();
    fake.close_gate("pinned_messages");
    let second = open_aside(&registry, "bb", cancel);
    while fake.in_flight("pinned_messages") == 0 {
        std::thread::yield_now();
    }
    (registry, second)
}

#[test]
fn a_slow_restore_does_not_block_the_other_drives() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let (registry, slow) = restoring_bb(dir.path(), &fake, &Cancellation::new());

    let other = answer(&open_aside(&registry, "aa", &Cancellation::new()));
    let (list, third) = (registry.clone(), record(&fake, "cc", false));
    let added = answer(&aside(move || list.add(third).map_err(|error| error.code)));
    fake.open_gate("pinned_messages");

    assert_eq!(
        other,
        Some(Ok(())),
        "an open drive waited for another's restore"
    );
    assert_eq!(added, Some(Ok(())), "add waited for a restore");
    assert_eq!(answer(&slow), Some(Ok(())));
}

#[test]
fn a_restore_can_be_cancelled_and_tried_again() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let cancel = Cancellation::new();
    let (registry, slow) = restoring_bb(dir.path(), &fake, &cancel);

    cancel.cancel();
    let cancelled = answer(&slow);
    fake.open_gate("pinned_messages");

    assert_eq!(cancelled, Some(Err(ErrorCode::Cancelled)));
    assert!(!dir.path().join("drives/bb/vol/catalog.db").exists());
    registry.open("bb", None, &Cancellation::new()).unwrap();
}

#[test]
fn a_second_open_of_a_restoring_drive_waits_and_can_give_up() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let (registry, first) = restoring_bb(dir.path(), &fake, &Cancellation::new());
    let asked = fake.calls("pinned_messages");

    let cancel = Cancellation::new();
    let second = open_aside(&registry, "bb", &cancel);
    cancel.cancel();
    let gave_up = answer(&second);
    let third = open_aside(&registry, "bb", &Cancellation::new());
    fake.open_gate("pinned_messages");

    assert_eq!(gave_up, Some(Err(ErrorCode::Cancelled)));
    assert_eq!(answer(&first), Some(Ok(())));
    assert_eq!(answer(&third), Some(Ok(())));
    assert_eq!(fake.calls("pinned_messages"), asked, "restored twice");
}

#[tokio::test]
async fn leftovers_of_an_interrupted_restore_are_cleared_before_the_next() {
    let (dir, pc) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let fake = Arc::new(FakeTransport::new());
    let drive = record(&fake, "aa", false);
    published_by_a_pc(pc.path(), &fake, &drive).await;
    let registry = registry(dir.path(), &fake);
    registry.add(drive).unwrap();
    let folder = dir.path().join("drives/aa");
    std::fs::create_dir_all(&folder).unwrap();
    let names = ["", "-wal", "-shm", "-journal"].map(|end| format!("catalog.restore.db{end}"));
    for name in &names {
        std::fs::write(folder.join(name), b"cut short").unwrap();
    }

    read_the_pcs_file(&registry).await;
    for name in &names {
        assert!(!folder.join(name).exists(), "{name} was left behind");
    }
}

#[tokio::test]
async fn a_file_the_pc_imported_from_a_chat_is_read_on_the_phone() {
    let (dir, pc) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let fake = Arc::new(FakeTransport::new());
    let drive = record(&fake, "aa", false);
    let chat = fake.seed_group("Shared files").id;
    let (message, size) = fake.seed_document(chat, "notes.txt", b"from a chat".to_vec());
    published_by_a_pc_after(pc.path(), &fake, &drive, |volume| {
        let file = RemoteViewFile {
            path: "notes.txt".into(),
            size,
            remote: encode_dialog_ref(chat, message),
        };
        volume
            .replace_readonly_remote_tree("/chat", &[], &[file])
            .unwrap();
    })
    .await;
    let registry = registry(dir.path(), &fake);
    registry.add(drive).unwrap();
    let drive = registry.open("aa", None, &Cancellation::new()).unwrap();

    let find = |parent, name: &str| {
        let children = drive.list_children(parent, 0, 10).unwrap();
        children.into_iter().find(|node| node.name == name).unwrap()
    };
    let file = drive
        .open(find(find(ROOT_ID, "chat").id, "notes.txt").id)
        .unwrap();
    let read = file.read_at(0, 100, &Cancellation::new()).await;
    assert_eq!(read.unwrap(), b"from a chat");
    file.close().unwrap();
}

/// What an encrypted drive of another PC leaves in its channel: a file and a snapshot that
/// carries the password-wrapped key. Returns that wrapped key.
async fn published_by_an_encrypted_pc(
    dir: &Path,
    fake: &Arc<FakeTransport>,
    drive: &DriveRecord,
) -> Vec<u8> {
    let keys = MemoryKeyStore::new();
    let cheap = KdfParams {
        memory_kib: 64,
        iterations: 1,
        parallelism: 1,
    };
    let key = create_key(&keys, "made-up-password", cheap).unwrap();
    let envelope = keys.load().unwrap().unwrap();
    let channel = ChannelRef {
        id: drive.channel_id,
        access_hash: drive.access_hash,
    };
    let storage = TelegramStorage::new(
        fake.clone(),
        channel,
        StorageConfig::default(),
        CancellationToken::new(),
    );
    let volume = Volume::open_encrypted(
        &dir.join("pc"),
        Arc::new(storage.clone()),
        VolumeConfig::default(),
        &key,
    )
    .unwrap();
    let h = volume.create("/secret.bin").unwrap();
    volume.write(h, 0, b"from the pc").await.unwrap();
    volume.close(h).unwrap();
    for report in volume.run_uploads(1).await.unwrap() {
        assert_eq!(report.outcome, UploadOutcome::Confirmed);
    }
    let (bytes, taken) = catalog_bytes(&volume, dir).unwrap();
    SnapshotStore::new(storage, Some(key))
        .with_key_envelope(Some(envelope.clone()))
        .publish(&bytes, taken)
        .await
        .unwrap();
    envelope
}

#[tokio::test]
async fn an_encrypted_drive_from_a_pc_opens_on_a_new_phone_with_its_password() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let registry = registry(&dir.path().join("phone"), &fake);
    let drive = record(&fake, "aa", true);
    registry.add(drive.clone()).unwrap();
    let envelope = published_by_an_encrypted_pc(dir.path(), &fake, &drive).await;
    let keys = MemoryKeyStore::new();

    let wrong = registry.open(
        "aa",
        Some((&keys, "another-password")),
        &Cancellation::new(),
    );
    assert_eq!(code(wrong), ErrorCode::BadPassword);
    assert_eq!(keys.load().unwrap(), None, "a wrong password saves nothing");

    let opened = registry
        .open(
            "aa",
            Some((&keys, "made-up-password")),
            &Cancellation::new(),
        )
        .unwrap();
    let files = opened.list_children(ROOT_ID, 0, 10).unwrap();
    assert_eq!(files[0].name, "secret.bin");
    assert_eq!(keys.load().unwrap(), Some(envelope));
}

#[tokio::test]
async fn the_phone_finds_the_accounts_drives_and_no_other_channel() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let registry = registry(dir.path(), &fake);
    registry.add(record(&fake, "aa", false)).unwrap();
    let new = fake
        .seed_channel("Photos", "telefs-volume:1:abc123")
        .channel;
    let newer = fake
        .seed_channel("Later", "telefs-volume:99:def456")
        .channel;
    fake.seed_channel("News", "not a drive");

    let found = registry.discover(&Cancellation::new()).unwrap();

    let summary: Vec<_> = found
        .iter()
        .map(|d| (d.name.as_str(), d.supported, d.added))
        .collect();
    assert_eq!(
        summary,
        [
            ("aa", true, true),
            ("Photos", true, false),
            ("Later", false, false),
        ]
    );
    assert_eq!(found[1].channel_id, new.id);
    assert_eq!(found[2].channel_id, newer.id);
}

#[tokio::test]
async fn a_found_drive_is_adopted_with_what_its_snapshot_says() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let registry = registry(&dir.path().join("phone"), &fake);
    let channel = fake
        .seed_channel("Photos", "telefs-volume:1:abc123")
        .channel;
    let drive = DriveRecord {
        id: "abc123".into(),
        name: "Photos".into(),
        channel_id: channel.id,
        access_hash: channel.access_hash,
        encrypted: true,
        password_removed: false,
    };
    let cancel = Cancellation::new();

    // Nothing published yet: opening it would keep an empty catalog for good.
    let early = registry.adopt(channel.id, &cancel);
    assert_eq!(code(early), ErrorCode::NotFound);
    assert!(registry.drives().unwrap().is_empty());

    published_by_an_encrypted_pc(dir.path(), &fake, &drive).await;
    assert_eq!(registry.adopt(channel.id, &cancel).unwrap(), drive);
    assert_eq!(registry.drives().unwrap(), [drive]);
    let again = registry.adopt(channel.id, &cancel);
    assert_eq!(code(again), ErrorCode::AlreadyExists);
}

#[test]
fn a_channel_that_is_not_a_readable_drive_is_not_adopted() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let registry = registry(dir.path(), &fake);
    let news = fake.seed_channel("News", "not a drive").channel;
    let newer = fake
        .seed_channel("Later", "telefs-volume:99:def456")
        .channel;
    let cancel = Cancellation::new();

    assert_eq!(code(registry.adopt(news.id, &cancel)), ErrorCode::NotFound);
    let refused = registry.adopt(newer.id, &cancel);
    assert_eq!(code(refused), ErrorCode::UnsupportedSchema);
    assert!(registry.drives().unwrap().is_empty());
}

#[tokio::test]
async fn a_new_drive_is_made_in_the_account_listed_and_opens_empty() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let registry = registry(dir.path(), &fake);
    let record = registry
        .create("  Meu drive ", &Cancellation::new())
        .unwrap();

    assert_eq!(record.name, "Meu drive");
    assert!(!record.encrypted);
    assert_eq!(registry.drives().unwrap(), std::slice::from_ref(&record));
    let found = registry.discover(&Cancellation::new()).unwrap();
    assert_eq!(found.len(), 1);
    assert!(found[0].added && found[0].channel_id == record.channel_id);
    let drive = registry
        .open(&record.id, None, &Cancellation::new())
        .unwrap();
    let root = drive.list_children(ROOT_ID, 0, 10).unwrap();
    assert!(root.is_empty());
}

#[tokio::test]
async fn encryption_is_turned_on_and_the_password_changed_from_the_phone() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let phone = registry(&dir.path().join("a"), &fake);
    let cancel = Cancellation::new();
    let record = phone.create("Secret", &cancel).unwrap();
    let keys = MemoryKeyStore::new();

    let short = phone.enable_encryption(&record.id, &keys, "abc", &cancel);
    assert_eq!(code(short), ErrorCode::BadPassword);
    phone
        .enable_encryption(&record.id, &keys, "first-password", &cancel)
        .unwrap();
    assert!(phone.drives().unwrap()[0].encrypted);

    // Another phone finds it encrypted and opens it with the password alone.
    let other = registry(&dir.path().join("b"), &fake);
    assert!(other.adopt(record.channel_id, &cancel).unwrap().encrypted);
    other
        .open(
            &record.id,
            Some((&MemoryKeyStore::new(), "first-password")),
            &cancel,
        )
        .unwrap();

    let wrong = phone.change_password(
        &record.id,
        &keys,
        "not-it-at-all",
        "second-password",
        &cancel,
    );
    assert_eq!(code(wrong), ErrorCode::BadPassword);
    phone
        .change_password(
            &record.id,
            &keys,
            "first-password",
            "second-password",
            &cancel,
        )
        .unwrap();

    let third = registry(&dir.path().join("c"), &fake);
    third.adopt(record.channel_id, &cancel).unwrap();
    let old = third.open(
        &record.id,
        Some((&MemoryKeyStore::new(), "first-password")),
        &cancel,
    );
    assert_eq!(code(old), ErrorCode::BadPassword);
    third
        .open(
            &record.id,
            Some((&MemoryKeyStore::new(), "second-password")),
            &cancel,
        )
        .unwrap();
}

/// The new key is in use once it is wrapped: a publish that fails after that is sent by the next
/// sync, and must not read as "nothing changed".
#[tokio::test]
async fn a_password_that_took_effect_is_not_reported_as_failed() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let phone = registry(&dir.path().join("a"), &fake);
    let cancel = Cancellation::new();
    let record = phone.create("Secret", &cancel).unwrap();
    let keys = MemoryKeyStore::new();
    let refused = || TgError::rpc(400, "MEDIA_INVALID", None);

    fake.fail_next("send_document", 1, refused());
    phone
        .enable_encryption(&record.id, &keys, "first-password", &cancel)
        .unwrap();
    assert!(phone.drives().unwrap()[0].encrypted);

    fake.fail_next("send_document", 1, refused());
    phone
        .change_password(
            &record.id,
            &keys,
            "first-password",
            "second-password",
            &cancel,
        )
        .unwrap();

    phone.sync(&record.id, &cancel).unwrap();
    let other = registry(&dir.path().join("b"), &fake);
    other.adopt(record.channel_id, &cancel).unwrap();
    other
        .open(
            &record.id,
            Some((&MemoryKeyStore::new(), "second-password")),
            &cancel,
        )
        .unwrap();
}

/// The app was killed after the new key was saved and before the channel got it.
#[tokio::test]
async fn a_password_change_cut_off_halfway_reaches_the_channel_at_the_next_sync() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let phone = registry(&dir.path().join("a"), &fake);
    let cancel = Cancellation::new();
    let record = phone.create("Secret", &cancel).unwrap();
    let keys = MemoryKeyStore::new();
    phone
        .enable_encryption(&record.id, &keys, "first-password", &cancel)
        .unwrap();
    change_password(&keys, "first-password", "second-password", cheap()).unwrap();
    drop(phone);

    let phone = registry(&dir.path().join("a"), &fake);
    phone
        .open(&record.id, Some((&keys, "second-password")), &cancel)
        .unwrap();
    assert_eq!(
        phone.sync(&record.id, &cancel).unwrap(),
        SyncState::UpToDate
    );

    let other = registry(&dir.path().join("b"), &fake);
    other.adopt(record.channel_id, &cancel).unwrap();
    other
        .open(
            &record.id,
            Some((&MemoryKeyStore::new(), "second-password")),
            &cancel,
        )
        .unwrap();
}

#[tokio::test]
async fn a_password_changed_on_the_pc_opens_the_drive_on_a_phone_that_had_the_old_one() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let drive = record(&fake, "aa", true);
    let envelope = published_by_an_encrypted_pc(dir.path(), &fake, &drive).await;
    let keys = MemoryKeyStore::new();
    let cancel = Cancellation::new();
    let phone = registry(&dir.path().join("phone"), &fake);
    phone.add(drive.clone()).unwrap();
    phone
        .open("aa", Some((&keys, "made-up-password")), &cancel)
        .unwrap();
    drop(phone);

    // The PC wraps the same key under a new password and publishes it.
    let pc = MemoryKeyStore::new();
    pc.save(&envelope).unwrap();
    change_password(&pc, "made-up-password", "newer-password", cheap()).unwrap();
    let newer = pc.load().unwrap().unwrap();
    let key = unlock_key(&pc, "newer-password").unwrap();
    let channel = ChannelRef {
        id: drive.channel_id,
        access_hash: drive.access_hash,
    };
    let storage = TelegramStorage::new(
        fake.clone(),
        channel,
        StorageConfig::default(),
        CancellationToken::new(),
    );
    let volume = Volume::open_encrypted(
        &dir.path().join("pc"),
        Arc::new(storage.clone()),
        VolumeConfig::default(),
        &key,
    )
    .unwrap();
    let (bytes, taken) = catalog_bytes(&volume, dir.path()).unwrap();
    SnapshotStore::new(storage, Some(key))
        .with_key_envelope(Some(newer.clone()))
        .publish(&bytes, taken)
        .await
        .unwrap();

    let phone = registry(&dir.path().join("phone"), &fake);
    let wrong = phone.open("aa", Some((&keys, "another-password")), &cancel);
    assert_eq!(code(wrong), ErrorCode::BadPassword);
    assert_eq!(keys.load().unwrap(), Some(envelope));
    phone
        .open("aa", Some((&keys, "newer-password")), &cancel)
        .unwrap();
    assert_eq!(keys.load().unwrap(), Some(newer));
}

#[test]
fn a_drive_without_a_name_is_not_made() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let registry = registry(dir.path(), &fake);
    let refused = registry.create("   ", &Cancellation::new());
    assert_eq!(code(refused), ErrorCode::InvalidName);
    assert!(registry.discover(&Cancellation::new()).unwrap().is_empty());
}

/// A PC on the same channel: the desktop's own volume, change log and snapshots.
struct Pc {
    drive: telefs_android_bridge::facade::Drive<TelegramStorage<FakeTransport>>,
    volume: Volume<TelegramStorage<FakeTransport>>,
    storage: TelegramStorage<FakeTransport>,
    dir: tempfile::TempDir,
}

impl Pc {
    fn new(fake: &Arc<FakeTransport>, record: &DriveRecord) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let channel = ChannelRef {
            id: record.channel_id,
            access_hash: record.access_hash,
        };
        let storage = TelegramStorage::new(
            fake.clone(),
            channel,
            StorageConfig::default(),
            CancellationToken::new(),
        );
        let volume = Volume::open(
            &dir.path().join("vol"),
            Arc::new(storage.clone()),
            VolumeConfig::default(),
        )
        .unwrap();
        Self {
            drive: telefs_android_bridge::facade::Drive::new(volume.clone()),
            volume,
            storage,
            dir,
        }
    }

    async fn write(&self, name: &str) {
        let file = self.drive.create_file(ROOT_ID, name).unwrap();
        file.write_at(0, b"from the PC".to_vec(), &Cancellation::new())
            .await
            .unwrap();
        file.close().unwrap();
        self.drive
            .run_uploads(|| true, &Cancellation::new())
            .await
            .unwrap();
    }

    async fn sync(&self) {
        SyncLog::new(self.storage.clone(), None, SyncSendGate::new(true))
            .sync_once(
                &self.volume,
                || Some("PC".to_owned()),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
    }

    async fn publish(&self, synced: bool) {
        let (bytes, taken) = catalog_bytes(&self.volume, self.dir.path()).unwrap();
        let position = synced.then(|| self.volume.sync_seen_position().unwrap());
        SnapshotStore::new(self.storage.clone(), None)
            .with_sync_position(position)
            .publish(&bytes, taken)
            .await
            .unwrap();
    }

    async fn head(&self) -> i32 {
        let store = SnapshotStore::new(self.storage.clone(), None);
        store.latest().await.unwrap().unwrap().0
    }

    fn names(&self) -> Vec<String> {
        names(&self.drive)
    }
}

fn names(
    drive: &telefs_android_bridge::facade::Drive<TelegramStorage<FakeTransport>>,
) -> Vec<String> {
    let children = drive.list_children(ROOT_ID, 0, 100).unwrap();
    children.into_iter().map(|node| node.name).collect()
}

async fn put(
    drive: &telefs_android_bridge::facade::Drive<TelegramStorage<FakeTransport>>,
    name: &str,
) {
    let file = drive.create_file(ROOT_ID, name).unwrap();
    file.write_at(0, b"from the phone".to_vec(), &Cancellation::new())
        .await
        .unwrap();
    file.close().unwrap();
    drive
        .run_uploads(|| true, &Cancellation::new())
        .await
        .unwrap();
}

/// Writes a file and leaves it queued.
async fn queue(drive: &Drive<TelegramStorage<FakeTransport>>, name: &str) {
    let file = drive.create_file(ROOT_ID, name).unwrap();
    file.write_at(0, b"from the phone".to_vec(), &Cancellation::new())
        .await
        .unwrap();
    file.close().unwrap();
}

/// As the phone's upload loop does: passes until nothing is left or one is refused. Only then does
/// a background backup go on to the next drive.
async fn send_as_the_phone_does(drive: &Drive<TelegramStorage<FakeTransport>>) {
    for _ in 0..3 {
        let Some(due) = drive.next_upload_due().unwrap() else {
            return;
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        assert!(due <= now, "the phone would sit waiting on this drive");
        if !drive
            .run_uploads(|| true, &Cancellation::new())
            .await
            .unwrap()
        {
            return;
        }
    }
    panic!("the phone never leaves this drive");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_held_drive_does_not_keep_the_next_one_from_being_backed_up() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let (held, next) = (record(&fake, "aa", false), record(&fake, "bb", false));
    let phone = registry(dir.path(), &fake);
    phone.add(held.clone()).unwrap();
    phone.add(next.clone()).unwrap();
    let cancel = Cancellation::new();
    let first = phone.open("aa", None, &cancel).unwrap();
    queue(&first, "a.jpg").await;
    pin_newer(&fake, &held).await;
    assert_eq!(
        code(phone.sync("aa", &cancel)),
        ErrorCode::UnsupportedSchema
    );
    let before = fake.message_ids(held.channel_id);

    send_as_the_phone_does(&first).await;
    let second = phone.open("bb", None, &cancel).unwrap();
    queue(&second, "b.jpg").await;
    send_as_the_phone_does(&second).await;

    assert_eq!(second.next_upload_due().unwrap(), None);
    assert!(!fake.message_ids(next.channel_id).is_empty());
    assert_eq!(fake.message_ids(held.channel_id), before);
    assert!(first.next_upload_due().unwrap().is_some(), "still queued");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_phone_uploads_is_found_after_a_reinstall() {
    let fake = Arc::new(FakeTransport::new());
    let none = Cancellation::new();
    let first = tempfile::tempdir().unwrap();
    let phone = registry(first.path(), &fake);
    let made = phone.create("Phone", &none).unwrap();
    let drive = phone.open(&made.id, None, &none).unwrap();
    put(&drive, "a.jpg").await;
    assert_eq!(phone.sync(&made.id, &none).unwrap(), SyncState::UpToDate);
    put(&drive, "b.jpg").await;
    assert_eq!(phone.sync(&made.id, &none).unwrap(), SyncState::UpToDate);

    let second = tempfile::tempdir().unwrap();
    let again = registry(second.path(), &fake);
    again.adopt(made.channel_id, &none).unwrap();
    let drive = again.open(&made.id, None, &none).unwrap();
    assert_eq!(names(&drive), ["a.jpg", "b.jpg"]);

    // The reinstalled phone has not posted the head, and still gets its files to the next one.
    put(&drive, "c.jpg").await;
    assert_eq!(again.sync(&made.id, &none).unwrap(), SyncState::UpToDate);
    let third = tempfile::tempdir().unwrap();
    let last = registry(third.path(), &fake);
    last.adopt(made.channel_id, &none).unwrap();
    let drive = last.open(&made.id, None, &none).unwrap();
    last.sync(&made.id, &none).unwrap();
    assert_eq!(names(&drive), ["a.jpg", "b.jpg", "c.jpg"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pc_drive_without_sync_is_only_read_and_its_head_is_left_alone() {
    let fake = Arc::new(FakeTransport::new());
    let none = Cancellation::new();
    let dir = tempfile::tempdir().unwrap();
    let phone = registry(dir.path(), &fake);
    let shared = record(&fake, "aa", false);
    let pc = Pc::new(&fake, &shared);
    pc.write("pc.txt").await;
    pc.publish(false).await;
    phone.add(shared.clone()).unwrap();
    let head = pc.head().await;

    let drive = phone.open("aa", None, &none).unwrap();
    assert_eq!(names(&drive), ["pc.txt"]);
    assert_eq!(code(drive.create_file(ROOT_ID, "x")), ErrorCode::ReadOnly);
    assert_eq!(code(drive.mkdir(ROOT_ID, "x")), ErrorCode::ReadOnly);
    let id = drive.list_children(ROOT_ID, 0, 1).unwrap()[0].id;
    assert_eq!(code(drive.delete(id)), ErrorCode::ReadOnly);
    assert_eq!(phone.sync("aa", &none).unwrap(), SyncState::ReadOnly);
    assert_eq!(pc.head().await, head);

    // The next start reads what the PC published since.
    pc.write("later.txt").await;
    pc.publish(false).await;
    // The first process has ended: nothing holds its catalog.
    drop(drive);
    drop(phone);
    let restarted = registry(dir.path(), &fake);
    let drive = restarted.open("aa", None, &none).unwrap();
    assert_eq!(names(&drive), ["later.txt", "pc.txt"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pc_in_sync_gets_the_phones_files_and_keeps_its_head() {
    let fake = Arc::new(FakeTransport::new());
    let none = Cancellation::new();
    let dir = tempfile::tempdir().unwrap();
    let phone = registry(dir.path(), &fake);
    let shared = record(&fake, "aa", false);
    let pc = Pc::new(&fake, &shared);
    pc.write("pc.txt").await;
    pc.sync().await;
    pc.publish(true).await;
    phone.add(shared.clone()).unwrap();
    let head = pc.head().await;

    let drive = phone.open("aa", None, &none).unwrap();
    put(&drive, "phone.jpg").await;
    pc.write("second.txt").await;
    pc.sync().await;
    assert_eq!(phone.sync("aa", &none).unwrap(), SyncState::UpToDate);
    pc.sync().await;

    assert_eq!(names(&drive), ["pc.txt", "phone.jpg", "second.txt"]);
    assert_eq!(pc.names(), ["pc.txt", "phone.jpg", "second.txt"]);
    assert_eq!(pc.head().await, head);
}

#[tokio::test(flavor = "multi_thread")]
async fn once_a_pc_publishes_a_phone_drive_the_phone_stops() {
    let fake = Arc::new(FakeTransport::new());
    let none = Cancellation::new();
    let dir = tempfile::tempdir().unwrap();
    let phone = registry(dir.path(), &fake);
    let made = phone.create("Phone", &none).unwrap();
    let drive = phone.open(&made.id, None, &none).unwrap();
    let pc = Pc::new(&fake, &made);
    pc.write("pc.txt").await;
    pc.publish(false).await;
    let head = pc.head().await;

    put(&drive, "mine.jpg").await;
    assert_eq!(phone.sync(&made.id, &none).unwrap(), SyncState::ReadOnly);
    assert_eq!(pc.head().await, head);
    assert_eq!(names(&drive), ["mine.jpg"]);
}

#[test]
fn a_file_that_fits_in_half_the_free_space_fits_in_the_upload_buffer() {
    let dir = tempfile::tempdir().unwrap();
    let registry = registry(dir.path(), &Arc::new(FakeTransport::new()));
    // The test's device has 16 GiB free.
    let limit = registry.drive_config().staging_limit.unwrap();
    assert!(limit >= (16 << 30) / 2, "{limit}");
}

#[test]
fn forgetting_the_list_keeps_what_is_on_the_phone() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let registry = registry(dir.path(), &fake);
    let made = registry.create("Phone", &Cancellation::new()).unwrap();
    registry.forget().unwrap();
    registry.forget().unwrap();
    assert!(registry.drives().unwrap().is_empty());
    assert!(dir.path().join("drives").join(&made.id).exists());
    registry
        .adopt(made.channel_id, &Cancellation::new())
        .unwrap();
    assert_eq!(registry.drives().unwrap()[0].id, made.id);
}

#[test]
fn a_drive_left_open_is_not_reachable_once_the_list_is_forgotten() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let first = registry(dir.path(), &fake);
    let made = first.create("Theirs", &Cancellation::new()).unwrap();
    first.open(&made.id, None, &Cancellation::new()).unwrap();
    first.forget().unwrap();

    let same = first.open(&made.id, None, &Cancellation::new());
    assert_eq!(code(same), ErrorCode::NotFound);
    // Nor in the next process.
    let next = registry(dir.path(), &fake);
    let restarted = next.open(&made.id, None, &Cancellation::new());
    assert_eq!(code(restarted), ErrorCode::NotFound);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_encrypted_drive_with_no_head_gets_one_encrypted_as_the_pc_does() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let none = Cancellation::new();
    let drive = record(&fake, "aa", true);
    let envelope = published_by_an_encrypted_pc(dir.path(), &fake, &drive).await;
    let phone = registry(&dir.path().join("phone"), &fake);
    phone.add(drive.clone()).unwrap();
    // The phone has unlocked this drive before, and the channel has lost its head since.
    for id in fake.message_ids(drive.channel_id) {
        fake.unpin_for_test(drive.channel_id, id);
    }
    let keys = MemoryKeyStore::new();
    keys.save(&envelope).unwrap();
    let unlock = Some((&keys as &dyn KeyStore, "made-up-password"));
    let opened = phone.open("aa", unlock, &none).unwrap();

    put(&opened, "phone.txt").await;
    assert_eq!(phone.sync("aa", &none).unwrap(), SyncState::UpToDate);

    let channel = ChannelRef {
        id: drive.channel_id,
        access_hash: drive.access_hash,
    };
    let storage = TelegramStorage::new(
        fake.clone(),
        channel,
        StorageConfig::default(),
        CancellationToken::new(),
    );
    let latest = SnapshotStore::new(storage, None).latest().await.unwrap();
    let (_, head) = latest.expect("a head");
    assert!(head.encrypted);
    assert_eq!(head.key_envelope, Some(envelope));

    let next = registry(&dir.path().join("next"), &fake);
    next.add(drive).unwrap();
    let keys = MemoryKeyStore::new();
    let unlock = Some((&keys as &dyn KeyStore, "made-up-password"));
    let again = next.open("aa", unlock, &none).unwrap();
    assert_eq!(names(&again), ["phone.txt"]);
}

#[test]
fn a_drive_is_renamed_here_and_in_its_channel() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let registry = registry(dir.path(), &fake);
    registry.add(record(&fake, "aa", false)).unwrap();
    let cancel = Cancellation::new();

    registry.rename("aa", "  Photos ", &cancel).unwrap();

    assert_eq!(registry.drives().unwrap()[0].name, "Photos");
    assert_eq!(registry.discover(&cancel).unwrap()[0].name, "Photos");
    let blank = registry.rename("aa", " ", &cancel);
    assert_eq!(code(blank), ErrorCode::InvalidName);
    let missing = registry.rename("zz", "Music", &cancel);
    assert_eq!(code(missing), ErrorCode::NotFound);
}

const MIB: u64 = 1 << 20;

/// Writes a file of `len` bytes and sends it; returns its id.
async fn send(drive: &Drive<TelegramStorage<FakeTransport>>, name: &str, len: u64) -> u64 {
    let file = drive.create_file(ROOT_ID, name).unwrap();
    let id = file.stat().unwrap().id;
    file.write_at(0, vec![7; len as usize], &Cancellation::new())
        .await
        .unwrap();
    file.close().unwrap();
    let sent = drive.run_uploads(|| true, &Cancellation::new()).await;
    assert!(sent.unwrap());
    id
}

#[tokio::test]
async fn what_is_sent_is_checked_until_the_check_is_switched_off() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let registry = registry(dir.path(), &fake);
    registry.add(record(&fake, "aa", false)).unwrap();
    let drive = registry.open("aa", None, &Cancellation::new()).unwrap();

    send(&drive, "checked", 600).await;
    let downloads = fake.calls("get_file");
    assert!(downloads > 0, "read back by default");

    // An open drive heeds the switch at once.
    registry.set_verify_uploads(false);
    send(&drive, "unchecked", 700).await;
    assert_eq!(fake.calls("get_file"), downloads);

    registry.set_verify_uploads(true);
    send(&drive, "checked again", 800).await;
    assert!(fake.calls("get_file") > downloads);
}

#[tokio::test]
async fn the_read_cache_is_held_to_the_chosen_size_and_can_be_cleared() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let registry = registry(dir.path(), &fake);
    registry.add(record(&fake, "aa", false)).unwrap();
    let drive = registry.open("aa", None, &Cancellation::new()).unwrap();
    let mut ids = Vec::new();
    for name in ["a", "b", "c"] {
        ids.push(send(&drive, name, MIB).await);
    }

    // What is cached beyond the new size goes at once.
    registry.set_read_cache_limit(2 * MIB).unwrap();
    let freed = registry.clear_read_cache().unwrap();
    assert!(freed > 0 && freed <= 2 * MIB, "{freed}");
    assert_eq!(registry.clear_read_cache().unwrap(), 0);

    for &id in &ids {
        let file = drive.open(id).unwrap();
        let read = file.read_at(0, MIB as u32, &Cancellation::new()).await;
        assert_eq!(read.unwrap().len() as u64, MIB);
        file.close().unwrap();
    }
    let freed = registry.clear_read_cache().unwrap();
    assert!(freed > 0 && freed <= 2 * MIB, "{freed}");

    // Sent files stay within it too.
    send(&drive, "d", MIB).await;
    send(&drive, "e", MIB).await;
    send(&drive, "f", MIB).await;
    let freed = registry.clear_read_cache().unwrap();
    assert!(freed <= 2 * MIB, "{freed}");
}

#[tokio::test]
async fn the_open_drives_share_the_one_chosen_read_cache_size() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let registry = registry(dir.path(), &fake);
    registry.set_read_cache_limit(2 * MIB).unwrap();
    let mut drives = Vec::new();
    for id in ["aa", "bb"] {
        registry.add(record(&fake, id, false)).unwrap();
        drives.push(registry.open(id, None, &Cancellation::new()).unwrap());
    }
    for drive in &drives {
        for name in ["a", "b", "c"] {
            send(drive, name, MIB).await;
        }
    }

    let kept = registry.clear_read_cache().unwrap();
    assert!(kept > 0 && kept <= 2 * MIB, "{kept}");
}

#[test]
fn a_read_cache_larger_than_the_default_has_room() {
    let dir = tempfile::tempdir().unwrap();
    let registry = registry(dir.path(), &Arc::new(FakeTransport::new()));
    // The test's device has 16 GiB free.
    assert!(registry.drive_config().cache_limit >= 16 * GIB);
}

/// One part keeps as many chunk requests on the wire as on the PC: with fewer, a send waits out a
/// round trip per few MiB while the upload window stands empty.
#[tokio::test]
async fn a_part_sends_as_many_chunks_side_by_side_as_the_pc() {
    const PC_CHUNKS_PER_PART: u64 = 32;
    const PART: u64 = 32 << 20;
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let channel = fake.seed_channel("volume", "telefs-volume:1:test").channel;
    let config = registry(dir.path(), &fake).volume_config();
    let storage = TelegramStorage::new(
        fake.clone(),
        channel,
        storage_config(&config),
        CancellationToken::new(),
    );
    // Long enough for every chunk the part lets out to be on the wire before the first answer.
    fake.set_latency(Duration::from_millis(500));

    let part = std::io::Cursor::new(vec![7_u8; PART as usize]);
    storage.put_part(PART, part).await.unwrap();

    assert_eq!(fake.max_upload_chunks_in_flight(), PC_CHUNKS_PER_PART);
}

#[test]
fn a_password_hint_reaches_another_phone_and_never_holds_the_password() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    fake.set_authorized(true);
    let phone = registry(&dir.path().join("a"), &fake);
    let cancel = Cancellation::new();
    let record = phone.create("Secret", &cancel).unwrap();
    let keys = MemoryKeyStore::new();
    phone
        .enable_encryption(&record.id, &keys, "first-password", &cancel)
        .unwrap();

    let set = |password: &str, hint: &str| {
        phone.set_password_hint(&record.id, &keys, password, hint, &cancel)
    };
    assert_eq!(
        code(set("first-password", "the First-Password")),
        ErrorCode::InvalidName
    );
    assert_eq!(code(set("not-it-at-all", "a hint")), ErrorCode::BadPassword);
    set("first-password", "the usual one").unwrap();

    let other = registry(&dir.path().join("b"), &fake);
    other.adopt(record.channel_id, &cancel).unwrap();
    let shown = other.password_hint(&record.id, &cancel).unwrap();
    assert_eq!(shown.as_deref(), Some("the usual one"));

    phone
        .change_password(
            &record.id,
            &keys,
            "first-password",
            "second-password",
            &cancel,
        )
        .unwrap();
    assert_eq!(other.password_hint(&record.id, &cancel).unwrap(), None);
}

/// Pin a file list as a later TeleFS might write it: only its `v` is sure to be there.
async fn pin_newer(fake: &FakeTransport, drive: &DriveRecord) -> i32 {
    let channel = ChannelRef {
        id: drive.channel_id,
        access_hash: drive.access_hash,
    };
    let message = fake
        .send_text(channel, "telefs:1 head {\"v\":3}")
        .await
        .unwrap();
    fake.pin_message(channel, message.id).await.unwrap();
    message.id
}

#[tokio::test]
async fn a_phone_restores_nothing_past_a_newer_file_list() {
    for older in [false, true] {
        let (dir, pc) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let fake = Arc::new(FakeTransport::new());
        let drive = record(&fake, "aa", false);
        if older {
            published_by_a_pc(pc.path(), &fake, &drive).await;
        }
        pin_newer(&fake, &drive).await;
        let phone = registry(dir.path(), &fake);
        phone.add(drive).unwrap();

        let opened = phone.open("aa", None, &Cancellation::new());

        assert_eq!(
            code(opened),
            ErrorCode::UnsupportedSchema,
            "older list: {older}"
        );
        assert!(!dir.path().join("drives/aa/vol/catalog.db").exists());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phones_copy_of_a_drive_still_opens_under_a_newer_list_and_says_so() {
    let (dir, pc) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let fake = Arc::new(FakeTransport::new());
    let drive = record(&fake, "aa", false);
    published_by_a_pc(pc.path(), &fake, &drive).await;
    let first = registry(dir.path(), &fake);
    first.add(drive.clone()).unwrap();
    read_the_pcs_file(&first).await;
    drop(first);
    pin_newer(&fake, &drive).await;

    let phone = registry(dir.path(), &fake);
    read_the_pcs_file(&phone).await;

    let synced = phone.sync("aa", &Cancellation::new());
    assert_eq!(code(synced), ErrorCode::UnsupportedSchema);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_keeps_its_unsent_file_under_a_newer_list_and_sends_it_once_it_can_be_read() {
    for older in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let fake = Arc::new(FakeTransport::new());
        let drive = record(&fake, "aa", false);
        let phone = registry(dir.path(), &fake);
        phone.add(drive.clone()).unwrap();
        let cancel = Cancellation::new();
        let open = phone.open("aa", None, &cancel).unwrap();
        if older {
            put(&open, "sent.txt").await;
            open.run_uploads(|| true, &cancel).await.unwrap();
            assert_eq!(phone.sync("aa", &cancel).unwrap(), SyncState::UpToDate);
        }
        let newer = pin_newer(&fake, &drive).await;
        let before = (
            fake.message_ids(drive.channel_id),
            fake.calls("pin_message"),
        );

        let synced = phone.sync("aa", &cancel);
        assert_eq!(
            code(synced),
            ErrorCode::UnsupportedSchema,
            "older list: {older}"
        );
        // `put` runs an upload pass too
        put(&open, "later.txt").await;

        assert_eq!(
            (
                fake.message_ids(drive.channel_id),
                fake.calls("pin_message")
            ),
            before
        );
        assert!(open.next_upload_due().unwrap().is_some(), "still queued");

        fake.unpin_for_test(drive.channel_id, newer);
        phone.sync("aa", &cancel).unwrap();
        open.run_uploads(|| true, &cancel).await.unwrap();

        assert_eq!(open.next_upload_due().unwrap(), None);
        assert_eq!(phone.sync("aa", &cancel).unwrap(), SyncState::UpToDate);
        assert!(fake.message_ids(drive.channel_id).len() > before.0.len());
    }
}
