//! Opening a drive from the bridge: the registry, the phone's limits and node identities, over
//! the Telegram storage with the fake transport.

use std::path::Path;
use std::sync::Arc;
use telefs_android_bridge::drives::{Device, DriveRecord, Registry, storage_config};
use telefs_android_bridge::error::{BridgeError, ErrorCode};
use telefs_android_bridge::ffi;
use telefs_android_bridge::runtime::Cancellation;
use telefs_core::catalog::ROOT_ID;
use telefs_core::crypto::{KdfParams, MemoryKeyStore, create_key};
use telefs_core::volume::{DeviceResourceProfile, UploadOutcome, Volume, VolumeConfig};
use telefs_telegram::error::TgError;
use telefs_telegram::snapshot::{RemoteRouting, SnapshotStore, catalog_bytes};
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use telefs_telegram::testing::FakeTransport;
use telefs_telegram::transport::{ChannelRef, ChannelRoute};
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
        code(registry(dir.path(), &fake).open("aa", None)),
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
    assert!(first.memory_staging);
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
    let writer = registry.open("aa", None).unwrap();
    let file = writer.create_file(ROOT_ID, "a").unwrap();
    let id = file.stat().unwrap().id;
    file.write_at(0, b"in ram".to_vec(), &Cancellation::new())
        .await
        .unwrap();

    // Not closed or uploaded: the bytes are only in the RAM of the writer's volume.
    let reader = registry.open("aa", None).unwrap().open(id).unwrap();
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
    let drive = registry.open("aa", None).unwrap();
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

    assert_eq!(code(registry.open("aa", None)), ErrorCode::KeyUnavailable);
    let no_key = registry.open("aa", Some((&keys, "made-up-password")));
    assert_eq!(code(no_key), ErrorCode::KeyUnavailable);
    let cheap = KdfParams {
        memory_kib: 64,
        iterations: 1,
        parallelism: 1,
    };
    create_key(&keys, "made-up-password", cheap).unwrap();
    let wrong = registry.open("aa", Some((&keys, "another-password")));
    assert_eq!(code(wrong), ErrorCode::BadPassword);

    registry
        .open("aa", Some((&keys, "made-up-password")))
        .unwrap();
    // Unlocked once, it stays so while the process lives.
    registry.open("aa", None).unwrap();
}

#[test]
fn a_node_uid_finds_the_node_again_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let first = registry(dir.path(), &fake);
    first.add(record(&fake, "aa", false)).unwrap();
    let drive = first.open("aa", None).unwrap();
    let folder = drive.mkdir(ROOT_ID, "docs").unwrap();
    let uid = drive.uid(folder.id).unwrap();
    drop((drive, first));

    let drive = registry(dir.path(), &fake).open("aa", None).unwrap();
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
    let (bytes, taken) = catalog_bytes(&volume, dir).unwrap();
    SnapshotStore::new(storage, None)
        .publish_with_routing(&bytes, taken, routing)
        .await
        .unwrap();
}

async fn read_the_pcs_file(registry: &Registry<FakeTransport>) {
    let drive = registry.open("aa", None).unwrap();
    let docs = drive.list_children(ROOT_ID, 0, 10).unwrap();
    assert_eq!(docs.len(), 1, "the PC's folder is missing");
    let file = drive.list_children(docs[0].id, 0, 10).unwrap().remove(0);
    let open = drive.open(file.id).unwrap();
    let read = open.read_at(0, 100, &Cancellation::new()).await.unwrap();
    assert_eq!(read, b"from the pc");
    open.close().unwrap();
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

#[tokio::test]
async fn a_drive_is_refused_until_its_catalog_is_recovered() {
    let (dir, pc) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let fake = Arc::new(FakeTransport::new());
    let drive = record(&fake, "aa", false);
    published_by_a_pc(pc.path(), &fake, &drive).await;
    let registry = registry(dir.path(), &fake);
    registry.add(drive).unwrap();

    fake.fail_next("pinned_messages", 1, TgError::Io("offline".into()));
    assert!(registry.open("aa", None).is_err(), "opened empty");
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

    assert_eq!(code(registry.open("aa", None)), ErrorCode::Integrity);
    assert!(!vol.join("catalog.db").exists());
    assert_eq!(
        std::fs::read(vol.join("catalog.db-wal")).unwrap(),
        b"left over"
    );
}
