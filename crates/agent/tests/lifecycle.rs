//! Agent lifecycle against `FakeTransport` and a fake mounter: nothing is mounted, no network.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telefs_agent::config::Paths;
use telefs_agent::drive::{DriveRecord, FileKeyStore, load_drives, save_drives};
use telefs_agent::mounter::{MountHandle, Mounter};
use telefs_agent::{Agent, AgentDeps, Timings};
use telefs_core::crypto::{KdfParams, MasterKey, MemoryKeyStore, create_key};
use telefs_core::db::CURRENT_SCHEMA_VERSION;
use telefs_core::storage::MemoryStorage;
use telefs_core::upgrade::{BACKUP_CURSOR, BACKUP_LEDGER, BACKUP_PENDING};
use telefs_core::volume::{ImportOptions, Volume, VolumeConfig};
use telefs_ipc::conn::{Client, ClientError, Handler, serve_connection};
use telefs_ipc::protocol::*;
use telefs_ipc::speed::{SpeedLimit, SpeedSettings};
use telefs_telegram::channel::ChannelManager;
use telefs_telegram::error::TgError;
use telefs_telegram::secrets::{ApiCreds, MemorySecretStore, SecretStore};
use telefs_telegram::snapshot::{Head, RemoteRouting, SnapshotRef, SnapshotStore, encode};
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use telefs_telegram::testing::FakeTransport;
use telefs_telegram::transport::{ChannelRef, ChannelRoute, LoginToken, Transport};
use tokio_util::sync::CancellationToken;

type Vol = Volume<TelegramStorage<FakeTransport>>;
type Ag = Agent<FakeTransport, FakeMounter>;
type MountedRec = (String, Vol, Arc<AtomicBool>);

#[derive(Clone, Default)]
struct FakeMounter {
    mounted: Arc<Mutex<Vec<MountedRec>>>,
    /// How long each unmount blocks (a real unmount waits for open handles).
    unmount_delay: Arc<Mutex<Duration>>,
    per_mount_unmount_delay: Arc<Mutex<BTreeMap<String, Duration>>>,
    /// Sizes applied to drives that were already mounted.
    resized: Arc<Mutex<Vec<u64>>>,
}

struct FakeHandle {
    resized: Arc<Mutex<Vec<u64>>>,
    point: String,
    unmounted: Arc<AtomicBool>,
    delay: Arc<Mutex<Duration>>,
    per_mount_delay: Arc<Mutex<BTreeMap<String, Duration>>>,
}

impl MountHandle for FakeHandle {
    fn mount_point(&self) -> String {
        self.point.clone()
    }

    fn unmount(&mut self, _t: Duration) -> bool {
        let delay = self
            .per_mount_delay
            .lock()
            .unwrap()
            .get(&self.point)
            .copied()
            .unwrap_or_else(|| *self.delay.lock().unwrap());
        std::thread::sleep(delay);
        self.unmounted.store(true, Ordering::SeqCst);
        true
    }

    fn set_capacity(&mut self, bytes: u64) {
        self.resized.lock().unwrap().push(bytes);
    }
}

impl Mounter<TelegramStorage<FakeTransport>> for FakeMounter {
    fn mount(&self, volume: Vol, o: &DriveOptions) -> Result<Box<dyn MountHandle>, String> {
        let flag = Arc::new(AtomicBool::new(false));
        self.mounted
            .lock()
            .unwrap()
            .push((o.mount_point.clone(), volume, flag.clone()));
        Ok(Box::new(FakeHandle {
            resized: self.resized.clone(),
            point: o.mount_point.clone(),
            unmounted: flag,
            delay: self.unmount_delay.clone(),
            per_mount_delay: self.per_mount_unmount_delay.clone(),
        }))
    }
}

impl FakeMounter {
    fn set_unmount_delay(&self, mount_point: &str, delay: Duration) {
        self.per_mount_unmount_delay
            .lock()
            .unwrap()
            .insert(mount_point.to_owned(), delay);
    }
}

struct Fx {
    _dir: tempfile::TempDir,
    paths: Paths,
    transport: Arc<FakeTransport>,
    mounter: FakeMounter,
    agent: Arc<Ag>,
}

struct ObservedShutdownHandler {
    agent: Arc<Ag>,
    handled: Arc<AtomicBool>,
}

impl Handler for ObservedShutdownHandler {
    async fn handle(&self, body: RequestBody) -> Result<ResponseBody, ErrorBody> {
        let result = self.agent.handle(body).await;
        self.handled.store(true, Ordering::SeqCst);
        result
    }

    fn subscribe(&self) -> tokio::sync::broadcast::Receiver<Event> {
        self.agent.subscribe()
    }

    fn shutdown_prepared(&self) {
        self.agent.shutdown_prepared();
    }
}

fn fast() -> Timings {
    Timings {
        tick: Duration::from_millis(20),
        snapshot_every: Duration::from_secs(3600),
        remote_check_every: Duration::from_secs(3600),
        purge_every: Duration::from_secs(3600),
        schedule_poll: Duration::from_secs(30),
        clock: Default::default(),
        shutdown_timeout: Duration::from_secs(10),
        kdf: KdfParams {
            memory_kib: 8,
            iterations: 1,
            parallelism: 1,
        },
    }
}

fn build(
    paths: &Paths,
    transport: &Arc<FakeTransport>,
    timings: Timings,
) -> (Arc<Ag>, FakeMounter) {
    let mounter = FakeMounter::default();
    let agent = Agent::new(AgentDeps {
        transport: transport.clone(),
        creds: ApiCreds {
            api_id: 12345,
            api_hash: "0123456789abcdef0123456789abcdef".into(),
        },
        secrets: Arc::new(MemorySecretStore::new()),
        mounter: mounter.clone(),
        paths: paths.clone(),
        timings,
    })
    .unwrap();
    (agent, mounter)
}

async fn fixture(timings: Timings, logged_in: bool) -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("agent"));
    let transport = Arc::new(FakeTransport::new());
    transport.set_authorized(logged_in);
    let (agent, mounter) = build(&paths, &transport, timings);
    agent.start().await;
    Fx {
        _dir: dir,
        paths,
        transport,
        mounter,
        agent,
    }
}

async fn fixture_with_write_settings(timings: Timings, settings: &str) -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("agent"));
    std::fs::create_dir_all(paths.ui_settings_file().parent().unwrap()).unwrap();
    std::fs::write(paths.ui_settings_file(), settings).unwrap();
    let transport = Arc::new(FakeTransport::new());
    transport.set_authorized(true);
    let (agent, mounter) = build(&paths, &transport, timings);
    agent.start().await;
    Fx {
        _dir: dir,
        paths,
        transport,
        mounter,
        agent,
    }
}

fn opts(mp: &str) -> DriveOptions {
    DriveOptions {
        mount_point: mp.into(),
        label: "TeleFS".into(),
        cache_limit: 1 << 30,
        read_cache: true,
        cache_unlimited: false,
        cache_retention: Default::default(),
        cache_dir: None,
        auto_mount: false,
        size_bytes: telefs_ipc::protocol::DEFAULT_DRIVE_SIZE_BYTES,
        preview_limit: telefs_ipc::protocol::DEFAULT_PREVIEW_BYTES,
        write_buffer_mb: None,
        remember_password: false,
    }
}

async fn ok(a: &Ag, b: RequestBody) -> ResponseBody {
    a.handle(b)
        .await
        .unwrap_or_else(|e| panic!("request failed: {e:?}"))
}

async fn add(a: &Ag, name: &str, mp: &str) -> DriveInfo {
    match ok(
        a,
        RequestBody::AddDrive(AddDrive {
            name: name.into(),
            channel: None,
            options: opts(mp),
        }),
    )
    .await
    {
        ResponseBody::Drive(d) => d,
        other => panic!("{other:?}"),
    }
}

async fn mount(a: &Ag, id: &str) -> DriveInfo {
    match ok(a, RequestBody::Mount { drive: id.into() }).await {
        ResponseBody::Drive(d) => d,
        other => panic!("{other:?}"),
    }
}

async fn eventually<F: Fn() -> Fut, Fut: std::future::Future<Output = bool>>(what: &str, f: F) {
    // Events end these waits; the bound only stops a real hang from blocking the suite.
    let end = Instant::now() + Duration::from_secs(120);
    while Instant::now() < end {
        if f().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}");
}

async fn write_file(vol: &Vol, path: &str, data: &[u8]) {
    let h = vol.create(path).unwrap();
    vol.write(h, 0, data).await.unwrap();
    vol.close(h).unwrap();
}

async fn seed_disk_dirty_file(paths: &Paths, drive: &str, path: &str, data: &[u8], limit: u64) {
    let volume = Volume::open(
        &paths.volume_dir(drive),
        Arc::new(MemoryStorage::new()),
        VolumeConfig {
            cache_limit: 1 << 30,
            staging_limit: Some(limit),
            ..VolumeConfig::default()
        },
    )
    .unwrap();
    let handle = volume.create(path).unwrap();
    volume.write(handle, 0, data).await.unwrap();
    volume.flush(handle).unwrap();
    volume.close(handle).unwrap();
}

async fn overwrite(vol: &Vol, path: &str, data: &[u8]) {
    let h = vol.open_file(path).unwrap();
    vol.truncate(h, 0).await.unwrap();
    vol.write(h, 0, data).await.unwrap();
    vol.close(h).unwrap();
}

/// Wait until everything written to the drive is confirmed remotely.
async fn settled(a: &Ag, id: &str) {
    eventually("uploads to settle", || async {
        let ResponseBody::Transfers { transfers: t } = ok(
            a,
            RequestBody::Transfers {
                drive: Some(id.to_owned()),
            },
        )
        .await
        else {
            panic!()
        };
        let s = t[0].stats;
        s.confirmed_bytes > 0 && s.pending_bytes == 0 && s.staged == 0 && s.queued == 0
    })
    .await;
}

fn remote_contains(fx: &Fx, needle: &[u8]) -> bool {
    let t = &fx.transport;
    telefs_agent::drive::load_drives(&fx.paths.drives_file())
        .unwrap()
        .iter()
        .any(|r| {
            t.message_ids(r.channel_id).iter().any(|m| {
                t.document_bytes(r.channel_id, *m)
                    .is_some_and(|d| d.windows(needle.len()).any(|w| w == needle))
            })
        })
}

#[tokio::test]
async fn write_mode_request_configures_the_next_mounted_volume() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "RAM writes", "X:").await;
    ok(
        &fx.agent,
        RequestBody::SetWriteMode {
            mode: WriteMode::SaveSsd,
            buffer_limit_mb: 8,
            upload_part_size_mb: None,
        },
    )
    .await;
    mount(&fx.agent, &drive.id).await;

    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let handle = volume.create("/copy.bin").unwrap();
    volume.write(handle, 0, b"in memory").await.unwrap();
    assert_eq!(volume.memory_staging_stats().0, 9);
    assert_eq!(volume.stats().unwrap().storage.local_write_staging_bytes, 0);
    volume.close(handle).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn changing_ram_buffer_limit_updates_a_mounted_drive() {
    const MIB: usize = 1 << 20;
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "RAM writes", "X:").await;
    ok(
        &fx.agent,
        RequestBody::SetWriteMode {
            mode: WriteMode::SaveSsd,
            buffer_limit_mb: 8,
            upload_part_size_mb: None,
        },
    )
    .await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let handle = volume.create("/copy.bin").unwrap();
    volume.write(handle, 0, &vec![1; 8 * MIB]).await.unwrap();

    hold_uploads(&fx.transport);
    ok(
        &fx.agent,
        RequestBody::SetWriteMode {
            mode: WriteMode::SaveSsd,
            buffer_limit_mb: 16,
            upload_part_size_mb: None,
        },
    )
    .await;
    let extra = tokio::time::timeout(
        Duration::from_millis(300),
        volume.write(handle, (8 * MIB) as u64, &vec![2; MIB]),
    )
    .await;
    let used = volume.memory_staging_stats().0;
    release_uploads(&fx.transport);
    let _ = volume.stop_part_uploads(Duration::from_secs(1)).await;

    assert!(
        extra.is_ok(),
        "the mounted volume kept its original 8 MiB staging cap after the setting became 16 MiB"
    );
    assert_eq!(extra.unwrap().unwrap(), ());
    assert_eq!(used, 9 * MIB as u64);
}

/// Each drive has its own RAM write buffer. While one drive holds 6 MiB of its 8 MiB with its
/// uploads held back, the other still takes all of its own and finishes: a stalled drive never
/// takes another drive's share. A drive's own value then replaces the value for all drives.
#[tokio::test]
async fn a_stalled_drive_takes_nothing_from_another_drives_ram_buffer() {
    const MIB: usize = 1 << 20;
    let fx = fixture(fast(), true).await;
    ok(
        &fx.agent,
        RequestBody::SetWriteMode {
            mode: WriteMode::SaveSsd,
            buffer_limit_mb: 8,
            upload_part_size_mb: None,
        },
    )
    .await;
    let first = add(&fx.agent, "first", "X:").await;
    let second = add(&fx.agent, "second", "Y:").await;
    mount(&fx.agent, &first.id).await;
    mount(&fx.agent, &second.id).await;
    let volume = |mount_point: &str| {
        fx.mounter
            .mounted
            .lock()
            .unwrap()
            .iter()
            .find(|(point, _, _)| point.as_str() == mount_point)
            .map(|(_, vol, _)| vol.clone())
            .expect("the drive is mounted")
    };
    let (one, two) = (volume("X:"), volume("Y:"));

    hold_uploads(&fx.transport);
    write_file(&one, "/one.bin", &vec![1u8; 6 * MIB]).await;
    assert_eq!(one.memory_staging_stats().0, 6 * MIB as u64);

    tokio::time::timeout(
        Duration::from_secs(60),
        write_file(&two, "/two.bin", &vec![2u8; 6 * MIB]),
    )
    .await
    .expect("the second drive's write does not wait for the first drive's uploads");
    assert_eq!(one.memory_staging_stats().0, 6 * MIB as u64);
    assert_eq!(two.memory_staging_stats().0, 6 * MIB as u64);

    // the second drive's own 16 MiB: a 6 MiB file more now fits beside the first
    ok(
        &fx.agent,
        RequestBody::SetDriveWriteBuffer {
            drive: second.id.clone(),
            write_buffer_mb: Some(16),
        },
    )
    .await;
    tokio::time::timeout(
        Duration::from_secs(60),
        write_file(&two, "/more.bin", &vec![3u8; 6 * MIB]),
    )
    .await
    .expect("the drive's own buffer applies to the mounted volume");
    assert_eq!(two.memory_staging_stats().0, 12 * MIB as u64);

    release_uploads(&fx.transport);
    settled(&fx.agent, &first.id).await;
    settled(&fx.agent, &second.id).await;
    assert_eq!(
        one.memory_staging_stats().0 + two.memory_staging_stats().0,
        0
    );
}

/// A dirty file recovered from disk uses the durable staging quota but not the RAM buffer. When
/// that quota fills during another open file's copy, the writer must spill a complete part even
/// though the RAM buffer itself still has room. The agent's background uploader holds the older
/// file at publication for the whole copy, so only the new file's progressive spill can make it
/// move: the copy finishing is the proof, however long this machine takes to write it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_open_copy_spills_when_a_restored_dirty_file_uses_staging_quota() {
    const MIB: usize = 1 << 20;
    const LIMIT: usize = 64 * MIB;
    const RESTORED: usize = 8 * MIB;
    const COPY: usize = 128 * MIB;

    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "restored dirty staging", "X:").await;
    ok(
        &fx.agent,
        RequestBody::SetWriteMode {
            mode: WriteMode::SaveSsd,
            buffer_limit_mb: (LIMIT / MIB) as u16,
            upload_part_size_mb: None,
        },
    )
    .await;

    // Seed a durable, queued edit as if the prior mount had persisted its pending dirty file.
    // The next mount restores it as disk-backed dirty state alongside the RAM write buffer.
    seed_disk_dirty_file(
        &fx.paths,
        &drive.id,
        "/previous.bin",
        &vec![0x51; RESTORED],
        LIMIT as u64,
    )
    .await;

    // Keep the recovered file's durable publication pending. Its bytes occupy the staging
    // quota, but do not consume RAM after the remount.
    // Only this first send is held: the parts the copy spills must get through.
    let (restored_held, release_restored) = fx.transport.pause_next_call("send_document");
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap().last().unwrap().1.clone();
    tokio::time::timeout(Duration::from_secs(10), restored_held.notified())
        .await
        .expect("the agent's background uploader starts the restored dirty file");
    let uploads_before_copy = fx.transport.calls("save_file_part");

    let handle = volume.create("/large.iso").unwrap();
    volume.truncate(handle, COPY as u64).await.unwrap();
    let writer_volume = volume.clone();
    let writer = tokio::spawn(async move {
        let block = vec![0x62; MIB];
        for offset in (0..COPY).step_by(MIB) {
            writer_volume.write(handle, offset as u64, &block).await?;
        }
        Ok::<_, telefs_core::error::CoreError>(handle)
    });

    // With 8 MiB already staged on disk, the new file reaches the 64 MiB quota at 56 MiB. The
    // RAM buffer still has 8 MiB free, but a complete 32 MiB part is ready to upload. The timeout
    // only ends a copy that is stuck.
    let handle = tokio::time::timeout(Duration::from_secs(90), writer)
        .await
        .expect("the open copy spills complete parts while the restored dirty file is held")
        .unwrap()
        .expect("the open copy succeeds");
    assert!(
        fx.transport.calls("save_file_part") > uploads_before_copy,
        "the open copy must spill a complete part while the restored dirty file still occupies staging quota"
    );
    assert!(
        volume.stat("/previous.bin").unwrap().version == 0,
        "the restored file was still unpublished when the copy finished"
    );

    release_restored.notify_one();
    volume.close(handle).unwrap();
    settled(&fx.agent, &drive.id).await;
    fx.agent.shutdown().await;
}

/// Holds every upload call until [`release_uploads`]: the RAM edits stay unsaved meanwhile.
fn hold_uploads(transport: &FakeTransport) {
    transport.close_gate("save_file_part");
    transport.close_gate("send_document");
}

fn release_uploads(transport: &FakeTransport) {
    transport.open_gate("save_file_part");
    transport.open_gate("send_document");
}

/// A stop budget short enough that a refused unmount answers within the test's time.
fn short_stop() -> Timings {
    Timings {
        shutdown_timeout: Duration::from_millis(400),
        ..fast()
    }
}

/// The folder a disk write would use for a drive: a RAM-buffer stop must leave it empty.
fn cache_folder(fx: &Fx, drive: &str) -> PathBuf {
    fx.paths.volume_dir(drive).join("cache")
}

/// Every file below `dir` (none when the folder does not exist).
fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(folder) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found
}

#[tokio::test]
async fn the_default_write_mode_keeps_its_edits_in_ram_and_stages_nothing_on_disk() {
    // No settings file: the default write mode applies.
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "RAM by default", "X:").await;
    mount(&fx.agent, &drive.id).await;
    hold_uploads(&fx.transport);
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let data = vec![0x5a; 128 << 10];
    write_file(&volume, "/default-ram.bin", &data).await;

    assert!(
        volume.memory_staging_stats().0 > 0,
        "the default write mode must hold its edits in RAM"
    );
    assert_eq!(
        volume.stats().unwrap().storage.local_write_staging_bytes,
        0,
        "the default write mode must not stage bytes on disk"
    );
    assert!(
        files_under(&cache_folder(&fx, &drive.id)).is_empty(),
        "the default write mode must not write to disk"
    );

    release_uploads(&fx.transport);
    settled(&fx.agent, &drive.id).await;
    assert!(remote_contains(&fx, &data));
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn manual_unmount_keeps_queued_ram_writes_when_telegram_is_unavailable() {
    let fx = fixture_with_write_settings(
        short_stop(),
        r#"{"write_mode":"save_ssd","write_buffer_mb":8}"#,
    )
    .await;
    let drive = add(&fx.agent, "RAM writes offline", "X:").await;
    mount(&fx.agent, &drive.id).await;
    hold_uploads(&fx.transport);

    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let data = vec![0x6d; 128 << 10];
    write_file(&volume, "/pending.bin", &data).await;
    assert!(volume.memory_staging_stats().0 > 0);

    let refused = fx
        .agent
        .handle(RequestBody::Unmount {
            drive: drive.id.clone(),
        })
        .await;
    assert!(
        matches!(
            refused,
            Err(ErrorBody {
                code: ErrorCode::Conflict,
                ..
            })
        ),
        "an unmount must not finish while its RAM edits are unsaved: {refused:?}"
    );
    assert!(
        volume.memory_staging_stats().0 > 0,
        "the refused unmount must keep the edits in RAM"
    );
    assert!(
        files_under(&cache_folder(&fx, &drive.id)).is_empty(),
        "RAM edits must not reach the disk"
    );

    release_uploads(&fx.transport);
    let unmounted = ok(
        &fx.agent,
        RequestBody::Unmount {
            drive: drive.id.clone(),
        },
    )
    .await;
    assert!(matches!(unmounted, ResponseBody::Drive(_)));
    assert!(
        remote_contains(&fx, &data),
        "the edits must be uploaded before the unmount completes"
    );

    mount(&fx.agent, &drive.id).await;
    let remounted = fx.mounter.mounted.lock().unwrap().last().unwrap().1.clone();
    let handle = remounted.open_file("/pending.bin").unwrap();
    assert!(remounted.read(handle, 0, data.len()).await.unwrap() == data);
    fx.agent.shutdown().await;
}

/// How many remote documents hold `needle`: more than one means it was sent again.
fn documents_with(fx: &Fx, needle: &[u8]) -> usize {
    let t = &fx.transport;
    load_drives(&fx.paths.drives_file())
        .unwrap()
        .iter()
        .flat_map(|r| {
            t.message_ids(r.channel_id)
                .into_iter()
                .filter_map(|m| t.document_bytes(r.channel_id, m))
        })
        .filter(|d| d.windows(needle.len()).any(|w| w == needle))
        .count()
}

/// The next publication is refused with a wait of `secs`, as Telegram refuses a busy account.
fn flood_next_publication(transport: &FakeTransport, secs: u32) {
    transport.fail_next(
        "send_document",
        1,
        TgError::rpc(420, "FLOOD_WAIT", Some(secs)),
    );
}

async fn published(transport: &FakeTransport, calls: u64) {
    eventually("the publication to be refused", || async {
        transport.calls("send_document") >= calls
    })
    .await;
}

fn stop_budget() -> Timings {
    Timings {
        shutdown_timeout: Duration::from_secs(2),
        ..fast()
    }
}

#[tokio::test]
async fn shutdown_does_not_sit_out_a_publication_flood_wait() {
    let fx =
        fixture_with_write_settings(stop_budget(), r#"{"write_mode":"safer_power_loss"}"#).await;
    let drive = add(&fx.agent, "Quit during a wait", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let data = vec![0x71; 64 << 10];
    flood_next_publication(&fx.transport, 1800);
    write_file(&volume, "/waiting.bin", &data).await;
    published(&fx.transport, 1).await;
    drop(volume);

    tokio::time::timeout(Duration::from_secs(30), fx.agent.shutdown())
        .await
        .expect("quitting must not wait for Telegram's flood wait to end");
    assert_eq!(documents_with(&fx, &data), 0, "nothing was accepted yet");

    let (restarted, mounter) = build(&fx.paths, &fx.transport, fast());
    restarted.start().await;
    mount(&restarted, &drive.id).await;
    eventually("the file to be sent after the restart", || async {
        documents_with(&fx, &data) > 0
    })
    .await;
    settled(&restarted, &drive.id).await;
    assert_eq!(documents_with(&fx, &data), 1, "sent exactly once");
    let volume = mounter.mounted.lock().unwrap()[0].1.clone();
    let handle = volume.open_file("/waiting.bin").unwrap();
    assert!(volume.read(handle, 0, data.len()).await.unwrap() == data);
    restarted.shutdown().await;
}

#[tokio::test]
async fn unmount_does_not_sit_out_the_flood_wait_of_a_catalog_backup_in_ram_mode() {
    // No settings file: the default RAM mode applies.
    let fx = fixture(stop_budget(), true).await;
    let drive = add(&fx.agent, "Backup during a wait", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let data = vec![0x72; 64 << 10];
    write_file(&volume, "/sent.bin", &data).await;
    settled(&fx.agent, &drive.id).await;
    drop(volume);

    let calls = fx.transport.calls("send_document");
    flood_next_publication(&fx.transport, 1800);
    let (agent, id) = (fx.agent.clone(), drive.id.clone());
    let backup =
        tokio::spawn(async move { agent.handle(RequestBody::SnapshotNow { drive: id }).await });
    published(&fx.transport, calls + 1).await;

    let unmounted = tokio::time::timeout(
        Duration::from_secs(30),
        fx.agent.handle(RequestBody::Unmount {
            drive: drive.id.clone(),
        }),
    )
    .await
    .expect("unmounting must not wait for Telegram's flood wait to end");
    assert!(unmounted.is_ok(), "{unmounted:?}");
    assert!(backup.await.unwrap().is_err(), "the backup did not happen");
    assert_eq!(documents_with(&fx, &data), 1);
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn a_ram_edit_behind_a_publication_flood_wait_is_still_sent_after_a_refused_unmount() {
    let fx = fixture(stop_budget(), true).await;
    let drive = add(&fx.agent, "RAM edit during a wait", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let data = vec![0x73; 64 << 10];
    // longer than the whole stop budget
    flood_next_publication(&fx.transport, 8);
    write_file(&volume, "/only-in-ram.bin", &data).await;
    published(&fx.transport, 1).await;

    let refused = fx
        .agent
        .handle(RequestBody::Unmount {
            drive: drive.id.clone(),
        })
        .await;
    assert!(
        refused.is_err(),
        "the edit exists only in memory: {refused:?}"
    );
    assert!(volume.memory_staging_stats().0 > 0);

    // the refusal left the drive able to send
    settled(&fx.agent, &drive.id).await;
    assert_eq!(documents_with(&fx, &data), 1);
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn graceful_shutdown_waits_for_pending_ram_writes_and_never_spills_them() {
    let fx = fixture_with_write_settings(
        short_stop(),
        r#"{"write_mode":"save_ssd","write_buffer_mb":8}"#,
    )
    .await;
    let drive = add(&fx.agent, "RAM writes on shutdown", "X:").await;
    mount(&fx.agent, &drive.id).await;
    hold_uploads(&fx.transport);
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let data = vec![0x3c; 64 << 10];
    write_file(&volume, "/shutdown-pending.bin", &data).await;

    // While the edits are unsaved the request is refused, and the agent stays available.
    match fx.agent.handle(RequestBody::Shutdown).await {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::Conflict);
            assert!(
                error.message.contains("only in memory"),
                "{}",
                error.message
            );
        }
        other => panic!("a shutdown must wait while RAM edits are unsaved: {other:?}"),
    }
    let agent = fx.agent.clone();
    let mut stopping = tokio::spawn(async move { agent.shutdown().await });
    assert!(
        tokio::time::timeout(Duration::from_millis(1500), &mut stopping)
            .await
            .is_err(),
        "the agent must not exit while its RAM edits are unsaved"
    );
    assert!(
        files_under(&cache_folder(&fx, &drive.id)).is_empty(),
        "RAM edits must not reach the disk while the agent waits"
    );

    release_uploads(&fx.transport);
    tokio::time::timeout(Duration::from_secs(20), stopping)
        .await
        .expect("the shutdown ends once the edits are uploaded")
        .unwrap();
    assert!(
        remote_contains(&fx, &data),
        "the edits must be uploaded before the agent exits"
    );
    let (restarted, mounter) = build(&fx.paths, &fx.transport, fast());
    restarted.start().await;
    mount(&restarted, &drive.id).await;
    let volume = mounter.mounted.lock().unwrap()[0].1.clone();
    let handle = volume.open_file("/shutdown-pending.bin").unwrap();
    assert!(
        volume.read(handle, 0, data.len()).await.unwrap() == data,
        "the uploaded edits must read back after a restart"
    );
    restarted.shutdown().await;
}

#[tokio::test]
async fn manual_unmount_reports_and_keeps_ram_without_touching_the_disk() {
    let fx = fixture_with_write_settings(
        short_stop(),
        r#"{"write_mode":"save_ssd","write_buffer_mb":8}"#,
    )
    .await;
    let drive = add(&fx.agent, "RAM writes stop error", "X:").await;
    mount(&fx.agent, &drive.id).await;
    hold_uploads(&fx.transport);
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let data = vec![0x7e; 4 << 10];
    write_file(&volume, "/unsaved.bin", &data).await;

    // A broken cache folder must not matter: RAM edits never go there, so the stop must not
    // blame the disk.
    let cache = cache_folder(&fx, &drive.id);
    let _ = std::fs::remove_dir_all(&cache);
    std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
    std::fs::write(&cache, b"the disk is not used by RAM edits").unwrap();
    match fx
        .agent
        .handle(RequestBody::Unmount {
            drive: drive.id.clone(),
        })
        .await
    {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::Conflict);
            assert!(
                error.message.contains("only in memory"),
                "{}",
                error.message
            );
            assert!(
                !error.message.contains("disk"),
                "a RAM stop must not blame the disk: {}",
                error.message
            );
        }
        other => panic!("unmount must report that the RAM edits are not uploaded yet: {other:?}"),
    }
    assert!(matches!(
        fx.agent
            .handle(RequestBody::Mount {
                drive: drive.id.clone(),
            })
            .await,
        Err(ErrorBody {
            code: ErrorCode::Conflict,
            ..
        })
    ));
    assert!(matches!(
        fx.agent
            .handle(RequestBody::RemoveDrive {
                drive: drive.id.clone(),
            })
            .await,
        Err(ErrorBody {
            code: ErrorCode::Conflict,
            ..
        })
    ));

    std::fs::remove_file(&cache).unwrap();
    release_uploads(&fx.transport);
    let unmounted = ok(
        &fx.agent,
        RequestBody::Unmount {
            drive: drive.id.clone(),
        },
    )
    .await;
    assert!(matches!(unmounted, ResponseBody::Drive(_)));
    mount(&fx.agent, &drive.id).await;
    let remounted = fx.mounter.mounted.lock().unwrap().last().unwrap().1.clone();
    let handle = remounted.open_file("/unsaved.bin").unwrap();
    assert!(remounted.read(handle, 0, data.len()).await.unwrap() == data);
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn an_unmount_does_not_report_done_while_an_import_is_still_publishing() {
    // An import blocked on the network belongs to its drive: when the drive reports that it is
    // down, no import may still be running against it.
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "imp3", "X:").await;
    mount(&fx.agent, &d.id).await;
    let src_dir = tempfile::tempdir().unwrap();
    let src = src_dir.path().join("held.bin");
    std::fs::write(&src, vec![3u8; 600_000]).unwrap();

    fx.transport.close_gate("save_file_part");
    let ResponseBody::Import(started) = ok(
        &fx.agent,
        RequestBody::ImportPath {
            drive: d.id.clone(),
            source: src.display().to_string(),
            dest: "/held.bin".into(),
            replace: false,
        },
    )
    .await
    else {
        panic!()
    };
    eventually("the import publication to be in flight", || async {
        fx.transport.in_flight("save_file_part") > 0
    })
    .await;

    let unmount = fx
        .agent
        .handle(RequestBody::Unmount {
            drive: d.id.clone(),
        })
        .await;
    let still_running = matches!(
        ok(&fx.agent, RequestBody::ImportStatus { id: started.id }).await,
        ResponseBody::Import(info) if info.state == ImportState::Running
    );
    assert!(
        unmount.is_err() || !still_running,
        "the drive reported itself unmounted while its import was still running"
    );

    // release the held publication: the import observes its cancel and both sides finish
    fx.transport.open_gate("save_file_part");
    let done = wait_import(&fx.agent, started.id).await;
    assert_ne!(done.state, ImportState::Running);
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn a_shutdown_request_stops_the_imports_of_the_drives_it_unmounts() {
    // The shutdown request unmounts every drive. An import still uploading into a drive must be
    // stopped with it; otherwise it keeps writing after the drive reported itself down.
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "imp4", "X:").await;
    mount(&fx.agent, &d.id).await;
    let src_dir = tempfile::tempdir().unwrap();
    let src = src_dir.path().join("held.bin");
    std::fs::write(&src, vec![4u8; 600_000]).unwrap();

    fx.transport.close_gate("save_file_part");
    let ResponseBody::Import(started) = ok(
        &fx.agent,
        RequestBody::ImportPath {
            drive: d.id.clone(),
            source: src.display().to_string(),
            dest: "/held.bin".into(),
            replace: false,
        },
    )
    .await
    else {
        panic!()
    };
    eventually("the import upload to be in flight", || async {
        fx.transport.in_flight("save_file_part") > 0
    })
    .await;

    let shutdown = fx.agent.handle(RequestBody::Shutdown).await;
    let still_running = matches!(
        ok(&fx.agent, RequestBody::ImportStatus { id: started.id }).await,
        ResponseBody::Import(info) if info.state == ImportState::Running
    );
    assert!(
        shutdown.is_err() || !still_running,
        "the shutdown unmounted the drive while its import was still running"
    );

    fx.transport.open_gate("save_file_part");
    let done = wait_import(&fx.agent, started.id).await;
    assert_ne!(done.state, ImportState::Running);
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn a_cancelled_folder_import_does_not_claim_nothing_was_published_after_a_file_landed() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "imp5", "X:").await;
    mount(&fx.agent, &d.id).await;
    let src_dir = tempfile::tempdir().unwrap();
    std::fs::write(src_dir.path().join("a.txt"), b"first").unwrap();
    std::fs::write(src_dir.path().join("b.bin"), vec![5u8; 600_000]).unwrap();
    // every remote call takes a while, so the cancel lands while the second file is still going
    fx.transport.set_latency(Duration::from_millis(200));
    let ResponseBody::Import(started) = ok(
        &fx.agent,
        RequestBody::ImportPath {
            drive: d.id.clone(),
            source: src_dir.path().display().to_string(),
            dest: "/folder".into(),
            replace: false,
        },
    )
    .await
    else {
        panic!()
    };
    eventually("the first file of the folder to be published", || async {
        matches!(
            ok(&fx.agent, RequestBody::ImportStatus { id: started.id }).await,
            ResponseBody::Import(info) if info.files >= 1
        )
    })
    .await;
    ok(&fx.agent, RequestBody::CancelImport { id: started.id }).await;
    let done = wait_import(&fx.agent, started.id).await;
    fx.agent.shutdown().await;

    assert_eq!(done.state, ImportState::Cancelled, "{done:?}");
    let message = done.message.clone().unwrap_or_default();
    assert!(
        done.files == 0 || !message.contains("nothing of it was published"),
        "{} file(s) stayed published, yet the message says nothing was: {message}",
        done.files
    );
}

#[tokio::test]
async fn a_sign_out_stops_the_drives_and_keeps_the_session_from_being_written_back() {
    // The local session is wiped even when the server cannot be told. Until then no drive may
    // keep uploading with the session being revoked, and shutdown must not write it back.
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "logout", "X:").await;
    mount(&fx.agent, &d.id).await;
    fx.transport
        .fail_next("log_out", 1, TgError::Io("offline".into()));

    let outcome = fx.agent.handle(RequestBody::AuthLogout).await;
    assert!(outcome.is_err(), "an unreachable server must be reported");
    let ResponseBody::Drives { drives } = ok(&fx.agent, RequestBody::ListDrives).await else {
        panic!()
    };
    assert!(
        drives.iter().all(|d| d.mounted_at.is_none()),
        "a drive stayed mounted through the sign-out: {drives:?}"
    );
    assert!(
        !fx.agent.may_save_session(),
        "the signed-out session would be written back at shutdown"
    );
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn upload_progress_reports_confirmed_and_total_parts_while_publication_is_pending() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "Progress", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();

    fx.transport.close_gate("send_document");
    write_file(&volume, "/notes.txt", &vec![0x5a; 600_000]).await;
    eventually("the final document publication to be in flight", || async {
        fx.transport.in_flight("send_document") > 0
    })
    .await;

    let sending = ok(
        &fx.agent,
        RequestBody::UploadProgress {
            drive: Some(drive.id.clone()),
        },
    )
    .await;
    fx.transport.open_gate("send_document");
    settled(&fx.agent, &drive.id).await;
    let confirmed = ok(
        &fx.agent,
        RequestBody::UploadProgress {
            drive: Some(drive.id.clone()),
        },
    )
    .await;
    fx.agent.shutdown().await;

    let ResponseBody::UploadProgress { drives } = sending else {
        panic!("expected per-drive upload progress");
    };
    assert_eq!(drives.len(), 1);
    assert_eq!(drives[0].files.len(), 1);
    let upload = &drives[0].files[0];
    assert_eq!(upload.name, "notes.txt");
    assert_eq!(upload.size, 600_000);
    assert_eq!(upload.total_parts, 1);
    assert_eq!(upload.confirmed_parts, 0);
    assert_eq!(upload.in_flight_parts, 1);
    assert_eq!(upload.state, UploadFileState::Sending);

    let ResponseBody::UploadProgress { drives } = confirmed else {
        panic!("expected per-drive upload progress after confirmation");
    };
    let upload = &drives[0].files[0];
    assert_eq!(upload.total_parts, 1);
    assert_eq!(upload.confirmed_parts, 1);
    assert_eq!(upload.in_flight_parts, 0);
    assert_eq!(upload.state, UploadFileState::Confirmed);
}

#[tokio::test]
async fn cancel_upload_uses_the_volume_delete_path_for_a_sending_file() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "Cancel", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();

    fx.transport.close_gate("save_file_part");
    write_file(&volume, "/cancel-me.txt", &vec![0x44; 128_000]).await;
    eventually("a Telegram part upload to be in flight", || async {
        fx.transport.in_flight("save_file_part") > 0
    })
    .await;

    let result = fx
        .agent
        .handle(RequestBody::CancelUpload {
            drive: drive.id.clone(),
            path: "/cancel-me.txt".into(),
        })
        .await;
    let progress = ok(
        &fx.agent,
        RequestBody::UploadProgress {
            drive: Some(drive.id.clone()),
        },
    )
    .await;
    fx.transport.open_gate("save_file_part");
    fx.agent.shutdown().await;

    assert_eq!(result.unwrap(), ResponseBody::Ack);
    assert!(volume.stat("/cancel-me.txt").is_err());
    let ResponseBody::UploadProgress { drives } = progress else {
        panic!("expected cancelled uploads to stay in the session progress");
    };
    assert_eq!(drives[0].files.len(), 1);
    assert_eq!(drives[0].files[0].name, "cancel-me.txt");
    assert_eq!(drives[0].files[0].state, UploadFileState::Cancelled);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_and_pause_all_uploads_use_the_agent_ipc_and_resume_one_file() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "Pause", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();

    fx.transport.close_gate("save_file_part");
    write_file(&volume, "/first.bin", &vec![0x11; 128_000]).await;
    write_file(&volume, "/second.bin", &vec![0x22; 128_000]).await;
    eventually("a Telegram part upload to be in flight", || async {
        fx.transport.in_flight("save_file_part") > 0
    })
    .await;
    let first = volume
        .upload_progress(0)
        .unwrap()
        .0
        .into_iter()
        .find(|file| file.path == "/first.bin")
        .unwrap();

    assert_eq!(
        fx.agent
            .handle(RequestBody::SetUploadPaused {
                drive: drive.id.clone(),
                path: first.path.clone(),
                node: first.node,
                publication_id: first.publication_id,
                paused: true,
            })
            .await
            .unwrap(),
        ResponseBody::Ack
    );
    assert_eq!(
        fx.agent
            .handle(RequestBody::PauseAllUploads {
                drive: Some(drive.id.clone()),
            })
            .await
            .unwrap(),
        ResponseBody::Ack
    );
    eventually("paused Telegram parts to leave flight", || async {
        fx.transport.in_flight("save_file_part") == 0
    })
    .await;

    let ResponseBody::UploadProgress { drives } = ok(
        &fx.agent,
        RequestBody::UploadProgress {
            drive: Some(drive.id.clone()),
        },
    )
    .await
    else {
        panic!("expected paused upload progress");
    };
    assert_eq!(drives[0].files.len(), 2);
    assert!(
        drives[0]
            .files
            .iter()
            .all(|file| file.state == UploadFileState::Paused)
    );
    let second = drives[0]
        .files
        .iter()
        .find(|file| file.path == "/second.bin")
        .map(|file| (file.path.clone(), file.node, file.publication_id))
        .unwrap();

    let local = volume.open_file("/first.bin").unwrap();
    assert_eq!(
        volume.read(local, 0, 128_000).await.unwrap(),
        vec![0x11; 128_000]
    );
    volume.close(local).unwrap();

    fx.transport.open_gate("save_file_part");
    assert_eq!(
        fx.agent
            .handle(RequestBody::SetUploadPaused {
                drive: drive.id.clone(),
                path: first.path,
                node: first.node,
                publication_id: first.publication_id,
                paused: false,
            })
            .await
            .unwrap(),
        ResponseBody::Ack
    );
    eventually("the resumed upload to be confirmed", || async {
        volume.upload_progress(0).unwrap().0.iter().any(|file| {
            file.node == first.node && file.state == telefs_core::volume::UploadFileState::Confirmed
        })
    })
    .await;
    assert!(
        volume
            .upload_progress(0)
            .unwrap()
            .0
            .iter()
            .any(|file| file.path == "/second.bin"
                && file.state == telefs_core::volume::UploadFileState::Paused)
    );
    assert_eq!(
        fx.agent
            .handle(RequestBody::SetUploadPaused {
                drive: drive.id.clone(),
                path: second.0,
                node: second.1,
                publication_id: second.2,
                paused: false,
            })
            .await
            .unwrap(),
        ResponseBody::Ack
    );
    eventually("the second upload to be confirmed", || async {
        volume.upload_progress(0).unwrap().0.iter().any(|file| {
            file.node == second.1 && file.state == telefs_core::volume::UploadFileState::Confirmed
        })
    })
    .await;
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn stale_cancel_identity_conflicts_after_path_reuse_or_publication_change() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "Cancel identity", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();

    fx.transport.close_gate("save_file_part");
    let first_bytes = vec![0x11; 128_000];
    write_file(&volume, "/same.iso", &first_bytes).await;
    eventually("the first upload to be in flight", || async {
        fx.transport.in_flight("save_file_part") > 0
    })
    .await;
    let first = volume
        .upload_progress(0)
        .unwrap()
        .0
        .into_iter()
        .find(|file| file.path == "/same.iso")
        .unwrap();

    volume.rename("/same.iso", "/renamed.iso", false).unwrap();
    let second_bytes = vec![0x22; 128_000];
    write_file(&volume, "/same.iso", &second_bytes).await;
    let second = volume
        .upload_progress(0)
        .unwrap()
        .0
        .into_iter()
        .find(|file| file.path == "/same.iso")
        .unwrap();
    assert_ne!(first.node, second.node);

    let exact_request = |path: &str, node: u64, publication_id: [u8; 16]| {
        let request = serde_json::from_value::<RequestBody>(serde_json::json!({
            "type": "cancel_upload_exact",
            "drive": drive.id.clone(),
            "path": path,
            "node": node,
            "publication_id": publication_id,
        }));
        assert!(
            request.is_ok(),
            "the IPC cancel request must carry the selected node and publication"
        );
        request.unwrap()
    };

    let replaced_path = exact_request("/same.iso", first.node, first.publication_id);
    let replaced_error = fx.agent.handle(replaced_path).await.unwrap_err();
    assert_eq!(replaced_error.code, ErrorCode::Conflict);
    let current = volume.open_file("/same.iso").unwrap();
    assert_eq!(
        volume.read(current, 0, second_bytes.len()).await.unwrap(),
        second_bytes,
        "a stale cancellation must preserve the new file at the reused path"
    );
    volume.close(current).unwrap();

    let handle = volume.open_file("/same.iso").unwrap();
    let third_bytes = vec![0x33; 128_000];
    volume.write(handle, 0, &third_bytes).await.unwrap();
    volume.close(handle).unwrap();
    let third = volume
        .upload_progress(0)
        .unwrap()
        .0
        .into_iter()
        .find(|file| file.path == "/same.iso")
        .unwrap();
    assert_eq!(second.node, third.node);
    assert_ne!(second.publication_id, third.publication_id);

    let replaced_publication = exact_request("/same.iso", second.node, second.publication_id);
    let publication_error = fx.agent.handle(replaced_publication).await.unwrap_err();
    assert_eq!(publication_error.code, ErrorCode::Conflict);
    let current = volume.open_file("/same.iso").unwrap();
    assert_eq!(
        volume.read(current, 0, third_bytes.len()).await.unwrap(),
        third_bytes,
        "a stale publication id must preserve newer bytes on the same node"
    );
    volume.close(current).unwrap();

    let cancelled = fx
        .agent
        .handle(exact_request("/same.iso", third.node, third.publication_id))
        .await
        .unwrap();
    let cancelled = serde_json::to_value(cancelled).unwrap();
    assert_eq!(cancelled["type"], "upload_cancelled");
    assert_eq!(cancelled["node"], third.node);
    assert_eq!(
        cancelled["publication_id"],
        serde_json::json!(third.publication_id)
    );
    assert!(volume.stat("/same.iso").is_err());

    fx.transport.open_gate("save_file_part");
    fx.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelling_an_open_copy_releases_ram_and_stops_its_next_write() {
    const MIB: usize = 1 << 20;
    const LIMIT: usize = 8 * MIB;
    const COPY: usize = 64 * MIB;

    let fx =
        fixture_with_write_settings(fast(), r#"{"write_mode":"save_ssd","write_buffer_mb":8}"#)
            .await;
    let copying_drive = add(&fx.agent, "copy being cancelled", "X:").await;
    let other_drive = add(&fx.agent, "unrelated file", "Y:").await;
    const RESTORED: usize = 2 * MIB;
    seed_disk_dirty_file(
        &fx.paths,
        &copying_drive.id,
        "/previous.bin",
        &vec![0x53; RESTORED],
        LIMIT as u64,
    )
    .await;

    // Keep the recovered upload queued at publication, so it continues to use the durable
    // staging quota while the open copy reaches RAM backpressure.
    fx.transport.close_gate("send_document");
    mount(&fx.agent, &copying_drive.id).await;
    mount(&fx.agent, &other_drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let other_volume = fx.mounter.mounted.lock().unwrap()[1].1.clone();
    tokio::time::timeout(Duration::from_secs(10), async {
        while fx.transport.in_flight("send_document") == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the agent starts the recovered dirty file before the new copy");

    let expected = vec![0x71; 1024];
    let other_handle = other_volume.create("/keep.bin").unwrap();
    other_volume
        .write(other_handle, 0, &expected)
        .await
        .unwrap();
    let other_ram_before = other_volume.memory_staging_stats().0;
    assert!(other_ram_before > 0);

    fx.transport.close_gate("save_file_part");
    let handle = volume.create("/copy.iso").unwrap();
    volume.truncate(handle, COPY as u64).await.unwrap();
    let writing_volume = volume.clone();
    let writer = tokio::spawn(async move {
        let block = vec![0x62; MIB];
        for offset in (0..COPY).step_by(MIB) {
            writing_volume.write(handle, offset as u64, &block).await?;
        }
        Ok::<_, telefs_core::error::CoreError>(())
    });

    tokio::time::timeout(Duration::from_secs(10), async {
        while volume.memory_staging_stats().0 < (LIMIT - RESTORED) as u64
            || fx.transport.in_flight("save_file_part") == 0
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the open copy fills the RAM buffer and starts a part upload");

    let result = tokio::time::timeout(
        Duration::from_secs(2),
        fx.agent.handle(RequestBody::CancelUpload {
            drive: copying_drive.id.clone(),
            path: "/copy.iso".into(),
        }),
    )
    .await
    .expect("cancel returns while the Explorer handle is still open")
    .expect("the active upload is cancelled");
    assert_eq!(result, ResponseBody::Ack);

    let write_result = tokio::time::timeout(Duration::from_secs(2), writer)
        .await
        .expect("the next write fails promptly after cancel")
        .unwrap();
    assert!(
        matches!(write_result, Err(telefs_core::error::CoreError::NotFound)),
        "the cancelled handle must get a clear missing-file error: {write_result:?}"
    );
    assert_eq!(
        volume.memory_staging_stats().0,
        0,
        "cancelling the copy releases its RAM blocks"
    );
    assert_eq!(
        other_volume.memory_staging_stats().0,
        other_ram_before,
        "cancelling one drive preserves the other drive's buffered file"
    );
    assert!(
        volume
            .upload_progress(0)
            .unwrap()
            .0
            .iter()
            .all(|file| file.path != "/copy.iso"),
        "the cancelled copy has no queued or sending upload parts"
    );

    let progress = ok(
        &fx.agent,
        RequestBody::UploadProgress {
            drive: Some(copying_drive.id.clone()),
        },
    )
    .await;
    let ResponseBody::UploadProgress { drives } = progress else {
        panic!("expected cancellation progress");
    };
    assert!(
        drives[0]
            .files
            .iter()
            .any(|file| file.path == "/copy.iso" && file.state == UploadFileState::Cancelled)
    );

    fx.transport.open_gate("save_file_part");
    fx.transport.open_gate("send_document");
    assert_eq!(
        other_volume
            .read(other_handle, 0, expected.len())
            .await
            .unwrap(),
        expected,
        "cancelling one drive's open copy does not affect the other drive"
    );
    other_volume.close(other_handle).unwrap();
    settled(&fx.agent, &copying_drive.id).await;
    settled(&fx.agent, &other_drive.id).await;
    fx.agent.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn ipc_reports_starting_while_the_first_telegram_check_is_stalled() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("agent"));
    let transport = Arc::new(FakeTransport::new());
    transport.never_answer_next_call("is_authorized");
    let (agent, _) = build(&paths, &transport, fast());

    let startup_agent = agent.clone();
    let startup = tokio::spawn(async move { startup_agent.start().await });
    tokio::task::yield_now().await;
    let (client_stream, server_stream) = tokio::io::duplex(1 << 16);
    let server = tokio::spawn(serve_connection(server_stream, agent.clone()));
    let mut client = Client::new(client_stream);
    assert_eq!(
        client.call(RequestBody::Subscribe).await.unwrap(),
        ResponseBody::Subscribed
    );
    let ResponseBody::Status(status) = client.call(RequestBody::Status).await.unwrap() else {
        panic!()
    };
    assert_eq!(status.auth, AuthInfo::Checking);

    startup.abort();
    let _ = startup.await;
    drop(client);
    server.abort();
    let _ = server.await;
}

#[tokio::test(start_paused = true)]
async fn status_reports_starting_until_the_initial_session_check_finishes() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("agent"));
    let transport = Arc::new(FakeTransport::new());
    transport.set_authorized(true);
    let (agent, _) = build(&paths, &transport, fast());

    let ResponseBody::Status(starting) = ok(&agent, RequestBody::Status).await else {
        panic!()
    };
    assert_eq!(starting.auth, AuthInfo::Checking);

    agent.start().await;
    let ResponseBody::Status(ready) = ok(&agent, RequestBody::Status).await else {
        panic!()
    };
    assert_eq!(ready.auth, AuthInfo::LoggedIn);
}

#[tokio::test(start_paused = true)]
async fn auto_mount_does_not_wait_for_the_best_effort_premium_probe() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("agent"));
    let mut options = opts("X:");
    options.auto_mount = true;
    save_drives(
        &paths.drives_file(),
        &[DriveRecord {
            id: "drive1".into(),
            name: "Drive".into(),
            channel_id: 1,
            access_hash: 1,
            options,
            encrypted: false,
            snapshot_interval_secs: DEFAULT_SNAPSHOT_INTERVAL_SECS,
            snapshot_daily_at: None,
            pending_remote_view_removals: Default::default(),
            encrypted_data: false,
            folder_channels: BTreeMap::new(),
            known_channels: Vec::new(),
        }],
    )
    .unwrap();
    let volume_root = paths.volume_dir("drive1");
    drop(
        Volume::open(
            &volume_root,
            Arc::new(MemoryStorage::new()),
            VolumeConfig::default(),
        )
        .unwrap(),
    );
    let transport = Arc::new(FakeTransport::new());
    transport.set_authorized(true);
    transport.never_answer_next_call("is_premium");
    let (agent, mounter) = build(&paths, &transport, fast());

    let startup_agent = agent.clone();
    let startup = tokio::spawn(async move { startup_agent.start().await });
    tokio::time::timeout(Duration::from_secs(5), startup)
        .await
        .expect("the premium probe can run after the existing drive is mounted")
        .unwrap();
    assert_eq!(mounter.mounted.lock().unwrap().len(), 1);
    agent.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn a_timed_out_startup_check_does_not_block_local_auto_mount() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("agent"));
    let mut options = opts("X:");
    options.auto_mount = true;
    save_drives(
        &paths.drives_file(),
        &[DriveRecord {
            id: "drive1".into(),
            name: "Drive".into(),
            channel_id: 1,
            access_hash: 1,
            options,
            encrypted: false,
            snapshot_interval_secs: DEFAULT_SNAPSHOT_INTERVAL_SECS,
            snapshot_daily_at: None,
            pending_remote_view_removals: Default::default(),
            encrypted_data: false,
            folder_channels: BTreeMap::new(),
            known_channels: Vec::new(),
        }],
    )
    .unwrap();
    let volume_root = paths.volume_dir("drive1");
    drop(
        Volume::open(
            &volume_root,
            Arc::new(MemoryStorage::new()),
            VolumeConfig::default(),
        )
        .unwrap(),
    );
    let transport = Arc::new(FakeTransport::new());
    transport.set_authorized(true);
    transport.never_answer_next_call("is_authorized");
    let (agent, mounter) = build(&paths, &transport, fast());

    let startup_agent = agent.clone();
    let startup = tokio::spawn(async move { startup_agent.start().await });
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(30)).await;
    tokio::time::timeout(Duration::from_secs(5), startup)
        .await
        .expect("the startup check should time out and leave retrying in the background")
        .unwrap();
    let mounted_while_auth_check_is_pending = mounter.mounted.lock().unwrap().len();

    assert_eq!(
        ok(&agent, RequestBody::AuthStatus).await,
        ResponseBody::Auth(AuthInfo::Checking)
    );
    agent.shutdown().await;

    assert_eq!(
        mounted_while_auth_check_is_pending, 1,
        "a remote authorization check must not delay mounting the local drive"
    );
}

#[tokio::test(start_paused = true)]
async fn startup_retries_after_the_first_authorization_call_gets_no_reply() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("agent"));
    let transport = Arc::new(FakeTransport::new());
    transport.set_authorized(true);
    transport.never_answer_next_call("is_authorized");
    let (agent, _) = build(&paths, &transport, fast());

    let startup_agent = agent.clone();
    let startup = tokio::spawn(async move { startup_agent.start().await });
    tokio::task::yield_now().await;
    assert!(
        !startup.is_finished(),
        "the first Telegram request is stalled"
    );

    tokio::time::advance(Duration::from_secs(30)).await;
    tokio::task::yield_now().await;
    assert!(
        startup.is_finished(),
        "startup must leave the stalled request and retry it in the background"
    );
    startup.await.unwrap();

    tokio::time::advance(Duration::from_millis(20)).await;
    tokio::task::yield_now().await;
    let ResponseBody::Status(status) = ok(&agent, RequestBody::Status).await else {
        panic!()
    };
    assert_eq!(status.auth, AuthInfo::LoggedIn);
    assert_eq!(transport.main_stalls(), 1);
}

/// A drive with queued, unsent data, restarted while the session check stalls and then keeps
/// failing for a while, so the auto-mount stays provisional until Telegram answers.
async fn restart_with_an_unanswered_session_check() -> (Fx, String) {
    let mut fx = fixture(fast(), true).await;
    let mut options = opts("X:");
    options.auto_mount = true;
    let ResponseBody::Drive(drive) = ok(
        &fx.agent,
        RequestBody::AddDrive(AddDrive {
            name: "Drive".into(),
            channel: None,
            options,
        }),
    )
    .await
    else {
        panic!()
    };
    mount(&fx.agent, &drive.id).await;
    fx.agent.shutdown().await;
    seed_disk_dirty_file(
        &fx.paths,
        &drive.id,
        "/pending.txt",
        b"not sent yet",
        1 << 20,
    )
    .await;

    fx.transport.never_answer_next_call("is_authorized");
    fx.transport
        .fail_next("is_authorized", 5, TgError::Io("no network".into()));
    (fx.agent, fx.mounter) = build(&fx.paths, &fx.transport, fast());
    tokio::time::pause();
    let startup_agent = fx.agent.clone();
    let startup = tokio::spawn(async move { startup_agent.start().await });
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(30)).await;
    startup.await.unwrap();
    tokio::time::resume();
    assert_eq!(fx.mounter.mounted.lock().unwrap().len(), 1);
    (fx, drive.id)
}

fn upload_calls(t: &FakeTransport) -> usize {
    (t.calls("save_file_part") + t.calls("send_document")) as usize
}

#[tokio::test]
async fn a_rejected_session_stops_provisional_mounts_and_keeps_the_queue() {
    let (fx, id) = restart_with_an_unanswered_session_check().await;
    fx.transport.set_authorized(false);
    let uploads_before = upload_calls(&fx.transport);

    eventually("the login to be rejected", || async {
        ok(&fx.agent, RequestBody::AuthStatus).await == ResponseBody::Auth(AuthInfo::LoggedOut)
    })
    .await;

    assert!(
        fx.mounter.mounted.lock().unwrap()[0]
            .2
            .load(Ordering::SeqCst),
        "the provisional mount must be gone by the time the window shows the login"
    );
    let ResponseBody::Drives { drives } = ok(&fx.agent, RequestBody::ListDrives).await else {
        panic!()
    };
    assert_eq!(drives[0].state, DriveState::Stopped);
    assert_eq!(upload_calls(&fx.transport), uploads_before);
    fx.agent.shutdown().await;
    fx.mounter.mounted.lock().unwrap().clear();
    let volume = Volume::open(
        &fx.paths.volume_dir(&id),
        Arc::new(MemoryStorage::new()),
        VolumeConfig::default(),
    )
    .unwrap();
    assert!(volume.stats().unwrap().queue.pending_bytes > 0);
}

#[tokio::test]
async fn provisional_mounts_upload_only_after_the_session_is_confirmed() {
    let (fx, id) = restart_with_an_unanswered_session_check().await;
    let uploads_before = upload_calls(&fx.transport);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        ok(&fx.agent, RequestBody::AuthStatus).await,
        ResponseBody::Auth(AuthInfo::Checking)
    );
    assert_eq!(upload_calls(&fx.transport), uploads_before);

    settled(&fx.agent, &id).await;
    assert!(upload_calls(&fx.transport) > uploads_before);
    assert!(
        !fx.mounter.mounted.lock().unwrap()[0]
            .2
            .load(Ordering::SeqCst)
    );
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn start_add_mount_write_upload_snapshot_shutdown() {
    let fx = fixture(fast(), true).await;
    let ResponseBody::Status(s) = ok(&fx.agent, RequestBody::Status).await else {
        panic!()
    };
    assert_eq!((s.auth, s.drives, s.mounted), (AuthInfo::LoggedIn, 0, 0));

    let d = add(&fx.agent, "My volume", "X:").await;
    assert_eq!(d.state, DriveState::Stopped);
    let d = mount(&fx.agent, &d.id).await;
    assert_eq!(
        (d.state, d.mounted_at.as_deref()),
        (DriveState::Mounted, Some("X:"))
    );

    let vol = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&vol, "/hello.txt", b"hello from the agent test").await;
    let id = d.id.clone();
    eventually("the upload to be confirmed", || async {
        let ResponseBody::Transfers { transfers: t } = ok(
            &fx.agent,
            RequestBody::Transfers {
                drive: Some(id.clone()),
            },
        )
        .await
        else {
            panic!()
        };
        t[0].stats.confirmed_bytes > 0 && t[0].stats.pending_bytes == 0
    })
    .await;
    assert!(remote_contains(&fx, b"hello from the agent test"));

    let ResponseBody::Snapshot(s) = ok(
        &fx.agent,
        RequestBody::SnapshotNow {
            drive: d.id.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    assert!(s.size > 0 && s.message_id > 0);
    assert!(s.published_at_ms > 0, "the backup result includes its time");

    fx.agent.shutdown().await;
    assert!(
        fx.mounter.mounted.lock().unwrap()[0]
            .2
            .load(Ordering::SeqCst),
        "unmounted on shutdown"
    );
}

async fn channel_titles(fx: &Fx) -> Vec<String> {
    telefs_telegram::channel::ChannelManager::new(fx.transport.clone())
        .discover()
        .await
        .unwrap()
        .into_iter()
        .map(|v| v.channel.title)
        .collect()
}

#[tokio::test]
async fn renaming_a_drive_renames_its_label_and_its_channel() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "My volume", "X:").await;
    let rename = |name: &str| RequestBody::RenameDrive {
        drive: d.id.clone(),
        name: name.into(),
    };

    fx.transport
        .fail_next("set_title", 1, TgError::Io("offline".into()));
    assert!(fx.agent.handle(rename("Lost")).await.is_err());
    let saved = load_drives(&fx.paths.drives_file()).unwrap();
    assert_eq!(saved[0].name, "My volume", "nothing changed");

    let ResponseBody::Drive(renamed) = ok(&fx.agent, rename("  Trabalho ")).await else {
        panic!()
    };
    assert_eq!(renamed.name, "Trabalho");
    assert_eq!(renamed.options.label, "Trabalho");
    let saved = load_drives(&fx.paths.drives_file()).unwrap();
    assert_eq!(saved[0].name, "Trabalho");
    assert_eq!(saved[0].options.label, "Trabalho");
    assert_eq!(channel_titles(&fx).await, ["Trabalho"]);
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn renaming_a_drive_to_the_title_its_channel_already_has_saves_the_name() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "My volume", "X:").await;
    let channel = telefs_telegram::channel::ChannelManager::new(fx.transport.clone())
        .discover()
        .await
        .unwrap()[0]
        .channel
        .channel;
    // Another PC renamed the channel first; this one still has the old name.
    fx.transport.set_title(channel, "Trabalho").await.unwrap();

    let rename = RequestBody::RenameDrive {
        drive: d.id.clone(),
        name: "Trabalho".into(),
    };
    let ResponseBody::Drive(renamed) = ok(&fx.agent, rename).await else {
        panic!()
    };
    assert_eq!(renamed.name, "Trabalho");
    assert_eq!(renamed.options.label, "Trabalho");
    let saved = load_drives(&fx.paths.drives_file()).unwrap();
    assert_eq!(saved[0].name, "Trabalho");
    assert_eq!(saved[0].options.label, "Trabalho");
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn a_new_pc_adopting_a_drive_restores_its_pinned_snapshot_before_mount() {
    let owner = fixture(fast(), true).await;
    let original = add(&owner.agent, "shared", "X:").await;
    mount(&owner.agent, &original.id).await;
    let local = owner.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&local, "/remote.txt", b"from the other PC").await;
    settled(&owner.agent, &original.id).await;
    assert!(matches!(
        ok(
            &owner.agent,
            RequestBody::SnapshotNow {
                drive: original.id.clone()
            }
        )
        .await,
        ResponseBody::Snapshot(_)
    ));
    let saved = telefs_agent::drive::load_drives(&owner.paths.drives_file()).unwrap();
    let channel = saved[0].channel_id;
    owner.agent.shutdown().await;

    let new_pc = tempfile::tempdir().unwrap();
    let paths = Paths::new(new_pc.path().join("agent"));
    let (agent, mounter) = build(&paths, &owner.transport, fast());
    agent.start().await;
    let adopted = match ok(
        &agent,
        RequestBody::AddDrive(AddDrive {
            name: "shared".into(),
            channel: Some(channel),
            options: opts("Y:"),
        }),
    )
    .await
    {
        ResponseBody::Drive(d) => d,
        other => panic!("{other:?}"),
    };
    mount(&agent, &adopted.id).await;

    let restored = mounter.mounted.lock().unwrap()[0].1.clone();
    let h = restored.open_file("/remote.txt").unwrap();
    assert_eq!(
        restored.read(h, 0, 100).await.unwrap(),
        b"from the other PC"
    );
    agent.shutdown().await;
}

#[tokio::test]
async fn damaged_latest_snapshot_records_the_fallback_head_as_the_restore_cursor() {
    let owner = fixture(fast(), true).await;
    let drive = add(&owner.agent, "shared", "X:").await;
    mount(&owner.agent, &drive.id).await;
    let volume = owner.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/first.txt", b"first generation").await;
    settled(&owner.agent, &drive.id).await;
    ok(
        &owner.agent,
        RequestBody::SnapshotNow {
            drive: drive.id.clone(),
        },
    )
    .await;
    write_file(&volume, "/second.txt", b"second generation").await;
    settled(&owner.agent, &drive.id).await;
    ok(
        &owner.agent,
        RequestBody::SnapshotNow {
            drive: drive.id.clone(),
        },
    )
    .await;

    let record = telefs_agent::drive::load_drives(&owner.paths.drives_file()).unwrap()[0].clone();
    let channel = telefs_telegram::transport::ChannelRef {
        id: record.channel_id,
        access_hash: record.access_hash,
    };
    let storage = TelegramStorage::new(
        owner.transport.clone(),
        channel,
        telefs_telegram::storage::StorageConfig::default(),
        tokio_util::sync::CancellationToken::new(),
    );
    let store = telefs_telegram::snapshot::SnapshotStore::new(storage, None);
    let (latest_head_id, latest) = store.latest().await.unwrap().unwrap();
    let fallback_head_id = latest.prev.as_ref().unwrap().0;
    let accepted = owner
        .transport
        .get_message(channel, latest.snapshot.msg)
        .await
        .unwrap()
        .unwrap();
    owner
        .transport
        .corrupt_document(accepted.doc.unwrap().id, 60);
    owner.agent.shutdown().await;

    let new_pc = tempfile::tempdir().unwrap();
    let paths = Paths::new(new_pc.path().join("agent"));
    let (agent, _) = build(&paths, &owner.transport, fast());
    agent.start().await;
    let adopted = match ok(
        &agent,
        RequestBody::AddDrive(AddDrive {
            name: "shared".into(),
            channel: Some(record.channel_id),
            options: opts("Y:"),
        }),
    )
    .await
    {
        ResponseBody::Drive(drive) => drive,
        other => panic!("{other:?}"),
    };
    mount(&agent, &adopted.id).await;

    let cursor: serde_json::Value = serde_json::from_slice(
        &std::fs::read(paths.drive_dir(&adopted.id).join(BACKUP_CURSOR)).unwrap(),
    )
    .unwrap();
    assert_eq!(
        cursor["head_message_id"].as_i64(),
        Some(i64::from(fallback_head_id)),
        "the cursor must name the head whose snapshot supplied the restored catalog; latest was {latest_head_id}"
    );
    agent.shutdown().await;
}

async fn remote_drive_with_snapshot() -> (Arc<FakeTransport>, i64) {
    let owner = fixture(fast(), true).await;
    let drive = add(&owner.agent, "shared", "X:").await;
    mount(&owner.agent, &drive.id).await;
    let local = owner.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&local, "/remote.txt", b"from the other PC").await;
    settled(&owner.agent, &drive.id).await;
    ok(
        &owner.agent,
        RequestBody::SnapshotNow {
            drive: drive.id.clone(),
        },
    )
    .await;
    let channel =
        telefs_agent::drive::load_drives(&owner.paths.drives_file()).unwrap()[0].channel_id;
    owner.agent.shutdown().await;
    (owner.transport, channel)
}

#[tokio::test]
async fn snapshot_restore_does_not_replace_or_discard_incomplete_local_state() {
    let (transport, channel) = remote_drive_with_snapshot().await;
    let local = tempfile::tempdir().unwrap();
    let paths = Paths::new(local.path().join("agent"));
    let (agent, _) = build(&paths, &transport, fast());
    agent.start().await;
    let adopted = match ok(
        &agent,
        RequestBody::AddDrive(AddDrive {
            name: "shared".into(),
            channel: Some(channel),
            options: opts("Y:"),
        }),
    )
    .await
    {
        ResponseBody::Drive(d) => d,
        other => panic!("{other:?}"),
    };
    let root = paths.volume_dir(&adopted.id);
    let dirty = root.join("cache").join("unverified.bin");
    std::fs::create_dir_all(dirty.parent().unwrap()).unwrap();
    std::fs::write(&dirty, b"unverified local bytes").unwrap();

    let error = agent
        .handle(RequestBody::Mount { drive: adopted.id })
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(std::fs::read(dirty).unwrap(), b"unverified local bytes");
    agent.shutdown().await;
}

#[tokio::test]
async fn a_chat_listing_telegram_refuses_is_explained_in_plain_words() {
    let fx = fixture(fast(), true).await;
    let chat = fx
        .transport
        .seed_channel("Archive", "ordinary user channel");
    ok(
        &fx.agent,
        RequestBody::ImportChat {
            chat_id: chat.channel.id,
            options: Default::default(),
        },
    )
    .await;
    let listing = || RequestBody::ListImportedChatDocuments {
        chat_id: chat.channel.id,
    };

    fx.transport.fail_next(
        "list_documents",
        1,
        TgError::rpc(420, "FLOOD_WAIT", Some(90)),
    );
    let limited = fx.agent.handle(listing()).await.unwrap_err();
    assert_eq!(limited.code, ErrorCode::Internal);
    assert_eq!(
        limited.message,
        "Telegram is limiting requests right now. Try again in a few minutes."
    );

    for name in ["CHANNEL_PRIVATE", "CHANNEL_INVALID", "CHAT_FORBIDDEN"] {
        fx.transport
            .fail_next("list_documents", 1, TgError::rpc(400, name, None));
        let refused = fx.agent.handle(listing()).await.unwrap_err();
        assert_eq!(
            refused.message, "No access to this chat. Open it in Telegram, then try again.",
            "{name}"
        );
    }

    fx.transport.fail_next(
        "list_documents",
        1,
        TgError::rpc(400, "PEER_ID_INVALID", None),
    );
    let other_rpc = fx.agent.handle(listing()).await.unwrap_err();
    assert_eq!(
        other_rpc.message,
        "Telegram did not list the files of this chat. Try again later."
    );

    // Telegram's own wording stays in the log.
    fx.transport.fail_next(
        "list_documents",
        1,
        TgError::Other("raw internal detail".into()),
    );
    let raw = fx.agent.handle(listing()).await.unwrap_err();
    assert_eq!(
        raw.message,
        "Telegram did not list the files of this chat. Try again later."
    );

    fx.transport
        .fail_next("list_documents", 1, TgError::Io("offline".into()));
    let offline = fx.agent.handle(listing()).await.unwrap_err();
    assert_eq!(
        offline.message,
        "Could not reach Telegram to list these files. Check the connection and try again."
    );
}

#[tokio::test]
async fn a_chat_with_more_files_than_the_limit_lists_the_newest_and_says_so() {
    let fx = fixture(fast(), true).await;
    let chat = fx
        .transport
        .seed_channel("Archive", "ordinary user channel");
    let mut newest = 0;
    for index in 0..2001 {
        (newest, _) =
            fx.transport
                .seed_document(chat.channel.id, &format!("file-{index}"), vec![1]);
    }
    ok(
        &fx.agent,
        RequestBody::ImportChat {
            chat_id: chat.channel.id,
            options: Default::default(),
        },
    )
    .await;
    let list = || RequestBody::ListImportedChatDocuments {
        chat_id: chat.channel.id,
    };

    let ResponseBody::ChatDocuments {
        documents,
        truncated,
    } = ok(&fx.agent, list()).await
    else {
        panic!("not a listing");
    };
    assert_eq!(documents.len(), 2000);
    assert!(truncated);
    assert_eq!(documents[0].message_id, newest);
    assert!(
        documents
            .windows(2)
            .all(|pair| pair[0].message_id > pair[1].message_id)
    );

    // Exactly at the limit is a complete listing.
    let small = fx.transport.seed_channel("Small", "ordinary user channel");
    for index in 0..2000 {
        fx.transport
            .seed_document(small.channel.id, &format!("file-{index}"), vec![1]);
    }
    ok(
        &fx.agent,
        RequestBody::ImportChat {
            chat_id: small.channel.id,
            options: Default::default(),
        },
    )
    .await;
    let ResponseBody::ChatDocuments {
        documents,
        truncated,
    } = ok(
        &fx.agent,
        RequestBody::ListImportedChatDocuments {
            chat_id: small.channel.id,
        },
    )
    .await
    else {
        panic!("not a listing");
    };
    assert_eq!(documents.len(), 2000);
    assert!(!truncated);
}

#[tokio::test]
async fn importing_a_selected_chat_is_read_only_explicit_and_persistent() {
    let fx = fixture(fast(), true).await;
    let chat = fx
        .transport
        .seed_channel("Archive", "ordinary user channel");
    let (message_id, size) =
        fx.transport
            .seed_document(chat.channel.id, "notes.txt", b"read only".to_vec());
    let mutations_before = [
        "create_channel",
        "send_text",
        "send_document",
        "delete_messages",
    ]
    .map(|op| fx.transport.calls(op));
    let unimported = fx
        .agent
        .handle(RequestBody::ListImportedChatDocuments {
            chat_id: chat.channel.id,
        })
        .await
        .unwrap_err();
    assert_eq!(unimported.code, ErrorCode::NotFound);

    let available = match ok(&fx.agent, RequestBody::ListAvailableChats).await {
        ResponseBody::AvailableChats { chats } => chats,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        available,
        vec![ChatInfo {
            id: chat.channel.id,
            title: "Archive".into(),
            kind: ChatKind::Channel,
        }]
    );
    assert_eq!(
        ok(
            &fx.agent,
            RequestBody::ImportChat {
                chat_id: chat.channel.id,
                options: Default::default(),
            }
        )
        .await,
        ResponseBody::ImportedChat(ImportedChatInfo {
            id: chat.channel.id,
            title: "Archive".into(),
            kind: ChatKind::Channel,
            options: Default::default(),
        })
    );
    assert_eq!(
        ok(
            &fx.agent,
            RequestBody::ListImportedChatDocuments {
                chat_id: chat.channel.id,
            }
        )
        .await,
        ResponseBody::ChatDocuments {
            documents: vec![ChatDocumentInfo {
                message_id,
                name: "notes.txt".into(),
                size,
            }],
            truncated: false,
        }
    );
    assert_eq!(
        ok(&fx.agent, RequestBody::ListImportedChats).await,
        ResponseBody::ImportedChats {
            drives: vec![ImportedChatInfo {
                id: chat.channel.id,
                title: "Archive".into(),
                kind: ChatKind::Channel,
                options: Default::default(),
            }],
        }
    );
    assert_eq!(
        [
            "create_channel",
            "send_text",
            "send_document",
            "delete_messages"
        ]
        .map(|op| fx.transport.calls(op)),
        mutations_before,
        "listing and importing never create, send, or delete Telegram messages"
    );

    let dialog_reads = fx.transport.calls("list_dialogs");
    let (restarted, _) = build(&fx.paths, &fx.transport, fast());
    restarted.start().await;
    assert_eq!(
        fx.transport.calls("list_dialogs"),
        dialog_reads,
        "restarting never scans conversations automatically"
    );
    assert_eq!(
        ok(&restarted, RequestBody::ListImportedChats).await,
        ResponseBody::ImportedChats {
            drives: vec![ImportedChatInfo {
                id: chat.channel.id,
                title: "Archive".into(),
                kind: ChatKind::Channel,
                options: Default::default(),
            }],
        }
    );
    fx.agent.shutdown().await;
    restarted.shutdown().await;
}

#[tokio::test]
async fn imported_dialog_files_stream_from_telegram_in_category_folders() {
    let fx = fixture_with_write_settings(fast(), r#"{"language":"pt-BR"}"#).await;
    let drive = add(&fx.agent, "imports", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let dialog = fx.transport.seed_group("Shared files");
    let bytes = b"existing remote bytes".to_vec();
    let (message_id, _) = fx.transport.seed_document_with_mime(
        dialog.id,
        "notes.pdf",
        "application/pdf",
        bytes.clone(),
    );
    let internal_message = fx.transport.seed_captioned_document(
        dialog.id,
        "telefs:1 kind=part id=0000000000000000",
        b"TeleFS storage object".to_vec(),
    );
    let root = format!("/Canais/Shared files ({})", dialog.id);
    let path = format!("{root}/Documents/notes.pdf");
    let mutations_before =
        ["save_file_part", "send_document", "delete_messages"].map(|op| fx.transport.calls(op));

    ok(
        &fx.agent,
        RequestBody::ImportChat {
            chat_id: dialog.id,
            options: Default::default(),
        },
    )
    .await;
    eventually("the imported file in the drive", || async {
        volume.stat(&path).is_ok()
    })
    .await;
    assert!(volume.stat(&root).unwrap().readonly);
    assert!(volume.stat(&path).unwrap().readonly);
    assert!(
        volume
            .stat(&format!("{root}/Other/file-{internal_message}"))
            .is_err()
    );
    let handle = volume.open_file(&path).unwrap();
    assert_eq!(volume.read(handle, 0, 100).await.unwrap(), bytes);
    assert!(volume.create(&format!("{root}/Documents/new.pdf")).is_err());
    assert!(
        volume
            .rename(&path, &format!("{root}/Documents/renamed.pdf"), false)
            .is_err()
    );
    assert!(volume.delete(&path).is_err());
    assert_eq!(
        ["save_file_part", "send_document", "delete_messages"].map(|op| fx.transport.calls(op)),
        mutations_before,
        "viewing an import must never upload or delete Telegram messages"
    );

    fx.transport
        .delete_messages(
            ChannelRef {
                id: dialog.id,
                access_hash: 0,
            },
            &[message_id],
        )
        .await
        .unwrap();
    ok(
        &fx.agent,
        RequestBody::ImportChat {
            chat_id: dialog.id,
            options: Default::default(),
        },
    )
    .await;
    eventually("the Telegram deletion in the drive", || async {
        volume.stat(&path).is_err()
    })
    .await;
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn removing_an_import_cleans_a_stopped_drive_view_and_keeps_telegram_files() {
    let fx = fixture_with_write_settings(fast(), r#"{"language":"pt-BR"}"#).await;
    let drive = add(&fx.agent, "imports", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let dialog = fx.transport.seed_group("Reference group");
    let bytes = b"kept in Telegram".to_vec();
    let (message_id, _) = fx
        .transport
        .seed_document(dialog.id, "reference.txt", bytes.clone());
    let root = format!("/Canais/Reference group ({})", dialog.id);
    ok(
        &fx.agent,
        RequestBody::ImportChat {
            chat_id: dialog.id,
            options: Default::default(),
        },
    )
    .await;
    eventually("the imported folder", || async {
        volume.stat(&root).is_ok()
    })
    .await;

    ok(
        &fx.agent,
        RequestBody::Unmount {
            drive: drive.id.clone(),
        },
    )
    .await;
    assert_eq!(
        ok(
            &fx.agent,
            RequestBody::RemoveImportedChat { chat_id: dialog.id }
        )
        .await,
        ResponseBody::Ack
    );
    ok(
        &fx.agent,
        RequestBody::Mount {
            drive: drive.id.clone(),
        },
    )
    .await;

    let remounted = fx.mounter.mounted.lock().unwrap()[1].1.clone();
    assert!(remounted.stat(&root).is_err());
    assert_eq!(
        fx.transport.document_bytes(dialog.id, message_id),
        Some(bytes)
    );
    assert_eq!(
        ok(&fx.agent, RequestBody::ListImportedChats).await,
        ResponseBody::ImportedChats { drives: vec![] }
    );
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn mapped_folders_follow_channel_files_renames_and_deletions() {
    let mut timings = fast();
    timings.remote_check_every = Duration::from_millis(100);
    let fx = fixture(timings, true).await;
    let drive = add(&fx.agent, "shared", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    volume.mkdir("/Archive").unwrap();
    let channel = fx.transport.seed_channel("Archive", "mapped channel");
    let (removed_message, _) = fx.transport.seed_document_with_mime(
        channel.channel.id,
        "old.pdf",
        "application/pdf",
        b"old".to_vec(),
    );
    let (kept_message, _) = fx.transport.seed_document_with_mime(
        channel.channel.id,
        "guide.pdf",
        "application/pdf",
        b"channel bytes".to_vec(),
    );
    ok(
        &fx.agent,
        RequestBody::SetFolderChannel {
            drive: drive.id.clone(),
            folder: "/Archive".into(),
            chat_id: Some(channel.channel.id),
        },
    )
    .await;
    let old_path = "/Archive/Telegram/Documents/old.pdf";
    let kept_path = "/Archive/Telegram/Documents/guide.pdf";
    eventually("both channel documents in the mapped folder", || async {
        volume.stat(old_path).is_ok() && volume.stat(kept_path).is_ok()
    })
    .await;
    eventually("the mapped folder sync status", || async {
        matches!(
            ok(
                &fx.agent,
                RequestBody::ListFolderChannels {
                    drive: drive.id.clone(),
                },
            )
            .await,
            ResponseBody::FolderChannels { mappings, .. }
                if mappings.iter().any(|mapping| {
                    mapping.folder == "/Archive"
                        && mapping.remote_file_count == 2
                        && mapping.sync_state == FolderSyncState::Synced
                })
        )
    })
    .await;
    assert!(volume.stat(kept_path).unwrap().readonly);
    let handle = volume.open_file(kept_path).unwrap();
    assert_eq!(volume.read(handle, 0, 100).await.unwrap(), b"channel bytes");
    volume.close(handle).unwrap();

    fx.transport
        .delete_messages(channel.channel, &[removed_message])
        .await
        .unwrap();
    ok(
        &fx.agent,
        RequestBody::ListFolderChannels {
            drive: drive.id.clone(),
        },
    )
    .await;
    eventually("the remote deletion in the mapped folder", || async {
        volume.stat(old_path).is_err() && volume.stat(kept_path).is_ok()
    })
    .await;

    volume.rename("/Archive", "/Library", false).unwrap();
    let mappings = ok(
        &fx.agent,
        RequestBody::ListFolderChannels {
            drive: drive.id.clone(),
        },
    )
    .await;
    assert!(matches!(
        mappings,
        ResponseBody::FolderChannels { mappings, .. }
            if mappings.iter().any(|mapping| mapping.folder == "/Library")
    ));
    eventually(
        "the mapped channel title to follow the folder rename",
        || async {
            fx.transport
                .list_dialogs()
                .await
                .unwrap()
                .iter()
                .any(|dialog| dialog.id == channel.channel.id && dialog.title == "Library")
        },
    )
    .await;
    assert!(volume.stat("/Library/Telegram/Documents/guide.pdf").is_ok());

    let deletes_before_folder_removal = fx.transport.calls("delete_messages");
    volume.delete("/Library").unwrap();
    assert!(volume.stat("/Library").is_err());
    assert_eq!(
        fx.transport.calls("delete_messages"),
        deletes_before_folder_removal
    );
    assert_eq!(
        fx.transport
            .document_bytes(channel.channel.id, kept_message),
        Some(b"channel bytes".to_vec()),
        "removing the local folder leaves the selected Telegram channel data intact"
    );
    fx.agent.shutdown().await;
}

/// Routing saved by older releases names the folder but has no `node_id`.
#[tokio::test]
async fn unlinking_a_legacy_folder_route_removes_its_telegram_folder() {
    let mut timings = fast();
    timings.remote_check_every = Duration::from_millis(100);
    let fx = fixture(timings.clone(), true).await;
    let drive = add(&fx.agent, "shared", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    volume.mkdir("/Archive").unwrap();
    let channel = fx.transport.seed_channel("Archive", "mapped channel");
    fx.transport.seed_document_with_mime(
        channel.channel.id,
        "guide.pdf",
        "application/pdf",
        b"channel bytes".to_vec(),
    );
    let link = |chat_id| RequestBody::SetFolderChannel {
        drive: drive.id.clone(),
        folder: "/Archive".into(),
        chat_id,
    };
    ok(&fx.agent, link(Some(channel.channel.id))).await;
    let path = "/Archive/Telegram/Documents/guide.pdf";
    eventually("the channel document in the mapped folder", || async {
        volume.stat(path).is_ok()
    })
    .await;
    drop(volume);
    fx.mounter.mounted.lock().unwrap().clear();
    fx.agent.shutdown().await;

    let mut records = load_drives(&fx.paths.drives_file()).unwrap();
    for route in records[0].folder_channels.values_mut() {
        route.node_id = None;
    }
    save_drives(&fx.paths.drives_file(), &records).unwrap();

    let (restarted, mounter) = build(&fx.paths, &fx.transport, timings);
    restarted.start().await;
    mount(&restarted, &drive.id).await;
    let volume = mounter.mounted.lock().unwrap()[0].1.clone();
    assert!(volume.stat(path).is_ok());
    ok(&restarted, link(None)).await;
    assert!(volume.stat("/Archive/Telegram").is_err());
    assert!(volume.stat("/Archive").is_ok());
    restarted.shutdown().await;
}

/// The route change is saved first: stopped before the folder is removed, the next mount
/// must still remove it.
#[tokio::test]
async fn an_unlink_stopped_before_its_cleanup_is_finished_by_the_next_mount() {
    let mut timings = fast();
    timings.remote_check_every = Duration::from_millis(100);
    let fx = fixture(timings, true).await;
    let drive = add(&fx.agent, "shared", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    volume.mkdir("/Archive").unwrap();
    let channel = fx.transport.seed_channel("Archive", "mapped channel");
    fx.transport.seed_document_with_mime(
        channel.channel.id,
        "guide.pdf",
        "application/pdf",
        b"channel bytes".to_vec(),
    );
    let link = |chat_id| RequestBody::SetFolderChannel {
        drive: drive.id.clone(),
        folder: "/Archive".into(),
        chat_id,
    };
    ok(&fx.agent, link(Some(channel.channel.id))).await;
    let path = "/Archive/Telegram/Documents/guide.pdf";
    eventually("the channel document in the mapped folder", || async {
        volume.stat(path).is_ok()
    })
    .await;

    // the catalog refuses the removal, as if the agent stopped right after saving the route
    let catalog = fx.paths.volume_dir(&drive.id).join("catalog.db");
    let catalog = rusqlite::Connection::open(catalog).unwrap();
    catalog
        .execute_batch(
            "CREATE TRIGGER stop_removal BEFORE DELETE ON remote_view_files
             BEGIN SELECT RAISE(ABORT, 'stopped'); END",
        )
        .unwrap();
    assert!(fx.agent.handle(link(None)).await.is_err());
    assert!(volume.stat(path).is_ok());
    let records = load_drives(&fx.paths.drives_file()).unwrap();
    assert!(records[0].folder_channels.is_empty());
    assert_eq!(
        records[0].pending_remote_view_removals,
        [format!("node:{}", volume.stat("/Archive").unwrap().id)]
    );
    catalog.execute_batch("DROP TRIGGER stop_removal").unwrap();

    ok(
        &fx.agent,
        RequestBody::Unmount {
            drive: drive.id.clone(),
        },
    )
    .await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[1].1.clone();
    assert!(volume.stat("/Archive/Telegram").is_err());
    assert!(volume.stat("/Archive").is_ok());
    let records = load_drives(&fx.paths.drives_file()).unwrap();
    assert!(records[0].pending_remote_view_removals.is_empty());

    // a removal that completes leaves no intent behind
    ok(&fx.agent, link(Some(channel.channel.id))).await;
    eventually("the folder linked again", || async {
        volume.stat(path).is_ok()
    })
    .await;
    ok(&fx.agent, link(None)).await;
    assert!(volume.stat("/Archive/Telegram").is_err());
    let records = load_drives(&fx.paths.drives_file()).unwrap();
    assert!(records[0].pending_remote_view_removals.is_empty());
    fx.agent.shutdown().await;
}

/// A route with a `node_id` belongs to that folder, not to whatever reuses its name.
#[tokio::test]
async fn a_recreated_folder_does_not_receive_the_deleted_folders_channel() {
    let mut timings = fast();
    timings.remote_check_every = Duration::from_millis(100);
    let fx = fixture(timings, true).await;
    let drive = add(&fx.agent, "shared", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    volume.mkdir("/Archive").unwrap();
    let channel = fx.transport.seed_channel("Archive", "mapped channel");
    fx.transport.seed_document_with_mime(
        channel.channel.id,
        "guide.pdf",
        "application/pdf",
        b"channel bytes".to_vec(),
    );
    ok(
        &fx.agent,
        RequestBody::SetFolderChannel {
            drive: drive.id.clone(),
            folder: "/Archive".into(),
            chat_id: Some(channel.channel.id),
        },
    )
    .await;
    let path = "/Archive/Telegram/Documents/guide.pdf";
    eventually("the channel document in the mapped folder", || async {
        volume.stat(path).is_ok()
    })
    .await;

    volume.delete("/Archive").unwrap();
    volume.mkdir("/Archive").unwrap();
    // two more listings: at least one whole pass ran against the new folder
    let listed = fx.transport.calls("list_documents");
    eventually("two more sync passes", || async {
        fx.transport.calls("list_documents") >= listed + 2
    })
    .await;
    assert!(volume.stat("/Archive/Telegram").is_err());
    fx.agent.shutdown().await;
}

/// A title change that never answers must not stop the rest of the sync.
#[tokio::test(start_paused = true)]
async fn a_stalled_channel_rename_does_not_stop_the_folder_sync() {
    let mut timings = fast();
    timings.remote_check_every = Duration::from_millis(100);
    let fx = fixture(timings, true).await;
    let drive = add(&fx.agent, "shared", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    volume.mkdir("/Archive").unwrap();
    let channel = fx.transport.seed_channel("Archive", "mapped channel");
    let seed = |name: &str| {
        fx.transport.seed_document_with_mime(
            channel.channel.id,
            name,
            "application/pdf",
            b"channel bytes".to_vec(),
        )
    };
    seed("first.pdf");
    ok(
        &fx.agent,
        RequestBody::SetFolderChannel {
            drive: drive.id.clone(),
            folder: "/Archive".into(),
            chat_id: Some(channel.channel.id),
        },
    )
    .await;
    eventually("the first document", || async {
        volume.stat("/Archive/Telegram/Documents/first.pdf").is_ok()
    })
    .await;

    fx.transport.never_answer_next_call("set_title");
    volume.rename("/Archive", "/Library", false).unwrap();
    seed("second.pdf");
    // the pass that lists this one goes on to rename the channel, and stalls there
    eventually("the pass that renames", || async {
        volume
            .stat("/Library/Telegram/Documents/second.pdf")
            .is_ok()
    })
    .await;
    seed("third.pdf");
    eventually("a later document past the stalled rename", || async {
        volume.stat("/Library/Telegram/Documents/third.pdf").is_ok()
    })
    .await;
    fx.agent.shutdown().await;
}

/// The unfinished cleanup follows the folder, not the path it had when it was unlinked.
#[tokio::test]
async fn a_folder_renamed_before_the_cleanup_still_loses_its_telegram_folder() {
    let mut timings = fast();
    timings.remote_check_every = Duration::from_millis(100);
    let fx = fixture(timings, true).await;
    let drive = add(&fx.agent, "shared", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    volume.mkdir("/Archive").unwrap();
    let channel = fx.transport.seed_channel("Archive", "mapped channel");
    fx.transport.seed_document_with_mime(
        channel.channel.id,
        "guide.pdf",
        "application/pdf",
        b"channel bytes".to_vec(),
    );
    let link = |folder: &str, chat_id| RequestBody::SetFolderChannel {
        drive: drive.id.clone(),
        folder: folder.into(),
        chat_id,
    };
    ok(&fx.agent, link("/Archive", Some(channel.channel.id))).await;
    eventually("the channel document in the mapped folder", || async {
        volume.stat("/Archive/Telegram/Documents/guide.pdf").is_ok()
    })
    .await;

    let catalog = fx.paths.volume_dir(&drive.id).join("catalog.db");
    let catalog = rusqlite::Connection::open(catalog).unwrap();
    catalog
        .execute_batch(
            "CREATE TRIGGER stop_removal BEFORE DELETE ON remote_view_files
             BEGIN SELECT RAISE(ABORT, 'stopped'); END",
        )
        .unwrap();
    assert!(fx.agent.handle(link("/Archive", None)).await.is_err());
    catalog.execute_batch("DROP TRIGGER stop_removal").unwrap();
    volume.rename("/Archive", "/Library", false).unwrap();

    ok(
        &fx.agent,
        RequestBody::Unmount {
            drive: drive.id.clone(),
        },
    )
    .await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[1].1.clone();
    assert!(volume.stat("/Library/Telegram").is_err());
    assert!(volume.stat("/Library").is_ok());
    fx.agent.shutdown().await;
}

/// An error must mean the chat is still imported, so the same removal can be asked again.
#[tokio::test]
async fn a_failed_folder_cleanup_leaves_the_import_to_be_removed_again() {
    let fx = fixture_with_write_settings(fast(), r#"{"language":"pt-BR"}"#).await;
    let drive = add(&fx.agent, "imports", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let dialog = fx.transport.seed_group("Reference group");
    fx.transport
        .seed_document(dialog.id, "reference.txt", b"remote".to_vec());
    let root = format!("/Canais/Reference group ({})", dialog.id);
    ok(
        &fx.agent,
        RequestBody::ImportChat {
            chat_id: dialog.id,
            options: Default::default(),
        },
    )
    .await;
    eventually("the imported file", || async {
        volume
            .stat(&format!("{root}/Documents/reference.txt"))
            .is_ok()
    })
    .await;

    let catalog = fx.paths.volume_dir(&drive.id).join("catalog.db");
    let catalog = rusqlite::Connection::open(catalog).unwrap();
    catalog
        .execute_batch(
            "CREATE TRIGGER stop_removal BEFORE DELETE ON remote_view_files
             BEGIN SELECT RAISE(ABORT, 'stopped'); END",
        )
        .unwrap();
    let remove = RequestBody::RemoveImportedChat { chat_id: dialog.id };
    assert!(fx.agent.handle(remove.clone()).await.is_err());
    let ResponseBody::ImportedChats { drives: chats } =
        ok(&fx.agent, RequestBody::ListImportedChats).await
    else {
        panic!("not a chat list")
    };
    assert!(chats.iter().any(|chat| chat.id == dialog.id), "{chats:?}");

    catalog.execute_batch("DROP TRIGGER stop_removal").unwrap();
    ok(&fx.agent, remove).await;
    assert!(volume.stat(&root).is_err());
    let records = load_drives(&fx.paths.drives_file()).unwrap();
    assert!(records[0].pending_remote_view_removals.is_empty());
    fx.agent.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn snapshot_interval_setting_updates_the_live_scheduler_and_survives_restart() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "scheduled", "X:").await;
    assert_eq!(drive.last_snapshot_at_ms, None);
    mount(&fx.agent, &drive.id).await;
    let baseline = fx.transport.calls("send_text");

    let updated = ok(
        &fx.agent,
        RequestBody::SetSnapshotInterval {
            drive: drive.id.clone(),
            interval_secs: 7_200,
            daily_at: None,
        },
    )
    .await;
    assert!(matches!(
        updated,
        ResponseBody::Drive(DriveInfo {
            snapshot_interval_secs: 7_200,
            ..
        })
    ));
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(7_199)).await;
    tokio::task::yield_now().await;
    assert_eq!(fx.transport.calls("send_text"), baseline);
    tokio::time::advance(Duration::from_secs(1)).await;
    eventually("the configured snapshot interval", || async {
        fx.transport.calls("send_text") > baseline
    })
    .await;
    let ResponseBody::Drives { drives } = ok(&fx.agent, RequestBody::ListDrives).await else {
        panic!()
    };
    assert!(
        drives[0].last_snapshot_at_ms.is_some(),
        "the scheduled backup time should be reported"
    );
    fx.agent.shutdown().await;

    let (restarted, _) = build(&fx.paths, &fx.transport, fast());
    let ResponseBody::Drives { drives } = ok(&restarted, RequestBody::ListDrives).await else {
        panic!()
    };
    assert_eq!(drives[0].snapshot_interval_secs, 7_200);
    assert!(
        drives[0].last_snapshot_at_ms.is_some(),
        "the last backup time should survive an agent restart"
    );
    restarted.shutdown().await;
}

#[tokio::test]
async fn folder_channel_routes_uploads_and_restore_on_a_new_pc() {
    let owner = fixture(fast(), true).await;
    let drive = add(&owner.agent, "shared", "X:").await;
    mount(&owner.agent, &drive.id).await;
    let volume = owner.mounter.mounted.lock().unwrap()[0].1.clone();
    volume.mkdir("/Archive").unwrap();
    volume.mkdir("/Archive/Sub").unwrap();
    let archive = owner
        .transport
        .seed_channel("Archive", "existing user channel");
    let primary =
        telefs_agent::drive::load_drives(&owner.paths.drives_file()).unwrap()[0].channel_id;

    let available = match ok(&owner.agent, RequestBody::ListAvailableChats).await {
        ResponseBody::AvailableChats { chats } => chats,
        other => panic!("{other:?}"),
    };
    let selected = available
        .into_iter()
        .find(|chat| chat.title == "Archive")
        .unwrap();
    let mapped = ok(
        &owner.agent,
        RequestBody::SetFolderChannel {
            drive: drive.id.clone(),
            folder: "/Archive".into(),
            chat_id: Some(selected.id),
        },
    )
    .await;
    assert!(matches!(mapped, ResponseBody::FolderChannels { .. }));
    let h = volume.create("/Archive/Sub/file.txt").unwrap();
    volume.write(h, 0, b"routed folder bytes").await.unwrap();
    volume.close(h).unwrap();
    settled(&owner.agent, &drive.id).await;
    assert!(
        owner
            .transport
            .message_ids(archive.channel.id)
            .iter()
            .any(|id| owner
                .transport
                .document_bytes(archive.channel.id, *id)
                .is_some_and(|bytes| bytes == b"routed folder bytes"))
    );
    assert!(!owner.transport.message_ids(primary).iter().any(|id| {
        owner
            .transport
            .document_bytes(primary, *id)
            .is_some_and(|bytes| bytes == b"routed folder bytes")
    }));
    ok(
        &owner.agent,
        RequestBody::SnapshotNow {
            drive: drive.id.clone(),
        },
    )
    .await;
    owner.agent.shutdown().await;

    let new_pc = tempfile::tempdir().unwrap();
    let paths = Paths::new(new_pc.path().join("agent"));
    let (agent, mounter) = build(&paths, &owner.transport, fast());
    agent.start().await;
    let adopted = match ok(
        &agent,
        RequestBody::AddDrive(AddDrive {
            name: "shared".into(),
            channel: Some(primary),
            options: opts("Y:"),
        }),
    )
    .await
    {
        ResponseBody::Drive(d) => d,
        other => panic!("{other:?}"),
    };
    mount(&agent, &adopted.id).await;
    let restored = mounter.mounted.lock().unwrap()[0].1.clone();
    let h = restored.open_file("/Archive/Sub/file.txt").unwrap();
    assert_eq!(
        restored.read(h, 0, 100).await.unwrap(),
        b"routed folder bytes"
    );
    agent.shutdown().await;
}

#[tokio::test]
async fn folder_channel_mapping_follows_renames_without_binding_a_reused_name() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "routed", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    volume.mkdir("/Archive").unwrap();
    let archive = fx
        .transport
        .seed_channel("Archive", "selected existing channel");
    let primary = telefs_agent::drive::load_drives(&fx.paths.drives_file()).unwrap()[0].channel_id;
    let chats = match ok(&fx.agent, RequestBody::ListAvailableChats).await {
        ResponseBody::AvailableChats { chats } => chats,
        other => panic!("{other:?}"),
    };
    let selected = chats
        .into_iter()
        .find(|chat| chat.title == "Archive")
        .unwrap();
    ok(
        &fx.agent,
        RequestBody::SetFolderChannel {
            drive: drive.id.clone(),
            folder: "/Archive".into(),
            chat_id: Some(selected.id),
        },
    )
    .await;

    volume.rename("/Archive", "/Renamed", false).unwrap();
    volume.mkdir("/Archive").unwrap();
    write_file(&volume, "/Renamed/keeps-route.txt", b"renamed root route").await;
    write_file(&volume, "/Archive/uses-primary.txt", b"new root is unbound").await;
    settled(&fx.agent, &drive.id).await;

    let contains = |channel: i64, bytes: &[u8]| {
        fx.transport.message_ids(channel).iter().any(|id| {
            fx.transport
                .document_bytes(channel, *id)
                .is_some_and(|body| body == bytes)
        })
    };
    assert!(contains(archive.channel.id, b"renamed root route"));
    assert!(!contains(primary, b"renamed root route"));
    assert!(contains(primary, b"new root is unbound"));
    assert!(!contains(archive.channel.id, b"new root is unbound"));
    assert!(matches!(
        ok(
            &fx.agent,
            RequestBody::ListFolderChannels {
                drive: drive.id.clone(),
            },
        )
        .await,
        ResponseBody::FolderChannels { mappings, .. }
            if mappings.iter().any(|mapping| mapping.folder == "/Renamed")
                && mappings.iter().all(|mapping| mapping.folder != "/Archive")
    ));
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn remapping_a_renamed_folder_replaces_its_old_node_route() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "routed", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    volume.mkdir("/Archive").unwrap();
    let first_channel = fx.transport.seed_channel("first", "first route").channel;
    let second_channel = fx.transport.seed_channel("second", "second route").channel;
    let chats = match ok(&fx.agent, RequestBody::ListAvailableChats).await {
        ResponseBody::AvailableChats { chats } => chats,
        other => panic!("{other:?}"),
    };
    let first_chat = chats.iter().find(|item| item.title == "first").unwrap().id;
    assert_eq!(first_chat, first_channel.id);
    ok(
        &fx.agent,
        RequestBody::SetFolderChannel {
            drive: drive.id.clone(),
            folder: "/Archive".into(),
            chat_id: Some(first_chat),
        },
    )
    .await;

    volume.rename("/Archive", "/Alpha", false).unwrap();
    let second_chat = chats.iter().find(|item| item.title == "second").unwrap().id;
    assert_eq!(second_chat, second_channel.id);
    ok(
        &fx.agent,
        RequestBody::SetFolderChannel {
            drive: drive.id.clone(),
            folder: "/Alpha".into(),
            chat_id: Some(second_chat),
        },
    )
    .await;
    write_file(&volume, "/Alpha/new-route.txt", b"route must change").await;
    settled(&fx.agent, &drive.id).await;

    let has_file = |channel: i64| {
        fx.transport.message_ids(channel).iter().any(|id| {
            fx.transport
                .document_bytes(channel, *id)
                .is_some_and(|bytes| bytes == b"route must change")
        })
    };
    assert!(has_file(second_channel.id));
    assert!(!has_file(first_channel.id));
    let ResponseBody::FolderChannels { mappings, .. } = ok(
        &fx.agent,
        RequestBody::ListFolderChannels {
            drive: drive.id.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(mappings.len(), 1);
    assert_eq!(mappings[0].folder, "/Alpha");
    assert_eq!(mappings[0].channel_id, second_channel.id);
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn a_newer_remote_snapshot_keeps_the_local_edit_as_a_conflict_copy() {
    let base = fixture(fast(), true).await;
    let original = add(&base.agent, "shared", "X:").await;
    mount(&base.agent, &original.id).await;
    let original_volume = base.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&original_volume, "/base.txt", b"common base").await;
    settled(&base.agent, &original.id).await;
    ok(
        &base.agent,
        RequestBody::SnapshotNow {
            drive: original.id.clone(),
        },
    )
    .await;
    let primary =
        telefs_agent::drive::load_drives(&base.paths.drives_file()).unwrap()[0].channel_id;

    let first_dir = tempfile::tempdir().unwrap();
    let first_paths = Paths::new(first_dir.path().join("agent"));
    let mut first_timings = fast();
    first_timings.remote_check_every = Duration::from_millis(20);
    let (first, first_mounter) = build(&first_paths, &base.transport, first_timings);
    first.start().await;
    let first_drive = match ok(
        &first,
        RequestBody::AddDrive(AddDrive {
            name: "shared-first".into(),
            channel: Some(primary),
            options: opts("Y:"),
        }),
    )
    .await
    {
        ResponseBody::Drive(drive) => drive,
        other => panic!("{other:?}"),
    };
    mount(&first, &first_drive.id).await;
    let second_dir = tempfile::tempdir().unwrap();
    let second_paths = Paths::new(second_dir.path().join("agent"));
    let (second, second_mounter) = build(&second_paths, &base.transport, fast());
    second.start().await;
    let second_drive = match ok(
        &second,
        RequestBody::AddDrive(AddDrive {
            name: "shared-second".into(),
            channel: Some(primary),
            options: opts("Z:"),
        }),
    )
    .await
    {
        ResponseBody::Drive(drive) => drive,
        other => panic!("{other:?}"),
    };
    mount(&second, &second_drive.id).await;

    // Both clients loaded the same base. The second publishes first.
    let first_volume = first_mounter.mounted.lock().unwrap()[0].1.clone();
    let second_volume = second_mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&first_volume, "/local-edit.txt", b"local edit to preserve").await;
    write_file(&second_volume, "/remote-edit.txt", b"newer remote edit").await;
    settled(&first, &first_drive.id).await;
    settled(&second, &second_drive.id).await;
    ok(
        &second,
        RequestBody::SnapshotNow {
            drive: second_drive.id.clone(),
        },
    )
    .await;

    let conflict_root = first_paths.drive_dir(&first_drive.id).join("conflicts");
    eventually(
        "the remote snapshot watcher to preserve the local catalog",
        || async { conflict_root.exists() },
    )
    .await;
    let conflict_copy_count = || {
        std::fs::read_dir(&conflict_root)
            .map(|entries| {
                entries
                    .filter_map(|entry| entry.ok())
                    .filter(|entry| entry.path().join("catalog.db").exists())
                    .count()
            })
            .unwrap_or_default()
    };
    eventually("a complete initial conflict copy", || async {
        conflict_copy_count() > 0
    })
    .await;
    let copies_before_unchanged_checks = conflict_copy_count();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        conflict_copy_count(),
        copies_before_unchanged_checks,
        "repeated checks without catalog or route changes should reuse the conflict copy"
    );

    let head_posts_before_conflict = base.transport.calls("send_text");
    let result = first
        .handle(RequestBody::SnapshotNow {
            drive: first_drive.id.clone(),
        })
        .await
        .unwrap_err();
    assert_eq!(result.code, ErrorCode::Conflict);
    assert_eq!(
        base.transport.calls("send_text"),
        head_posts_before_conflict,
        "the stale client does not publish a replacement head"
    );

    first_volume
        .rename("/local-edit.txt", "/renamed-local-edit.txt", false)
        .unwrap();
    let conflict_options = DriveOptions {
        cache_limit: 1 << 20,
        ..opts("X:")
    };
    let conflict_catalog = |path: &std::path::Path| {
        Volume::open(
            path,
            Arc::new(TelegramStorage::new(
                base.transport.clone(),
                telefs_telegram::transport::ChannelRef {
                    id: primary,
                    access_hash: primary * 7,
                },
                telefs_telegram::storage::StorageConfig::default(),
                tokio_util::sync::CancellationToken::new(),
            )),
            telefs_agent::drive::volume_config(&conflict_options, path, "conflict"),
        )
        .unwrap()
    };
    eventually(
        "a conflict copy containing the metadata-only rename",
        || async {
            std::fs::read_dir(&conflict_root).ok().is_some_and(|dirs| {
                dirs.filter_map(|entry| entry.ok()).any(|entry| {
                    let path = entry.path();
                    path.join("catalog.db").exists()
                        && conflict_catalog(&path)
                            .stat("/renamed-local-edit.txt")
                            .is_ok()
                })
            })
        },
    )
    .await;

    let conflict_dirs: Vec<_> = std::fs::read_dir(&conflict_root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert!(conflict_dirs.len() >= 2);
    let old_catalog = conflict_dirs
        .iter()
        .find(|path| conflict_catalog(path).stat("/local-edit.txt").is_ok())
        .unwrap();
    let refreshed_catalog = conflict_dirs
        .iter()
        .find(|path| {
            conflict_catalog(path)
                .stat("/renamed-local-edit.txt")
                .is_ok()
        })
        .unwrap();
    assert_ne!(old_catalog, refreshed_catalog);
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(old_catalog.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["complete"], true);
    assert_ne!(
        manifest["base_head_message_id"],
        manifest["remote_head_message_id"]
    );
    let conflict_volume = conflict_catalog(old_catalog);
    let h = conflict_volume.open_file("/local-edit.txt").unwrap();
    assert_eq!(
        conflict_volume.read(h, 0, 100).await.unwrap(),
        b"local edit to preserve"
    );
    conflict_volume.close(h).unwrap();
    assert!(conflict_volume.open_file("/remote-edit.txt").is_err());

    let attribute_handle = first_volume.open_file("/renamed-local-edit.txt").unwrap();
    first_volume
        .set_times(attribute_handle, None, None, Some(987_654_321))
        .unwrap();
    eventually(
        "a conflict copy with only the access-time change",
        || async {
            std::fs::read_dir(&conflict_root).ok().is_some_and(|dirs| {
                dirs.filter_map(|entry| entry.ok()).any(|entry| {
                    let path = entry.path();
                    path.join("catalog.db").exists()
                        && conflict_catalog(&path)
                            .stat("/renamed-local-edit.txt")
                            .is_ok_and(|node| node.atime_ms == 987_654_321)
                })
            })
        },
    )
    .await;
    let copies_after_atime = conflict_copy_count();

    first_volume.set_readonly(attribute_handle, true).unwrap();
    eventually("a conflict copy with only the read-only change", || async {
        std::fs::read_dir(&conflict_root).ok().is_some_and(|dirs| {
            dirs.filter_map(|entry| entry.ok()).any(|entry| {
                let path = entry.path();
                path.join("catalog.db").exists()
                    && conflict_catalog(&path)
                        .stat("/renamed-local-edit.txt")
                        .is_ok_and(|node| node.readonly)
            })
        })
    })
    .await;
    assert!(
        conflict_copy_count() > copies_after_atime,
        "a read-only-only change must use a new conflict identity"
    );
    first_volume.close(attribute_handle).unwrap();

    base.agent.shutdown().await;
    first.shutdown().await;
    second.shutdown().await;
}

#[tokio::test]
async fn a_crash_after_publish_reconciles_its_pending_local_snapshot() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "snapshot recovery", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/base.txt", b"base").await;
    settled(&fx.agent, &drive.id).await;
    ok(
        &fx.agent,
        RequestBody::SnapshotNow {
            drive: drive.id.clone(),
        },
    )
    .await;

    let record = telefs_agent::drive::load_drives(&fx.paths.drives_file()).unwrap()[0].clone();
    let storage = TelegramStorage::new(
        fx.transport.clone(),
        telefs_telegram::transport::ChannelRef {
            id: record.channel_id,
            access_hash: record.access_hash,
        },
        telefs_telegram::storage::StorageConfig::default(),
        tokio_util::sync::CancellationToken::new(),
    );
    let store = telefs_telegram::snapshot::SnapshotStore::new(storage, None);
    let (base_head_id, _) = store.latest().await.unwrap().unwrap();
    let base_catalog_hash = blake3::hash(&store.restore().await.unwrap())
        .to_hex()
        .to_string();

    write_file(&volume, "/new.txt", b"published before the simulated crash").await;
    settled(&fx.agent, &drive.id).await;
    ok(
        &fx.agent,
        RequestBody::SnapshotNow {
            drive: drive.id.clone(),
        },
    )
    .await;
    let (published_head_id, _) = store.latest().await.unwrap().unwrap();
    assert_ne!(published_head_id, base_head_id);
    let published_bytes = store.restore().await.unwrap();
    let hash = blake3::hash(&published_bytes).to_hex().to_string();
    let drive_root = fx.paths.drive_dir(&drive.id);
    std::fs::write(
        drive_root.join(BACKUP_CURSOR),
        serde_json::to_vec(&serde_json::json!({
            "head_message_id": base_head_id,
            "catalog_hash": base_catalog_hash,
            "observed_remote_head_id": null,
            "conflict_catalog_hash": null,
            "conflict_confirmed_bytes": null,
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        drive_root.join(BACKUP_PENDING),
        serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "base_head_id": base_head_id,
            "export_ms": 123,
            "catalog_hash": hash,
        }))
        .unwrap(),
    )
    .unwrap();

    let response = ok(
        &fx.agent,
        RequestBody::SnapshotNow {
            drive: drive.id.clone(),
        },
    )
    .await;
    assert!(matches!(response, ResponseBody::Snapshot(_)));
    assert!(
        !drive_root.join("conflicts").exists(),
        "the local copy of its own published snapshot must not be reported as a conflict"
    );
    fx.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_head_fork_after_pin_keeps_its_snapshot_parts_protected() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "snapshot fork", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/file.txt", b"published by both PCs").await;
    settled(&fx.agent, &drive.id).await;

    let catalog_path = fx._dir.path().join("competing-pc-catalog.db");
    volume.export_catalog(&catalog_path).unwrap();
    let catalog = std::fs::read(&catalog_path).unwrap();

    let (pinned, release) = fx.transport.pause_next_call("pin_message");
    let (agent, id) = (fx.agent.clone(), drive.id.clone());
    let publishing =
        tokio::spawn(async move { agent.handle(RequestBody::SnapshotNow { drive: id }).await });
    pinned.notified().await;

    let record = load_drives(&fx.paths.drives_file()).unwrap()[0].clone();
    let storage = TelegramStorage::new(
        fx.transport.clone(),
        ChannelRef {
            id: record.channel_id,
            access_hash: record.access_hash,
        },
        StorageConfig::default(),
        CancellationToken::new(),
    );
    SnapshotStore::new(storage, None)
        .publish(&catalog, 1)
        .await
        .unwrap();

    overwrite(&volume, "/file.txt", b"new local version").await;
    settled(&fx.agent, &drive.id).await;
    release.notify_one();
    assert!(publishing.await.unwrap().is_err());

    volume.purge_tombstones().unwrap();
    assert_eq!(
        volume.process_deletions(100).await.unwrap(),
        0,
        "the forked snapshot still needs the previous file parts"
    );
    let ledger =
        telefs_agent::snapshots::Ledger::load(&fx.paths.drive_dir(&drive.id).join(BACKUP_LEDGER));
    assert!(ledger.pending.is_some(), "the head fork is not reconciled");
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn drives_need_a_login_and_unique_mount_points() {
    let fx = fixture(fast(), false).await;
    let e = fx
        .agent
        .handle(RequestBody::AddDrive(AddDrive {
            name: "n".into(),
            channel: None,
            options: opts("X:"),
        }))
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::Unauthenticated);

    fx.transport.set_authorized(true);
    fx.agent.start().await;
    add(&fx.agent, "a", "X:").await;
    let e = fx
        .agent
        .handle(RequestBody::AddDrive(AddDrive {
            name: "b".into(),
            channel: None,
            options: opts("x:"),
        }))
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::Conflict);
    let e = fx
        .agent
        .handle(RequestBody::Mount {
            drive: "nope".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::NotFound);
}

#[tokio::test]
async fn drives_survive_a_restart_and_auto_mount() {
    let fx = fixture(fast(), true).await;
    let mut o = opts("X:");
    o.auto_mount = true;
    let ResponseBody::Drive(d) = ok(
        &fx.agent,
        RequestBody::AddDrive(AddDrive {
            name: "auto".into(),
            channel: None,
            options: o,
        }),
    )
    .await
    else {
        panic!()
    };
    fx.agent.shutdown().await;

    let (agent2, mounter2) = build(&fx.paths, &fx.transport, fast());
    let ResponseBody::Drives { drives: list } = ok(&agent2, RequestBody::ListDrives).await else {
        panic!()
    };
    assert_eq!(list.len(), 1);
    assert_eq!(
        (list[0].id.as_str(), list[0].state),
        (d.id.as_str(), DriveState::Stopped)
    );
    agent2.start().await;
    assert_eq!(
        mounter2.mounted.lock().unwrap().len(),
        1,
        "auto_mount drive is mounted at start"
    );
    agent2.shutdown().await;
}

/// After a restart, an auto-mount drive whose password this PC remembers needs nothing from the
/// user: it mounts, so what was waiting to upload goes on.
#[tokio::test]
async fn a_remembered_encrypted_drive_auto_mounts_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("agent"));
    let transport = Arc::new(FakeTransport::new());
    transport.set_authorized(true);
    let secrets = Arc::new(MemorySecretStore::new());
    let start = || async {
        let mounter = FakeMounter::default();
        let agent = Agent::new(AgentDeps {
            transport: transport.clone(),
            creds: ApiCreds {
                api_id: 12345,
                api_hash: "0123456789abcdef0123456789abcdef".into(),
            },
            secrets: secrets.clone(),
            mounter: mounter.clone(),
            paths: paths.clone(),
            timings: fast(),
        })
        .unwrap();
        agent.start().await;
        (agent, mounter)
    };

    let (agent, _) = start().await;
    let mut o = opts("X:");
    o.auto_mount = true;
    o.remember_password = true;
    let ResponseBody::Drive(d) = ok(
        &agent,
        RequestBody::AddDrive(AddDrive {
            name: "secret".into(),
            channel: None,
            options: o,
        }),
    )
    .await
    else {
        panic!()
    };
    ok(
        &agent,
        RequestBody::SetEncryption {
            drive: d.id,
            enabled: true,
            password: Secret::new("password1"),
            hint: None,
        },
    )
    .await;
    agent.shutdown().await;

    let (agent, mounter) = start().await;
    assert_eq!(
        mounter.mounted.lock().unwrap().len(),
        1,
        "the remembered drive is mounted at start"
    );
    agent.shutdown().await;
}

/// A saved login that cannot be checked because the PC is offline is retried in the background
/// (without holding up the start) and the auto-mount drives mount once Telegram answers.
#[tokio::test]
async fn an_offline_start_keeps_checking_the_saved_login_and_then_mounts() {
    let fx = fixture(fast(), true).await;
    let mut o = opts("X:");
    o.auto_mount = true;
    ok(
        &fx.agent,
        RequestBody::AddDrive(AddDrive {
            name: "auto".into(),
            channel: None,
            options: o,
        }),
    )
    .await;
    fx.agent.shutdown().await;

    let checks_before = fx.transport.calls("is_authorized");
    fx.transport
        .fail_next("is_authorized", 2, TgError::Io("no network".into()));
    let (agent2, mounter2) = build(&fx.paths, &fx.transport, fast());
    agent2.start().await; // returns at once: the IPC server must not wait for the network
    assert!(
        mounter2.mounted.lock().unwrap().is_empty(),
        "nothing mounts while offline"
    );
    assert_eq!(
        ok(&agent2, RequestBody::AuthStatus).await,
        ResponseBody::Auth(AuthInfo::Checking),
        "the window is told the saved login is still being checked, not that it is gone"
    );
    eventually("the drive mounts once the network is back", || async {
        mounter2.mounted.lock().unwrap().len() == 1
    })
    .await;
    assert_eq!(
        fx.transport.calls("is_authorized") - checks_before,
        3,
        "two failed checks, then one that works"
    );
    agent2.shutdown().await;
}

/// A rejected session (not a network problem) is not retried: that is today's behaviour.
#[tokio::test]
async fn an_auth_error_at_start_does_not_start_a_retry_loop() {
    let fx = fixture(fast(), true).await;
    let mut o = opts("X:");
    o.auto_mount = true;
    ok(
        &fx.agent,
        RequestBody::AddDrive(AddDrive {
            name: "auto".into(),
            channel: None,
            options: o,
        }),
    )
    .await;
    fx.agent.shutdown().await;

    let checks_before = fx.transport.calls("is_authorized");
    fx.transport.fail_next(
        "is_authorized",
        1,
        TgError::rpc(401, "SESSION_REVOKED", None),
    );
    let (agent2, mounter2) = build(&fx.paths, &fx.transport, fast());
    agent2.start().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        fx.transport.calls("is_authorized") - checks_before,
        1,
        "an auth error is final"
    );
    assert!(mounter2.mounted.lock().unwrap().is_empty());
    agent2.shutdown().await;
}

/// Regression (review 4895549919): concurrent registry changes are all persisted, none is
/// overwritten by an older snapshot of the map.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn concurrent_drive_adds_are_all_persisted() {
    let fx = fixture(fast(), true).await;
    fx.transport.set_latency(Duration::from_millis(25));

    let mut requests = Vec::new();
    for i in 0..24 {
        let agent = fx.agent.clone();
        requests.push(tokio::spawn(async move {
            agent
                .handle(RequestBody::AddDrive(AddDrive {
                    name: format!("drive-{i}"),
                    channel: None,
                    options: opts(&format!("M{i}:")),
                }))
                .await
        }));
    }

    for request in requests {
        request
            .await
            .unwrap()
            .expect("each concurrent drive add should succeed");
    }

    assert!(fx.transport.max_in_flight("create_channel") > 1);
    let stored = telefs_agent::drive::load_drives(&fx.paths.drives_file()).unwrap();
    assert_eq!(stored.len(), 24, "every accepted drive survives restart");
}

#[tokio::test]
async fn a_failed_add_drive_write_does_not_leave_a_ghost_drive_or_block_retry() {
    let fx = fixture(fast(), true).await;
    let save_blocker = fx.paths.drives_file().with_extension("json.tmp");
    std::fs::create_dir_all(save_blocker.parent().unwrap()).unwrap();
    std::fs::create_dir(&save_blocker).unwrap();

    let request = || {
        RequestBody::AddDrive(AddDrive {
            name: "retry me".into(),
            channel: None,
            options: opts("M:"),
        })
    };
    let error = fx.agent.handle(request()).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Internal);
    let ResponseBody::Drives { drives } = ok(&fx.agent, RequestBody::ListDrives).await else {
        panic!()
    };
    assert!(
        drives.is_empty(),
        "failed persistence must not keep the drive registered"
    );
    assert!(
        fx.transport.owned_channels().await.unwrap().is_empty(),
        "a failed add must compensate its newly created remote channel"
    );

    std::fs::remove_dir(&save_blocker).unwrap();
    let retry = fx.agent.handle(request()).await;
    assert!(
        retry.is_ok(),
        "the same add must be retryable after storage recovers"
    );
    let channels = fx.transport.owned_channels().await.unwrap();
    let stored = telefs_agent::drive::load_drives(&fx.paths.drives_file()).unwrap();
    assert_eq!(
        channels.len(),
        1,
        "only the registered drive channel remains"
    );
    assert_eq!(stored.len(), 1);
    assert_eq!(channels[0].channel.id, stored[0].channel_id);
    fx.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_add_never_deletes_a_channel_another_request_already_registered() {
    let fx = fixture(fast(), true).await;
    // Request A creates a channel and stalls right after it becomes discoverable.
    let (reached, release) = fx.transport.pause_next_create_channel();
    let agent = fx.agent.clone();
    let creating = tokio::spawn(async move {
        agent
            .handle(RequestBody::AddDrive(AddDrive {
                name: "fresh".into(),
                channel: None,
                options: opts("M1:"),
            }))
            .await
    });
    reached.notified().await;

    // Request B adopts that channel and registers it first.
    let found = fx.transport.owned_channels().await.unwrap();
    assert_eq!(found.len(), 1);
    let channel_id = found[0].channel.id;
    ok(
        &fx.agent,
        RequestBody::AddDrive(AddDrive {
            name: "adopted".into(),
            channel: Some(channel_id),
            options: opts("M2:"),
        }),
    )
    .await;

    // A resumes: its registration now conflicts and must not touch B's channel.
    release.notify_one();
    let error = creating.await.unwrap().unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    let channels = fx.transport.owned_channels().await.unwrap();
    assert_eq!(
        channels.len(),
        1,
        "the channel of the registered drive must survive the failed add"
    );
    let stored = telefs_agent::drive::load_drives(&fx.paths.drives_file()).unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].channel_id, channel_id);
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn adopting_an_existing_channel_restores_the_remote_catalog_on_first_mount() {
    fn catalog_has_keep_file(bytes: &[u8]) -> bool {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("catalog.db"), bytes).unwrap();
        Volume::open(
            root.path(),
            Arc::new(MemoryStorage::new()),
            VolumeConfig::default(),
        )
        .unwrap()
        .stat("/keep.txt")
        .is_ok()
    }

    let fx = fixture(fast(), true).await;
    let original = add(&fx.agent, "original", "X:").await;
    mount(&fx.agent, &original.id).await;
    let original_volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(
        &original_volume,
        "/keep.txt",
        b"remote catalog must survive adoption",
    )
    .await;
    settled(&fx.agent, &original.id).await;
    ok(
        &fx.agent,
        RequestBody::SnapshotNow {
            drive: original.id.clone(),
        },
    )
    .await;

    let record = telefs_agent::drive::load_drives(&fx.paths.drives_file())
        .unwrap()
        .remove(0);
    let channel = ChannelRef {
        id: record.channel_id,
        access_hash: record.access_hash,
    };
    let store = || {
        SnapshotStore::new(
            TelegramStorage::new(
                fx.transport.clone(),
                channel,
                StorageConfig::default(),
                CancellationToken::new(),
            ),
            None,
        )
    };
    let before = store().restore().await.unwrap();
    assert!(
        catalog_has_keep_file(&before),
        "the remote snapshot starts with the file"
    );

    let adopter_paths = Paths::new(fx._dir.path().join("adopter"));
    let (adopter, _) = build(&adopter_paths, &fx.transport, fast());
    adopter.start().await;
    let ResponseBody::Drive(adopted) = ok(
        &adopter,
        RequestBody::AddDrive(AddDrive {
            name: "adopted".into(),
            channel: Some(channel.id),
            options: opts("Y:"),
        }),
    )
    .await
    else {
        panic!("expected adopted drive");
    };

    let mount = adopter
        .handle(RequestBody::Mount {
            drive: adopted.id.clone(),
        })
        .await;
    if mount.is_ok() {
        ok(
            &adopter,
            RequestBody::SnapshotNow {
                drive: adopted.id.clone(),
            },
        )
        .await;
    }
    let after = store().restore().await.unwrap();
    let preserved = catalog_has_keep_file(&after);
    let mount_error = mount.err().map(|e| e.code);

    adopter.shutdown().await;
    fx.agent.shutdown().await;

    assert!(
        preserved,
        "mounting an adopted channel without restore must not publish an empty catalog"
    );
    assert_eq!(
        mount_error, None,
        "the first mount restores the remote catalog instead of starting empty"
    );
}

#[tokio::test]
async fn a_telegram_channel_cannot_back_two_local_drives() {
    let fx = fixture(fast(), true).await;
    add(&fx.agent, "first", "X:").await;
    let channel_id =
        telefs_agent::drive::load_drives(&fx.paths.drives_file()).unwrap()[0].channel_id;

    let error = fx
        .agent
        .handle(RequestBody::AddDrive(AddDrive {
            name: "duplicate".into(),
            channel: Some(channel_id),
            options: opts("Y:"),
        }))
        .await
        .unwrap_err();

    assert_eq!(error.code, ErrorCode::Conflict);
    fx.agent.shutdown().await;
}

/// The id shown by Telegram clients for a channel: `-100` followed by the raw channel id.
fn bot_api_id(raw: i64) -> i64 {
    -(1_000_000_000_000 + raw)
}

#[tokio::test]
async fn an_existing_channel_is_adopted_by_either_id_form() {
    let fx = fixture(fast(), true).await;
    add(&fx.agent, "first", "X:").await;
    let raw = telefs_agent::drive::load_drives(&fx.paths.drives_file()).unwrap()[0].channel_id;

    let adopter_paths = Paths::new(fx._dir.path().join("adopter"));
    let (adopter, _) = build(&adopter_paths, &fx.transport, fast());
    adopter.start().await;
    ok(
        &adopter,
        RequestBody::AddDrive(AddDrive {
            name: "by bot api id".into(),
            channel: Some(bot_api_id(raw)),
            options: opts("Y:"),
        }),
    )
    .await;
    let stored = telefs_agent::drive::load_drives(&adopter_paths.drives_file()).unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(
        stored[0].channel_id, raw,
        "the registry always keeps the raw channel id"
    );
    adopter.shutdown().await;
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn impossible_channel_ids_are_refused_without_panicking() {
    let fx = fixture(fast(), true).await;
    for id in [
        i64::MIN,
        i64::MIN + 1,
        i64::MAX,
        0,
        -1,
        -999_999_999_999,
        -1_000_000_000_000,
    ] {
        let error = fx
            .agent
            .handle(RequestBody::AddDrive(AddDrive {
                name: "bad id".into(),
                channel: Some(id),
                options: opts("Y:"),
            }))
            .await
            .expect_err("an impossible channel id must be refused");
        assert!(
            matches!(error.code, ErrorCode::BadRequest | ErrorCode::NotFound),
            "id {id}: {error:?}"
        );
    }
    assert!(
        telefs_agent::drive::load_drives(&fx.paths.drives_file())
            .unwrap()
            .is_empty()
    );
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn the_bot_api_form_of_a_registered_channel_is_a_duplicate() {
    let fx = fixture(fast(), true).await;
    add(&fx.agent, "first", "X:").await;
    let raw = telefs_agent::drive::load_drives(&fx.paths.drives_file()).unwrap()[0].channel_id;

    let error = fx
        .agent
        .handle(RequestBody::AddDrive(AddDrive {
            name: "duplicate".into(),
            channel: Some(bot_api_id(raw)),
            options: opts("Y:"),
        }))
        .await
        .unwrap_err();

    assert_eq!(error.code, ErrorCode::Conflict);
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn failed_drive_removal_persistence_keeps_the_drive_registered() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    let path = fx.paths.drives_file();
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();

    let error = fx
        .agent
        .handle(RequestBody::RemoveDrive {
            drive: d.id.clone(),
        })
        .await
        .unwrap_err();
    let ResponseBody::Drives { drives } = ok(&fx.agent, RequestBody::ListDrives).await else {
        panic!()
    };
    fx.agent.shutdown().await;

    assert_eq!(error.code, ErrorCode::Internal);
    assert_eq!(drives.len(), 1, "a failed save must roll back removal");
    assert_eq!(drives[0].id, d.id);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn starting_phone_auth_cancels_the_previous_qr_task() {
    let fx = fixture(fast(), true).await;
    ok(&fx.agent, RequestBody::AuthStartQr).await;
    eventually("QR auth to become pending", || async {
        matches!(
            ok(&fx.agent, RequestBody::AuthStatus).await,
            ResponseBody::Auth(AuthInfo::QrPending { .. })
        )
    })
    .await;

    ok(
        &fx.agent,
        RequestBody::AuthRequestCode {
            phone: Secret::new("+15550000000"),
        },
    )
    .await;
    fx.transport
        .push_export(Ok(LoginToken::Success { dc: Some(4) }));
    fx.transport.trigger_login_update();
    tokio::time::sleep(Duration::from_millis(20)).await;
    let state = match ok(&fx.agent, RequestBody::AuthStatus).await {
        ResponseBody::Auth(state) => state,
        other => panic!("{other:?}"),
    };
    fx.agent.shutdown().await;

    assert_eq!(state, AuthInfo::CodeSent);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn logout_cancels_the_previous_qr_task() {
    let fx = fixture(fast(), true).await;
    ok(&fx.agent, RequestBody::AuthStartQr).await;
    eventually("QR auth to become pending", || async {
        matches!(
            ok(&fx.agent, RequestBody::AuthStatus).await,
            ResponseBody::Auth(AuthInfo::QrPending { .. })
        )
    })
    .await;

    ok(&fx.agent, RequestBody::AuthLogout).await;
    fx.transport
        .push_export(Ok(LoginToken::Success { dc: Some(4) }));
    fx.transport.trigger_login_update();
    tokio::time::sleep(Duration::from_millis(20)).await;
    let state = match ok(&fx.agent, RequestBody::AuthStatus).await {
        ResponseBody::Auth(state) => state,
        other => panic!("{other:?}"),
    };
    fx.agent.shutdown().await;

    assert_eq!(state, AuthInfo::LoggedOut);
}

#[tokio::test]
async fn unmount_waits_for_a_manual_snapshot_to_finish() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &d.id).await;
    // The snapshot upload stays in flight until the gate opens, so nothing races a timer.
    fx.transport.close_gate("send_document");

    let agent = fx.agent.clone();
    let id = d.id.clone();
    let snapshot =
        tokio::spawn(async move { agent.handle(RequestBody::SnapshotNow { drive: id }).await });
    eventually("manual snapshot upload to start", || async {
        fx.transport.in_flight("send_document") > 0
    })
    .await;

    let agent = fx.agent.clone();
    let id = d.id.clone();
    let mut unmount =
        tokio::spawn(async move { agent.handle(RequestBody::Unmount { drive: id }).await });
    // The snapshot cannot finish while the gate is closed, so an unmount that answers now has
    // not waited for it.
    let returned_before_snapshot = tokio::time::timeout(Duration::from_millis(500), &mut unmount)
        .await
        .is_ok();
    fx.transport.open_gate("send_document");
    let unmount_result = if returned_before_snapshot {
        Ok(ResponseBody::Ack)
    } else {
        unmount.await.unwrap()
    };
    let snapshot_result = snapshot.await.unwrap();
    fx.agent.shutdown().await;

    assert!(snapshot_result.is_ok());
    assert!(unmount_result.is_ok());
    assert!(
        !returned_before_snapshot,
        "unmount must wait for an in-flight manual publish before the drive can be restored"
    );
}

#[tokio::test]
async fn shutdown_flushes_pending_uploads_before_unmounting() {
    let mut t = fast();
    t.tick = Duration::from_secs(3600); // only the shutdown flush may upload
    let fx = fixture(t, true).await;
    let d = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &d.id).await;
    let vol = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&vol, "/f.bin", b"data that must not be lost on shutdown").await;
    assert!(!remote_contains(&fx, b"data that must not be lost"));
    fx.agent.shutdown().await;
    assert!(remote_contains(&fx, b"data that must not be lost"));
}

#[tokio::test]
async fn encryption_locks_the_drive_and_keeps_plaintext_off_the_remote() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "secret", "X:").await;
    let ResponseBody::Drive(d2) = ok(
        &fx.agent,
        RequestBody::SetEncryption {
            drive: d.id.clone(),
            enabled: true,
            password: Secret::new("password1"),
            hint: None,
        },
    )
    .await
    else {
        panic!()
    };
    assert!(d2.encrypted);

    // a fresh agent knows the drive is encrypted but has no key: locked until unlocked
    let (a2, m2) = build(&fx.paths, &fx.transport, fast());
    a2.start().await;
    let ResponseBody::Drives { drives: l } = ok(&a2, RequestBody::ListDrives).await else {
        panic!()
    };
    assert_eq!(l[0].state, DriveState::Locked);
    assert_eq!(
        a2.handle(RequestBody::Mount {
            drive: d.id.clone()
        })
        .await
        .unwrap_err()
        .code,
        ErrorCode::Locked
    );
    let bad = a2
        .handle(RequestBody::UnlockDrive {
            drive: d.id.clone(),
            password: Secret::new("wrong"),
        })
        .await
        .unwrap_err();
    assert_eq!(bad.code, ErrorCode::Locked);
    ok(
        &a2,
        RequestBody::ChangePassword {
            drive: d.id.clone(),
            old: Secret::new("password1"),
            new: Secret::new("password2"),
            hint: None,
        },
    )
    .await;
    assert_eq!(
        a2.handle(RequestBody::UnlockDrive {
            drive: d.id.clone(),
            password: Secret::new("password1")
        })
        .await
        .unwrap_err()
        .code,
        ErrorCode::Locked,
        "the old password stopped working"
    );
    ok(
        &a2,
        RequestBody::UnlockDrive {
            drive: d.id.clone(),
            password: Secret::new("password2"),
        },
    )
    .await;
    assert_eq!(mount(&a2, &d.id).await.state, DriveState::Mounted);

    let vol = m2.mounted.lock().unwrap()[0].1.clone();
    write_file(&vol, "/s.txt", b"PLAINTEXT-MARKER-0123456789").await;
    a2.shutdown().await; // flushes
    assert!(
        !remote_contains(&fx, b"PLAINTEXT-MARKER"),
        "uploaded blocks are encrypted"
    );
    // encryption cannot change while mounted
    let (a3, _) = build(&fx.paths, &fx.transport, fast());
    a3.start().await;
    ok(
        &a3,
        RequestBody::UnlockDrive {
            drive: d.id.clone(),
            password: Secret::new("password2"),
        },
    )
    .await;
    mount(&a3, &d.id).await;
    assert_eq!(
        a3.handle(RequestBody::SetEncryption {
            drive: d.id.clone(),
            enabled: false,
            password: Secret::default(),
            hint: None,
        })
        .await
        .unwrap_err()
        .code,
        ErrorCode::Conflict
    );
    a3.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn disabling_encryption_cannot_race_an_unlock() {
    let mut timings = fast();
    timings.kdf = KdfParams {
        memory_kib: 32 * 1024,
        iterations: 10,
        parallelism: 1,
    };
    let fx = fixture(timings, true).await;
    let d = add(&fx.agent, "secret", "X:").await;
    ok(
        &fx.agent,
        RequestBody::SetEncryption {
            drive: d.id.clone(),
            enabled: true,
            password: Secret::new("password1"),
            hint: None,
        },
    )
    .await;

    let agent = fx.agent.clone();
    let drive = d.id.clone();
    let unlock = tokio::spawn(async move {
        agent
            .handle(RequestBody::UnlockDrive {
                drive,
                password: Secret::new("password1"),
            })
            .await
    });
    tokio::task::yield_now().await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    ok(
        &fx.agent,
        RequestBody::SetEncryption {
            drive: d.id.clone(),
            enabled: false,
            password: Secret::default(),
            hint: None,
        },
    )
    .await;
    assert!(unlock.await.unwrap().is_ok());

    mount(&fx.agent, &d.id).await;
    let vol = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&vol, "/race.txt", b"ENCRYPTION-DISABLE-RACE").await;
    settled(&fx.agent, &d.id).await;
    let plaintext_is_remote = remote_contains(&fx, b"ENCRYPTION-DISABLE-RACE");
    fx.agent.shutdown().await;

    assert!(
        plaintext_is_remote,
        "an unlock that raced with disabling encryption must not leave a key active"
    );
}

#[tokio::test]
async fn a_new_pc_unlocks_the_existing_master_key_before_restoring() {
    let owner = fixture(fast(), true).await;
    let drive = add(&owner.agent, "secret", "X:").await;
    ok(
        &owner.agent,
        RequestBody::SetEncryption {
            drive: drive.id.clone(),
            enabled: true,
            password: Secret::new("same-password"),
            hint: None,
        },
    )
    .await;
    mount(&owner.agent, &drive.id).await;
    let local = owner.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&local, "/secret.txt", b"shared encrypted catalog").await;
    settled(&owner.agent, &drive.id).await;
    ok(
        &owner.agent,
        RequestBody::SnapshotNow {
            drive: drive.id.clone(),
        },
    )
    .await;
    let channel =
        telefs_agent::drive::load_drives(&owner.paths.drives_file()).unwrap()[0].channel_id;
    owner.agent.shutdown().await;

    let new_pc = tempfile::tempdir().unwrap();
    let paths = Paths::new(new_pc.path().join("agent"));
    let (agent, mounter) = build(&paths, &owner.transport, fast());
    agent.start().await;
    let adopted = match ok(
        &agent,
        RequestBody::AddDrive(AddDrive {
            name: "secret".into(),
            channel: Some(channel),
            options: opts("Y:"),
        }),
    )
    .await
    {
        ResponseBody::Drive(drive) => drive,
        other => panic!("{other:?}"),
    };
    ok(
        &agent,
        RequestBody::SetEncryption {
            drive: adopted.id.clone(),
            enabled: true,
            password: Secret::new("same-password"),
            hint: None,
        },
    )
    .await;
    mount(&agent, &adopted.id).await;
    let restored = mounter.mounted.lock().unwrap()[0].1.clone();
    let handle = restored.open_file("/secret.txt").unwrap();
    assert_eq!(
        restored.read(handle, 0, 100).await.unwrap(),
        b"shared encrypted catalog"
    );
    agent.shutdown().await;
}

#[tokio::test]
async fn mounting_legacy_encrypted_snapshot_keeps_local_trusted_folder_routes() {
    let root = tempfile::tempdir().unwrap();
    let paths = Paths::new(root.path().join("agent"));
    let mount_point = root.path().join("mount");
    std::fs::create_dir(&mount_point).unwrap();
    let transport = Arc::new(FakeTransport::new());
    transport.set_authorized(true);
    let primary = transport
        .seed_channel("volume", "telefs-volume:1:legacy")
        .channel;
    let trusted_channel = transport.seed_channel("trusted", "local mapping").channel;
    let forged_channel = transport
        .seed_channel("forged", "editable head mapping")
        .channel;
    let local_routes = RemoteRouting {
        folder_channels: std::collections::BTreeMap::from([(
            "mapped".into(),
            ChannelRoute {
                dialog_id: trusted_channel.id,
                channel: trusted_channel,
                node_id: Some(4),
            },
        )]),
        known_channels: vec![trusted_channel],
    };
    let forged_routes = RemoteRouting {
        folder_channels: std::collections::BTreeMap::from([(
            "mapped".into(),
            ChannelRoute {
                dialog_id: forged_channel.id,
                channel: forged_channel,
                node_id: Some(4),
            },
        )]),
        known_channels: vec![forged_channel],
    };

    let drive_id = "0123456789abcdef";
    let key = create_key(
        &FileKeyStore(paths.drive_dir(drive_id).join("key.bin")),
        "legacy-password",
        fast().kdf,
    )
    .unwrap();
    save_drives(
        &paths.drives_file(),
        &[DriveRecord {
            id: drive_id.into(),
            name: "legacy encrypted".into(),
            channel_id: primary.id,
            access_hash: primary.access_hash,
            options: opts(mount_point.to_str().unwrap()),
            encrypted: true,
            snapshot_interval_secs: 3600,
            snapshot_daily_at: None,
            encrypted_data: true,
            folder_channels: local_routes.folder_channels.clone(),
            known_channels: local_routes.known_channels.clone(),
            pending_remote_view_removals: Vec::new(),
        }],
    )
    .unwrap();

    let catalog_dir = tempfile::tempdir().unwrap();
    let catalog = Volume::open(
        catalog_dir.path(),
        Arc::new(MemoryStorage::new()),
        VolumeConfig::default(),
    )
    .unwrap();
    catalog.mkdir("/mapped").unwrap();
    let catalog_path = catalog_dir.path().join("legacy-catalog.db");
    catalog.export_catalog(&catalog_path).unwrap();
    drop(catalog);
    let catalog_bytes = std::fs::read(catalog_path).unwrap();
    let encrypted = encode(&catalog_bytes, Some(&key)).unwrap();
    let (snapshot_message, _) =
        transport.seed_document(primary.id, "legacy snapshot", encrypted.clone());
    let head = Head {
        v: 1,
        seq: 1,
        time: 1,
        snapshot: SnapshotRef {
            msg: snapshot_message,
            len: encrypted.len() as u64,
            b3: blake3::hash(&encrypted).to_hex().to_string(),
            taken_ms: 0,
        },
        sync_position: None,
        encrypted: true,
        prev: None,
        routing: forged_routes,
        prev_routing: RemoteRouting::default(),
        key_envelope: None,
        password_hint: None,
        password_removed: false,
    };
    let text = format!("telefs:1 head {}", serde_json::to_string(&head).unwrap());
    let head_message = transport.send_text(primary, &text).await.unwrap();
    transport
        .pin_message(primary, head_message.id)
        .await
        .unwrap();

    let (agent, _) = build(&paths, &transport, fast());
    agent.start().await;
    ok(
        &agent,
        RequestBody::UnlockDrive {
            drive: drive_id.into(),
            password: Secret::new("legacy-password"),
        },
    )
    .await;
    mount(&agent, drive_id).await;

    let restored = load_drives(&paths.drives_file()).unwrap().pop().unwrap();
    assert_eq!(restored.folder_channels, local_routes.folder_channels);
    assert_eq!(restored.known_channels, local_routes.known_channels);
    agent.shutdown().await;
}

#[tokio::test]
async fn restore_catalog_needs_a_stopped_drive_with_nothing_pending() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &d.id).await;
    let vol = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&vol, "/keep.txt", b"kept").await;
    let id = d.id.clone();
    eventually("upload", || async {
        let ResponseBody::Transfers { transfers: t } = ok(
            &fx.agent,
            RequestBody::Transfers {
                drive: Some(id.clone()),
            },
        )
        .await
        else {
            panic!()
        };
        t[0].stats.confirmed_bytes > 0 && t[0].stats.pending_bytes == 0
    })
    .await;
    ok(
        &fx.agent,
        RequestBody::SnapshotNow {
            drive: d.id.clone(),
        },
    )
    .await;
    assert_eq!(
        fx.agent
            .handle(RequestBody::RestoreCatalog {
                drive: d.id.clone()
            })
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );

    ok(
        &fx.agent,
        RequestBody::Unmount {
            drive: d.id.clone(),
        },
    )
    .await;
    // the fake mounter and this test keep Volume clones; a real unmount drops them (an open catalog
    // file cannot be renamed on Windows)
    drop(vol);
    fx.mounter.mounted.lock().unwrap().clear();
    ok(
        &fx.agent,
        RequestBody::RestoreCatalog {
            drive: d.id.clone(),
        },
    )
    .await;
    assert!(
        fx.paths
            .volume_dir(&d.id)
            .join("catalog.db.before-restore")
            .exists(),
        "the old catalog is kept aside"
    );
    mount(&fx.agent, &d.id).await;
    let vol2 = fx.mounter.mounted.lock().unwrap().last().unwrap().1.clone();
    assert!(
        vol2.stat("/keep.txt").is_ok(),
        "the restored catalog has the file"
    );
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn explicit_restore_persists_snapshot_routes_for_the_next_mount() {
    let fx = fixture(fast(), true).await;
    let mapped = fx
        .transport
        .seed_channel("mapped", "ordinary mapped channel")
        .channel;
    let mount_point = fx._dir.path().join("routed-mount");
    std::fs::create_dir(&mount_point).unwrap();
    let drive = add(&fx.agent, "routed", mount_point.to_str().unwrap()).await;
    mount(&fx.agent, &drive.id).await;
    let vol = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    vol.mkdir("/mapped").unwrap();
    ok(
        &fx.agent,
        RequestBody::SetFolderChannel {
            drive: drive.id.clone(),
            folder: "/mapped".into(),
            chat_id: Some(mapped.id),
        },
    )
    .await;
    write_file(&vol, "/mapped/notes.txt", b"read from mapped channel").await;
    settled(&fx.agent, &drive.id).await;
    assert!(
        !fx.transport.message_ids(mapped.id).is_empty(),
        "the file part must be stored in the mapped channel"
    );
    ok(
        &fx.agent,
        RequestBody::SnapshotNow {
            drive: drive.id.clone(),
        },
    )
    .await;

    ok(
        &fx.agent,
        RequestBody::Unmount {
            drive: drive.id.clone(),
        },
    )
    .await;
    drop(vol);
    fx.mounter.mounted.lock().unwrap().clear();
    fx.agent.shutdown().await;

    // Model a new/stale local registry which has the catalog but not its snapshot routes.
    let mut records = telefs_agent::drive::load_drives(&fx.paths.drives_file()).unwrap();
    let (channel_id, access_hash) = {
        let record = records
            .iter_mut()
            .find(|record| record.id == drive.id)
            .unwrap();
        record.folder_channels.clear();
        record.known_channels.clear();
        (record.channel_id, record.access_hash)
    };
    telefs_agent::drive::save_drives(&fx.paths.drives_file(), &records).unwrap();
    let channel = telefs_telegram::transport::ChannelRef {
        id: channel_id,
        access_hash,
    };
    let storage = TelegramStorage::new(
        fx.transport.clone(),
        channel,
        telefs_telegram::storage::StorageConfig::default(),
        tokio_util::sync::CancellationToken::new(),
    );
    let expected_head_id = telefs_telegram::snapshot::SnapshotStore::new(storage, None)
        .latest()
        .await
        .unwrap()
        .unwrap()
        .0;
    std::fs::remove_file(fx.paths.drive_dir(&drive.id).join(BACKUP_CURSOR)).unwrap();

    let (restored, _mounter) = build(&fx.paths, &fx.transport, fast());
    restored.start().await;
    assert_eq!(
        ok(
            &restored,
            RequestBody::RestoreCatalog {
                drive: drive.id.clone(),
            },
        )
        .await,
        ResponseBody::Ack
    );
    let ResponseBody::FolderChannels { mappings, .. } = ok(
        &restored,
        RequestBody::ListFolderChannels {
            drive: drive.id.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(
        mappings,
        vec![FolderChannelInfo {
            folder: "/mapped".into(),
            chat_id: mapped.id,
            channel_id: mapped.id,
            remote_file_count: 0,
            sync_state: FolderSyncState::Syncing,
        }]
    );
    let cursor: serde_json::Value = serde_json::from_slice(
        &std::fs::read(fx.paths.drive_dir(&drive.id).join(BACKUP_CURSOR)).unwrap(),
    )
    .unwrap();
    assert_eq!(
        cursor["head_message_id"].as_i64(),
        Some(i64::from(expected_head_id))
    );
    restored.shutdown().await;

    let (remounted, mounter) = build(&fx.paths, &fx.transport, fast());
    remounted.start().await;
    let ResponseBody::FolderChannels {
        mappings: persisted,
        ..
    } = ok(
        &remounted,
        RequestBody::ListFolderChannels {
            drive: drive.id.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(persisted, mappings, "restored routes must survive restart");
    mount(&remounted, &drive.id).await;
    let restored_vol = mounter.mounted.lock().unwrap().last().unwrap().1.clone();
    let h = restored_vol.open_file("/mapped/notes.txt").unwrap();
    assert_eq!(
        restored_vol.read(h, 0, 64).await.unwrap(),
        b"read from mapped channel"
    );
    restored_vol.close(h).unwrap();
    remounted.shutdown().await;
}

#[tokio::test]
async fn interrupted_restore_recovers_catalog_and_routes_before_mounting() {
    let fx = fixture(fast(), true).await;
    let mapped = fx
        .transport
        .seed_channel("snapshot route", "snapshot routing target")
        .channel;
    let stale = fx
        .transport
        .seed_channel("stale route", "pre-restore routing target")
        .channel;
    let mount_point = fx._dir.path().join("interrupted-restore-mount");
    std::fs::create_dir(&mount_point).unwrap();
    let drive = add(&fx.agent, "interrupted", mount_point.to_str().unwrap()).await;
    mount(&fx.agent, &drive.id).await;
    let vol = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    vol.mkdir("/mapped").unwrap();
    ok(
        &fx.agent,
        RequestBody::SetFolderChannel {
            drive: drive.id.clone(),
            folder: "/mapped".into(),
            chat_id: Some(mapped.id),
        },
    )
    .await;
    write_file(&vol, "/mapped/snapshot.txt", b"from snapshot").await;
    settled(&fx.agent, &drive.id).await;
    ok(
        &fx.agent,
        RequestBody::SnapshotNow {
            drive: drive.id.clone(),
        },
    )
    .await;

    // Give the local catalog and route registry a later generation than the snapshot.
    ok(
        &fx.agent,
        RequestBody::SetFolderChannel {
            drive: drive.id.clone(),
            folder: "/mapped".into(),
            chat_id: Some(stale.id),
        },
    )
    .await;
    write_file(&vol, "/local-only.txt", b"newer local generation").await;
    settled(&fx.agent, &drive.id).await;
    ok(
        &fx.agent,
        RequestBody::Unmount {
            drive: drive.id.clone(),
        },
    )
    .await;
    drop(vol);
    fx.mounter.mounted.lock().unwrap().clear();
    fx.agent.shutdown().await;

    // Model interruption after drives.json is updated to the snapshot routes but before the
    // staged snapshot catalog replaces the active catalog.db.
    let mut records = telefs_agent::drive::load_drives(&fx.paths.drives_file()).unwrap();
    let record = records
        .iter_mut()
        .find(|record| record.id == drive.id)
        .unwrap();
    let storage = TelegramStorage::new(
        fx.transport.clone(),
        telefs_telegram::transport::ChannelRef {
            id: record.channel_id,
            access_hash: record.access_hash,
        },
        telefs_telegram::storage::StorageConfig::default(),
        tokio_util::sync::CancellationToken::new(),
    );
    let staged = fx.paths.tmp_dir().join("interrupted-snapshot.db");
    std::fs::create_dir_all(fx.paths.tmp_dir()).unwrap();
    let (_, routing, head_id) = telefs_telegram::snapshot::SnapshotStore::new(storage, None)
        .restore_to_with_routing(&staged)
        .await
        .unwrap();
    let snapshot_bytes = std::fs::read(&staged).unwrap();
    record.folder_channels = routing.folder_channels.clone();
    record.known_channels = routing.known_channels.clone();
    telefs_agent::drive::save_drives(&fx.paths.drives_file(), &records).unwrap();

    let root = fx.paths.volume_dir(&drive.id);
    let _ = std::fs::remove_file(fx.paths.drive_dir(&drive.id).join(BACKUP_CURSOR));
    std::fs::copy(&staged, root.join("catalog.db.restore-pending")).unwrap();
    let journal = serde_json::json!({
        "version": 1,
        "head_message_id": head_id,
        "catalog_hash": blake3::hash(&snapshot_bytes).to_hex().to_string(),
        "folder_channels": routing.folder_channels,
        "known_channels": routing.known_channels,
    });
    std::fs::write(
        root.join("restore.pending.json"),
        serde_json::to_vec(&journal).unwrap(),
    )
    .unwrap();

    let (recovered, mounter) = build(&fx.paths, &fx.transport, fast());
    recovered.start().await;
    mount(&recovered, &drive.id).await;
    let recovered_vol = mounter.mounted.lock().unwrap()[0].1.clone();
    assert!(
        recovered_vol.stat("/local-only.txt").is_err(),
        "recovery must install the snapshot catalog paired with the persisted routes"
    );
    let h = recovered_vol.open_file("/mapped/snapshot.txt").unwrap();
    assert_eq!(
        recovered_vol.read(h, 0, 64).await.unwrap(),
        b"from snapshot",
        "the snapshot catalog must remain readable through its restored route"
    );
    recovered_vol.close(h).unwrap();
    let cursor: serde_json::Value = serde_json::from_slice(
        &std::fs::read(fx.paths.drive_dir(&drive.id).join(BACKUP_CURSOR)).unwrap(),
    )
    .unwrap();
    assert_eq!(cursor["head_message_id"].as_i64(), Some(i64::from(head_id)));
    recovered.shutdown().await;
}

#[tokio::test]
async fn invalid_restore_state_blocks_only_its_drive_during_startup() {
    let fx = fixture(fast(), true).await;
    let bad_mount = fx._dir.path().join("damaged-restore-mount");
    let missing_stage_mount = fx._dir.path().join("missing-stage-mount");
    let healthy_mount = fx._dir.path().join("healthy-mount");
    std::fs::create_dir_all(&bad_mount).unwrap();
    std::fs::create_dir_all(&missing_stage_mount).unwrap();
    std::fs::create_dir_all(&healthy_mount).unwrap();
    let bad = add(&fx.agent, "damaged", bad_mount.to_str().unwrap()).await;
    let missing_stage = add(
        &fx.agent,
        "missing staged catalog",
        missing_stage_mount.to_str().unwrap(),
    )
    .await;
    let healthy = add(&fx.agent, "healthy", healthy_mount.to_str().unwrap()).await;
    fx.agent.shutdown().await;

    let root = fx.paths.volume_dir(&bad.id);
    std::fs::create_dir_all(&root).unwrap();
    let journal = root.join("restore.pending.json");
    std::fs::write(&journal, b"{not valid json").unwrap();

    let missing_root = fx.paths.volume_dir(&missing_stage.id);
    std::fs::create_dir_all(&missing_root).unwrap();
    std::fs::write(missing_root.join("catalog.db"), b"the active catalog").unwrap();
    let missing_stage_journal = serde_json::json!({
        "version": 1,
        "catalog_hash": blake3::hash(b"the restored catalog").to_hex().to_string(),
        "folder_channels": {},
        "known_channels": [],
    });
    let missing_stage_journal_path = missing_root.join("restore.pending.json");
    std::fs::write(
        &missing_stage_journal_path,
        serde_json::to_vec(&missing_stage_journal).unwrap(),
    )
    .unwrap();

    let (recovered, mounter) = build(&fx.paths, &fx.transport, fast());
    recovered.start().await;
    let ResponseBody::Drives { drives } = ok(&recovered, RequestBody::ListDrives).await else {
        panic!("expected drive list")
    };
    let damaged_info = drives.iter().find(|drive| drive.id == bad.id).unwrap();
    assert_eq!(damaged_info.state, DriveState::Error);
    assert!(
        damaged_info
            .last_error
            .as_deref()
            .is_some_and(|message| message.contains("restore.pending.json")),
        "the affected drive must expose its recovery error"
    );
    let missing_stage_info = drives
        .iter()
        .find(|drive| drive.id == missing_stage.id)
        .unwrap();
    assert_eq!(missing_stage_info.state, DriveState::Error);
    assert!(
        missing_stage_info
            .last_error
            .as_deref()
            .is_some_and(|message| message.contains("catalog.db.restore-pending"))
    );

    mount(&recovered, &healthy.id).await;
    for id in [&bad.id, &missing_stage.id] {
        let error = recovered
            .handle(RequestBody::Mount { drive: id.clone() })
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
    }
    assert!(
        journal.exists(),
        "the damaged journal is preserved for recovery"
    );
    assert!(missing_stage_journal_path.exists());
    assert_eq!(
        std::fs::read(missing_root.join("catalog.db")).unwrap(),
        b"the active catalog",
        "the active catalog is left untouched when its staged replacement is missing"
    );
    assert_eq!(mounter.mounted.lock().unwrap().len(), 1);
    recovered.shutdown().await;
}

#[tokio::test]
async fn explicit_restore_clears_boot_recovery_error_for_same_process_mount() {
    let fx = fixture(fast(), true).await;
    let mount_point = fx._dir.path().join("repair-restore-mount");
    std::fs::create_dir_all(&mount_point).unwrap();
    let drive = add(&fx.agent, "repair restore", mount_point.to_str().unwrap()).await;
    mount(&fx.agent, &drive.id).await;
    let vol = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&vol, "/snapshot.txt", b"restored without restart").await;
    settled(&fx.agent, &drive.id).await;
    ok(
        &fx.agent,
        RequestBody::SnapshotNow {
            drive: drive.id.clone(),
        },
    )
    .await;
    ok(
        &fx.agent,
        RequestBody::Unmount {
            drive: drive.id.clone(),
        },
    )
    .await;
    drop(vol);
    fx.mounter.mounted.lock().unwrap().clear();
    fx.agent.shutdown().await;

    let root = fx.paths.volume_dir(&drive.id);
    let journal = root.join("restore.pending.json");
    std::fs::write(&journal, b"{broken journal").unwrap();
    let (recovered, mounter) = build(&fx.paths, &fx.transport, fast());
    recovered.start().await;
    let ResponseBody::Drives { drives } = ok(&recovered, RequestBody::ListDrives).await else {
        panic!("expected drive list")
    };
    assert_eq!(
        drives
            .iter()
            .find(|info| info.id == drive.id)
            .unwrap()
            .state,
        DriveState::Error
    );

    std::fs::copy(&journal, root.join("restore.pending.json.saved")).unwrap();
    std::fs::remove_file(&journal).unwrap();
    assert_eq!(
        ok(
            &recovered,
            RequestBody::RestoreCatalog {
                drive: drive.id.clone(),
            },
        )
        .await,
        ResponseBody::Ack
    );

    let mounted = recovered
        .handle(RequestBody::Mount { drive: drive.id })
        .await;
    assert!(
        mounted.is_ok(),
        "a successful explicit restore clears the stale startup recovery error"
    );
    let ResponseBody::Drive(info) = mounted.unwrap() else {
        panic!("expected mounted drive info")
    };
    assert_eq!(info.state, DriveState::Mounted);
    assert_eq!(info.last_error, None);
    let restored = mounter.mounted.lock().unwrap().last().unwrap().1.clone();
    let h = restored.open_file("/snapshot.txt").unwrap();
    assert_eq!(
        restored.read(h, 0, 64).await.unwrap(),
        b"restored without restart"
    );
    restored.close(h).unwrap();
    recovered.shutdown().await;
}

#[tokio::test]
async fn remove_drive_requires_unmount_and_deletes_the_clean_local_folder() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &d.id).await;
    assert_eq!(
        fx.agent
            .handle(RequestBody::RemoveDrive {
                drive: d.id.clone()
            })
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    ok(
        &fx.agent,
        RequestBody::Unmount {
            drive: d.id.clone(),
        },
    )
    .await;
    fx.mounter.mounted.lock().unwrap().clear(); // the test mounter's volume handle
    ok(
        &fx.agent,
        RequestBody::RemoveDrive {
            drive: d.id.clone(),
        },
    )
    .await;
    assert!(
        !fx.paths.drive_dir(&d.id).exists(),
        "a drive with nothing pending leaves no local data behind"
    );
    let ResponseBody::Drives { drives: l } = ok(&fx.agent, RequestBody::ListDrives).await else {
        panic!()
    };
    assert!(l.is_empty());
}

#[tokio::test]
async fn remove_drive_refuses_a_missing_catalog_when_local_data_and_key_remain() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "orphaned", "X:").await;
    mount(&fx.agent, &d.id).await;
    let volume_root = fx.paths.volume_dir(&d.id);
    ok(
        &fx.agent,
        RequestBody::Unmount {
            drive: d.id.clone(),
        },
    )
    .await;
    fx.mounter.mounted.lock().unwrap().clear();

    let marker = volume_root.join("cache").join("orphan.dat");
    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
    std::fs::write(&marker, b"recoverable local bytes").unwrap();
    let key_path = fx.paths.drive_dir(&d.id).join("key.bin");
    create_key(
        &FileKeyStore(key_path.clone()),
        "owner password",
        fast().kdf,
    )
    .unwrap();
    let key = std::fs::read(&key_path).unwrap();
    let registry = std::fs::read(fx.paths.drives_file()).unwrap();
    std::fs::remove_file(volume_root.join("catalog.db")).unwrap();

    let error = fx
        .agent
        .handle(RequestBody::RemoveDrive {
            drive: d.id.clone(),
        })
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(error.message.contains("incomplete"), "{}", error.message);
    assert!(!volume_root.join("catalog.db").exists());
    assert_eq!(std::fs::read(&marker).unwrap(), b"recoverable local bytes");
    assert_eq!(std::fs::read(&key_path).unwrap(), key);
    assert_eq!(std::fs::read(fx.paths.drives_file()).unwrap(), registry);
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn remove_drive_refuses_a_missing_catalog_with_an_external_cache_orphan() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "external orphan", "X:").await;
    let custom_cache = fx._dir.path().join("custom-cache");
    let options = serde_json::from_value::<RequestBody>(serde_json::json!({
        "type": "set_storage_options",
        "drive": d.id,
        "cache_limit": 1_073_741_824_u64,
        "read_cache": true,
        "cache_dir": custom_cache.to_string_lossy(),
    }))
    .unwrap();
    ok(&fx.agent, options).await;

    let marker = custom_cache
        .join(format!("{}-v{CURRENT_SCHEMA_VERSION}", d.id))
        .join("orphan.dat");
    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
    std::fs::write(&marker, b"external cache bytes").unwrap();
    let error = fx
        .agent
        .handle(RequestBody::RemoveDrive {
            drive: d.id.clone(),
        })
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(error.message.contains("incomplete"), "{}", error.message);
    assert_eq!(std::fs::read(&marker).unwrap(), b"external cache bytes");
    let ResponseBody::Drives { drives } = ok(&fx.agent, RequestBody::ListDrives).await else {
        panic!()
    };
    assert_eq!(drives.len(), 1);
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn a_never_mounted_drive_can_be_removed_without_local_volume_state() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "never mounted", "X:").await;
    assert!(!fx.paths.volume_dir(&d.id).exists());

    ok(
        &fx.agent,
        RequestBody::RemoveDrive {
            drive: d.id.clone(),
        },
    )
    .await;
    assert!(!fx.paths.drive_dir(&d.id).exists());
    let ResponseBody::Drives { drives } = ok(&fx.agent, RequestBody::ListDrives).await else {
        panic!()
    };
    assert!(drives.is_empty());
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn ipc_end_to_end_with_events_and_a_shutdown_request() {
    let fx = fixture(fast(), true).await;
    let (c, s) = tokio::io::duplex(1 << 20);
    tokio::spawn(serve_connection(s, fx.agent.clone()));
    let mut client = Client::new(c);
    assert_eq!(
        client.call(RequestBody::Subscribe).await.unwrap(),
        ResponseBody::Subscribed
    );
    let ResponseBody::Drive(d) = client
        .call(RequestBody::AddDrive(AddDrive {
            name: "ipc".into(),
            channel: None,
            options: opts("X:"),
        }))
        .await
        .unwrap()
    else {
        panic!()
    };
    let ev = tokio::time::timeout(Duration::from_secs(5), client.next_event())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(ev, Event::Drive(i) if i.id == d.id));
    match client
        .call(RequestBody::Mount {
            drive: "BAD ID".into(),
        })
        .await
    {
        Err(ClientError::Server(e)) => assert_eq!(e.code, ErrorCode::BadRequest),
        other => panic!("{other:?}"),
    }
    let ResponseBody::Logs { .. } = client
        .call(RequestBody::Diagnostics {
            max_lines: 10,
            cleared: Vec::new(),
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    client.call(RequestBody::Shutdown).await.unwrap();
    assert!(fx.agent.shutdown_requested().is_cancelled());
}

#[tokio::test]
async fn shutdown_is_not_signaled_until_the_ack_is_written() {
    let fx = fixture(fast(), true).await;
    let (client_stream, server_stream) = tokio::io::duplex(1);
    let (mut rd, mut wr) = tokio::io::split(client_stream);
    let handled = Arc::new(AtomicBool::new(false));
    let handler = Arc::new(ObservedShutdownHandler {
        agent: fx.agent.clone(),
        handled: handled.clone(),
    });
    let server = tokio::spawn(serve_connection(server_stream, handler));

    telefs_ipc::frame::write_json(
        &mut wr,
        &Request {
            v: PROTOCOL_VERSION,
            id: 1,
            body: RequestBody::Shutdown,
        },
    )
    .await
    .unwrap();
    eventually("shutdown handler to return", || async {
        handled.load(Ordering::SeqCst)
    })
    .await;
    let signaled_before_ack = fx.agent.shutdown_requested().is_cancelled();

    let response = telefs_ipc::frame::read_json::<ServerFrame, _>(&mut rd)
        .await
        .unwrap()
        .unwrap();
    fx.agent.shutdown().await;
    drop(wr);
    drop(rd);
    server.await.unwrap();

    assert!(matches!(
        response,
        ServerFrame::Response(Response {
            body: Ok(ResponseBody::Ack),
            ..
        })
    ));
    assert!(
        !signaled_before_ack,
        "the process may exit only after the shutdown acknowledgement is sent"
    );
    assert!(fx.agent.shutdown_requested().is_cancelled());
}

#[tokio::test]
async fn unverified_list_is_empty_on_a_fresh_drive_and_cache_options_round_trip() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    assert_eq!(
        fx.agent
            .handle(RequestBody::ListUnverified {
                drive: d.id.clone()
            })
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict,
        "needs a mounted drive"
    );
    mount(&fx.agent, &d.id).await;
    assert_eq!(
        ok(
            &fx.agent,
            RequestBody::ListUnverified {
                drive: d.id.clone()
            }
        )
        .await,
        ResponseBody::Unverified { paths: vec![] }
    );
    ok(
        &fx.agent,
        RequestBody::SetCacheOptions {
            drive: d.id.clone(),
            cache_limit: 1_234_000_000,
        },
    )
    .await;
    let ResponseBody::Cache(c) = ok(
        &fx.agent,
        RequestBody::GetCacheOptions {
            drive: d.id.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(c.cache_limit, 1_234_000_000);
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn read_cache_settings_are_saved_for_each_drive() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    let cache_dir = fx._dir.path().join("custom-cache");
    let body = serde_json::from_value::<RequestBody>(serde_json::json!({
        "type": "set_storage_options",
        "drive": d.id,
        "cache_limit": 20_000_000_000_u64,
        "read_cache": false,
        "cache_dir": cache_dir.to_string_lossy(),
    }))
    .expect("the UI can send read-cache settings");
    assert_eq!(ok(&fx.agent, body).await, ResponseBody::Ack);

    let saved = serde_json::to_value(ok(&fx.agent, RequestBody::ListDrives).await).unwrap();
    assert_eq!(saved["drives"][0]["options"]["read_cache"], false);
    assert_eq!(
        saved["drives"][0]["options"]["cache_dir"],
        cache_dir.to_string_lossy().as_ref()
    );
    assert_eq!(
        saved["drives"][0]["options"]["cache_limit"],
        20_000_000_000_u64
    );
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn a_new_drive_size_is_saved_even_while_mounted() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &d.id).await;
    let set = |size_bytes| RequestBody::SetStorageOptions {
        drive: d.id.clone(),
        cache_limit: d.options.cache_limit,
        read_cache: d.options.read_cache,
        cache_dir: None,
        cache_unlimited: false,
        cache_retention: Default::default(),
        size_bytes,
        preview_limit: None,
    };
    fx.agent.handle(set(Some(2 << 50))).await.unwrap();
    fx.agent.handle(set(None)).await.unwrap();
    let saved = telefs_agent::drive::load_drives(&fx.paths.drives_file()).unwrap();
    assert_eq!(saved[0].options.size_bytes, 2 << 50);
    // the drive Windows already shows takes it too, without a remount
    assert_eq!(fx.mounter.resized.lock().unwrap().last(), Some(&(2 << 50)));
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn a_mounted_drive_preloads_thumbnails_in_the_background() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    // off by default: the user turns it on in the drive settings, before mounting
    ok(
        &fx.agent,
        RequestBody::SetStorageOptions {
            drive: d.id.clone(),
            cache_limit: d.options.cache_limit,
            read_cache: d.options.read_cache,
            cache_dir: None,
            cache_unlimited: d.options.cache_unlimited,
            cache_retention: d.options.cache_retention,
            size_bytes: None,
            preview_limit: Some(1 << 20),
        },
    )
    .await;
    mount(&fx.agent, &d.id).await;
    let vol = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&vol, "/photo.jpg", &[7; 4096]).await;
    let previews = fx.paths.volume_dir(&d.id).join("cache/previews");
    eventually("the photo to be preloaded", || async {
        std::fs::read_dir(&previews).is_ok_and(|mut files| files.next().is_some())
    })
    .await;
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn read_cache_settings_apply_to_a_mounted_drive_by_mounting_it_again() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &d.id).await;
    let cache_dir = fx._dir.path().join("custom-cache");
    ok(
        &fx.agent,
        RequestBody::SetStorageOptions {
            drive: d.id.clone(),
            cache_limit: d.options.cache_limit,
            read_cache: false,
            cache_unlimited: false,
            cache_retention: Default::default(),
            cache_dir: Some(cache_dir.to_string_lossy().into_owned()),
            size_bytes: None,
            preview_limit: None,
        },
    )
    .await;
    assert_eq!(fx.mounter.mounted.lock().unwrap().len(), 2);
    let ResponseBody::Drives { drives } = ok(&fx.agent, RequestBody::ListDrives).await else {
        panic!()
    };
    assert_eq!(drives[0].state, DriveState::Mounted);
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn encryption_toggles_on_a_mounted_drive_which_comes_back_by_itself() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &d.id).await;
    for (mounts, enabled) in [(2, true), (3, false)] {
        let ResponseBody::Drive(i) = ok(
            &fx.agent,
            RequestBody::SetEncryption {
                drive: d.id.clone(),
                enabled,
                password: Secret::new(if enabled { "password" } else { "" }),
                hint: None,
            },
        )
        .await
        else {
            panic!()
        };
        assert_eq!(i.encrypted, enabled);
        assert_eq!(i.state, DriveState::Mounted);
        assert_eq!(fx.mounter.mounted.lock().unwrap().len(), mounts);
    }
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn a_new_write_mode_mounts_running_drives_again() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &d.id).await;
    let set = |mode| RequestBody::SetWriteMode {
        mode,
        buffer_limit_mb: 256,
        upload_part_size_mb: None,
    };
    ok(&fx.agent, set(WriteMode::SaveSsd)).await;
    assert_eq!(fx.mounter.mounted.lock().unwrap().len(), 1, "same mode");
    ok(&fx.agent, set(WriteMode::SaferPowerLoss)).await;
    assert_eq!(fx.mounter.mounted.lock().unwrap().len(), 2);
    fx.agent.shutdown().await;
}

/// The speed follows the chunks Telegram acknowledged, not only the parts it finished.
#[tokio::test]
async fn upload_speed_is_reported_before_any_part_completes() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &d.id).await;
    // 16 MiB in one part at 2 MiB/s: about eight seconds on the wire
    fx.transport.set_shared_upload_cap(2 << 20);
    let vol = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&vol, "/big.bin", &vec![7_u8; 16 << 20]).await;
    let sample = || async {
        let ResponseBody::UploadProgress { drives } =
            ok(&fx.agent, RequestBody::UploadProgress { drive: None }).await
        else {
            panic!()
        };
        (
            drives[0].sample.bytes_per_sec,
            drives[0].files[0].confirmed_parts,
        )
    };
    tokio::time::sleep(Duration::from_secs(2)).await;
    sample().await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let (speed, confirmed) = sample().await;
    assert_eq!(confirmed, 0, "the part is still on the wire");
    assert!(speed > 0, "chunks were acknowledged");
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn a_cache_folder_cannot_change_while_dirty_data_is_local() {
    use telefs_core::cache::Cache;
    use telefs_core::catalog::{Catalog, ROOT_ID};
    use telefs_core::db::Db;

    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    let root = fx.paths.volume_dir(&d.id);
    std::fs::create_dir_all(&root).unwrap();
    let db = Db::open(&root.join("catalog.db")).unwrap();
    let node = Catalog::new(db.clone()).create(ROOT_ID, "file").unwrap().id;
    let cache = Cache::open(db, root.join("cache"), d.options.cache_limit).unwrap();
    cache.begin_dirty(node, 0, 0, 1).unwrap();
    cache.mark_resident(node, &[0], 1).unwrap();
    cache.write_bytes(node, 0, b"x").unwrap();

    let cache_dir = fx._dir.path().join("custom-cache");
    let error = fx
        .agent
        .handle(RequestBody::SetStorageOptions {
            drive: d.id.clone(),
            cache_limit: d.options.cache_limit,
            read_cache: d.options.read_cache,
            cache_unlimited: false,
            cache_retention: Default::default(),
            cache_dir: Some(cache_dir.to_string_lossy().into_owned()),
            size_bytes: None,
            preview_limit: None,
        })
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(error.message.contains("unconfirmed data"), "{error:?}");
    fx.agent.shutdown().await;
}

/// Regression (review 4895549943): a Mount that already holds the drive must not mount it after a
/// concurrent RemoveDrive took it out of the registry.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removed_drive_is_never_mounted_by_a_racing_mount() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    fx.transport.set_latency(Duration::from_millis(300));
    // RestoreCatalog holds the drive's lifecycle lock while it waits on the (slow) network, so the
    // Remove and the Mount below queue up behind it in that order.
    let (a, id) = (fx.agent.clone(), d.id.clone());
    let restore =
        tokio::spawn(async move { a.handle(RequestBody::RestoreCatalog { drive: id }).await });
    tokio::time::sleep(Duration::from_millis(60)).await;
    let (a, id) = (fx.agent.clone(), d.id.clone());
    let remove =
        tokio::spawn(async move { a.handle(RequestBody::RemoveDrive { drive: id }).await });
    tokio::time::sleep(Duration::from_millis(60)).await;
    let (a, id) = (fx.agent.clone(), d.id.clone());
    let mount = tokio::spawn(async move { a.handle(RequestBody::Mount { drive: id }).await });

    let _ = restore.await.unwrap(); // fails: there is no snapshot yet
    remove.await.unwrap().expect("the drive is removed");
    let e = mount
        .await
        .unwrap()
        .expect_err("a removed drive must not be mounted");
    assert_eq!(e.code, ErrorCode::NotFound);
    assert!(
        fx.mounter.mounted.lock().unwrap().is_empty(),
        "nothing was mounted for the removed drive"
    );
    fx.agent.shutdown().await;
}

/// Regression (review 4895549939): an unmount that outlives its deadline keeps running, so the
/// drive must not be reported stopped until it has really finished.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unmount_past_its_deadline_is_reported_in_progress() {
    let mut t = fast();
    t.shutdown_timeout = Duration::from_millis(300);
    let fx = fixture(t, true).await;
    let d = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &d.id).await;
    *fx.mounter.unmount_delay.lock().unwrap() = Duration::from_millis(1500);

    let e = fx
        .agent
        .handle(RequestBody::Unmount {
            drive: d.id.clone(),
        })
        .await
        .expect_err("the unmount has not finished");
    assert_eq!(e.code, ErrorCode::Conflict);
    assert!(e.message.contains("in progress"), "{}", e.message);

    let ResponseBody::Drives { drives: l } = ok(&fx.agent, RequestBody::ListDrives).await else {
        panic!()
    };
    assert_eq!(l[0].state, DriveState::Mounted, "the mount is still live");
    for req in [
        RequestBody::RemoveDrive {
            drive: d.id.clone(),
        },
        RequestBody::Mount {
            drive: d.id.clone(),
        },
    ] {
        assert_eq!(
            fx.agent.handle(req).await.unwrap_err().code,
            ErrorCode::Conflict
        );
    }

    let flag = fx.mounter.mounted.lock().unwrap()[0].2.clone();
    eventually("the blocking unmount to finish", || async {
        flag.load(Ordering::SeqCst)
    })
    .await;
    let ResponseBody::Drive(i) = ok(
        &fx.agent,
        RequestBody::Unmount {
            drive: d.id.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(i.state, DriveState::Stopped);
    fx.agent.shutdown().await;
}

/// Regression (reviews 4899252932 and 4900690263): shutdown must keep the drive mounted while a
/// snapshot is publishing, then wait for the kept task and confirm unmount before returning.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_waits_for_snapshot_publication_and_unmount() {
    let mut t = fast();
    t.snapshot_every = Duration::from_millis(200);
    t.shutdown_timeout = Duration::from_millis(150);
    let fx = fixture(t, true).await;
    let mount_point = fx._dir.path().join("mount");
    std::fs::create_dir(&mount_point).unwrap();
    let d = add(&fx.agent, "v", mount_point.to_str().unwrap()).await;
    // Snapshot uploads stay in flight until the gate opens, so nothing races a timer.
    fx.transport.close_gate("send_document");
    mount(&fx.agent, &d.id).await;
    *fx.mounter.unmount_delay.lock().unwrap() = Duration::from_millis(10);
    let unmounted = fx.mounter.mounted.lock().unwrap()[0].2.clone();

    eventually("the snapshot upload to start", || async {
        fx.transport.in_flight("send_document") > 0
    })
    .await;

    for _ in 0..2 {
        let result = fx
            .agent
            .handle(RequestBody::Unmount {
                drive: d.id.clone(),
            })
            .await;
        assert!(
            fx.transport.in_flight("send_document") > 0,
            "snapshot upload must still be in flight when unmount responds"
        );
        let e = result.expect_err("a snapshot publication is still running");
        assert_eq!(e.code, ErrorCode::Conflict);

        let ResponseBody::Drives { drives } = ok(&fx.agent, RequestBody::ListDrives).await else {
            panic!()
        };
        assert_eq!(drives[0].state, DriveState::Mounted);
    }
    let agent = fx.agent.clone();
    let mut shutdown = tokio::spawn(async move { agent.shutdown().await });
    // The snapshot cannot finish while the gate is closed, so a shutdown that returns now has
    // not waited for it.
    assert!(
        tokio::time::timeout(Duration::from_millis(500), &mut shutdown)
            .await
            .is_err(),
        "shutdown must not return while a snapshot publication is in progress"
    );
    fx.transport.open_gate("send_document");
    shutdown.await.unwrap();
    assert!(
        unmounted.load(Ordering::SeqCst),
        "shutdown must not return while an unmount or snapshot task is still in progress"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_fences_mounts_after_one_drive_stops() {
    let fx = fixture(fast(), true).await;
    let first_mount = fx._dir.path().join("first-mount");
    let second_mount = fx._dir.path().join("second-mount");
    std::fs::create_dir(&first_mount).unwrap();
    std::fs::create_dir(&second_mount).unwrap();
    let first = add(&fx.agent, "first", first_mount.to_str().unwrap()).await;
    let second = add(&fx.agent, "second", second_mount.to_str().unwrap()).await;
    mount(&fx.agent, &first.id).await;
    mount(&fx.agent, &second.id).await;

    fx.mounter
        .set_unmount_delay(first_mount.to_str().unwrap(), Duration::from_millis(20));
    fx.mounter
        .set_unmount_delay(second_mount.to_str().unwrap(), Duration::from_millis(500));
    let unmounts = fx
        .mounter
        .mounted
        .lock()
        .unwrap()
        .iter()
        .map(|(_, _, flag)| flag.clone())
        .collect::<Vec<_>>();
    let agent = fx.agent.clone();
    let shutdown = tokio::spawn(async move { agent.shutdown().await });

    eventually(
        "the first drive to stop while shutdown waits for the second",
        || async { unmounts[0].load(Ordering::SeqCst) && !unmounts[1].load(Ordering::SeqCst) },
    )
    .await;

    let result = fx
        .agent
        .handle(RequestBody::Mount {
            drive: first.id.clone(),
        })
        .await;
    assert_eq!(
        result.unwrap_err().code,
        ErrorCode::Conflict,
        "an accepted mount request must not restart a drive after its shutdown stop completed"
    );
    assert!(
        shutdown.await.is_ok(),
        "shutdown must finish after draining the request and stopping the remaining drive"
    );
    let mounted = fx.mounter.mounted.lock().unwrap();
    assert_eq!(mounted.len(), 2, "shutdown must not start a third mount");
    assert!(
        mounted
            .iter()
            .all(|(_, _, flag)| flag.load(Ordering::SeqCst))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_drains_an_accepted_mutation_before_stopping_drives() {
    let fx = fixture(fast(), true).await;
    let mount_point = fx._dir.path().join("accepted-drive");
    std::fs::create_dir(&mount_point).unwrap();
    fx.transport.set_latency(Duration::from_millis(350));
    let agent = fx.agent.clone();
    let add = tokio::spawn(async move {
        agent
            .handle(RequestBody::AddDrive(AddDrive {
                name: "accepted".into(),
                channel: None,
                options: opts(mount_point.to_str().unwrap()),
            }))
            .await
    });

    eventually(
        "the accepted drive-add request to reach Telegram",
        || async { fx.transport.in_flight("create_channel") > 0 },
    )
    .await;
    let agent = fx.agent.clone();
    let mut shutdown = tokio::spawn(async move { agent.shutdown().await });
    eventually("shutdown to begin", || async {
        fx.agent.shutdown_requested().is_cancelled()
    })
    .await;

    let shutdown_finished_early =
        match tokio::time::timeout(Duration::from_millis(50), &mut shutdown).await {
            Ok(result) => {
                result.expect("shutdown task must not panic");
                true
            }
            Err(_) => false,
        };
    assert!(matches!(
        add.await
            .expect("accepted request task must not panic")
            .unwrap(),
        ResponseBody::Drive(_)
    ));
    if !shutdown_finished_early {
        shutdown.await.expect("shutdown task must not panic");
    }
    assert!(
        !shutdown_finished_early,
        "shutdown must drain accepted IPC mutations before snapshotting drives"
    );
}

/// Regression (review 4895549932): if the active catalog cannot be set aside, the restore must
/// fail and leave it in place instead of overwriting it.
#[tokio::test]
async fn a_failed_restore_keeps_the_active_catalog() {
    let fx = fixture(fast(), true).await;
    let mapped = fx
        .transport
        .seed_channel("mapped", "ordinary mapped channel")
        .channel;
    let d = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &d.id).await;
    let vol = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    vol.mkdir("/mapped").unwrap();
    ok(
        &fx.agent,
        RequestBody::SetFolderChannel {
            drive: d.id.clone(),
            folder: "/mapped".into(),
            chat_id: Some(mapped.id),
        },
    )
    .await;
    write_file(&vol, "/early.txt", b"early").await;
    write_file(&vol, "/mapped/routed.txt", b"mapped snapshot file").await;
    settled(&fx.agent, &d.id).await;
    ok(
        &fx.agent,
        RequestBody::SnapshotNow {
            drive: d.id.clone(),
        },
    )
    .await;
    ok(
        &fx.agent,
        RequestBody::SetFolderChannel {
            drive: d.id.clone(),
            folder: "/mapped".into(),
            chat_id: None,
        },
    )
    .await;
    write_file(&vol, "/later.txt", b"later").await;
    settled(&fx.agent, &d.id).await;
    ok(
        &fx.agent,
        RequestBody::Unmount {
            drive: d.id.clone(),
        },
    )
    .await;
    drop(vol);
    fx.mounter.mounted.lock().unwrap().clear();

    // a non-empty directory in the backup slot: the catalog cannot be moved there
    let root = fx.paths.volume_dir(&d.id);
    std::fs::create_dir_all(root.join("catalog.db.before-restore").join("x")).unwrap();
    let e = fx
        .agent
        .handle(RequestBody::RestoreCatalog {
            drive: d.id.clone(),
        })
        .await
        .expect_err("the backup could not be made");
    assert_eq!(e.code, ErrorCode::Internal);
    let records = telefs_agent::drive::load_drives(&fx.paths.drives_file()).unwrap();
    let record = records.iter().find(|record| record.id == d.id).unwrap();
    assert!(
        record.folder_channels.is_empty(),
        "routes from a catalog that failed to install must not be persisted"
    );
    let ResponseBody::FolderChannels { mappings, .. } = ok(
        &fx.agent,
        RequestBody::ListFolderChannels {
            drive: d.id.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    assert!(mappings.is_empty());

    mount(&fx.agent, &d.id).await;
    let vol2 = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    assert!(
        vol2.stat("/later.txt").is_ok(),
        "the active catalog is still the one in use"
    );
    fx.agent.shutdown().await;
}

/// Regression (review 4896771016): once encrypted data may exist, disabling encryption would
/// drop the only key that can read it.
#[tokio::test]
async fn encryption_cannot_be_disabled_once_encrypted_data_may_exist() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    let set = |enabled: bool| RequestBody::SetEncryption {
        drive: d.id.clone(),
        enabled,
        password: if enabled {
            Secret::new("password")
        } else {
            Secret::default()
        },
        hint: None,
    };
    // nothing was written yet: switching back and forth is fine
    ok(&fx.agent, set(true)).await;
    let ResponseBody::Drive(i) = ok(&fx.agent, set(false)).await else {
        panic!()
    };
    assert!(!i.encrypted);
    ok(&fx.agent, set(true)).await;

    mount(&fx.agent, &d.id).await;
    let vol = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&vol, "/s.txt", b"encrypted content").await;
    settled(&fx.agent, &d.id).await;
    ok(
        &fx.agent,
        RequestBody::Unmount {
            drive: d.id.clone(),
        },
    )
    .await;

    let e = fx
        .agent
        .handle(set(false))
        .await
        .expect_err("encrypted parts would become unreadable");
    assert_eq!(e.code, ErrorCode::Conflict);
    assert!(
        e.message.starts_with("Files encrypted with this key: 1 ("),
        "{e:?}"
    );
    let ResponseBody::Drives { drives: l } = ok(&fx.agent, RequestBody::ListDrives).await else {
        panic!()
    };
    assert!(l[0].encrypted, "the drive stays encrypted");
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn failed_encryption_marker_save_is_retried_before_mounting() {
    let fx = fixture(fast(), true).await;
    let mount_point = fx._dir.path().join("mount");
    std::fs::create_dir(&mount_point).unwrap();
    let d = add(&fx.agent, "secret", mount_point.to_str().unwrap()).await;
    ok(
        &fx.agent,
        RequestBody::SetEncryption {
            drive: d.id.clone(),
            enabled: true,
            password: Secret::new("password"),
            hint: None,
        },
    )
    .await;

    let save_blocker = fx.paths.drives_file().with_extension("json.tmp");
    std::fs::create_dir(&save_blocker).unwrap();
    assert_eq!(
        fx.agent
            .handle(RequestBody::Mount {
                drive: d.id.clone(),
            })
            .await
            .unwrap_err()
            .code,
        ErrorCode::Internal
    );
    std::fs::remove_dir(&save_blocker).unwrap();

    mount(&fx.agent, &d.id).await;
    let vol = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&vol, "/secret.txt", b"encrypted remote data").await;
    settled(&fx.agent, &d.id).await;
    fx.agent.shutdown().await;

    let (restarted, _) = build(&fx.paths, &fx.transport, fast());
    restarted.start().await;
    ok(
        &restarted,
        RequestBody::UnlockDrive {
            drive: d.id.clone(),
            password: Secret::new("password"),
        },
    )
    .await;
    assert_eq!(
        restarted
            .handle(RequestBody::SetEncryption {
                drive: d.id,
                enabled: false,
                password: Secret::default(),
                hint: None,
            })
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict,
        "the persisted marker keeps encrypted remote parts readable after restart"
    );
    restarted.shutdown().await;
}

/// Regression (review 4896771007): parts that a retained remote catalog snapshot still
/// references are not deleted when their file is overwritten, also across an agent restart;
/// they go once newer snapshots retire that one.
#[tokio::test]
async fn parts_of_retained_snapshots_survive_overwrites_and_restarts() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &d.id).await;
    let vol = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&vol, "/f.txt", b"VERSION-ONE-CONTENT").await;
    settled(&fx.agent, &d.id).await;
    ok(
        &fx.agent,
        RequestBody::SnapshotNow {
            drive: d.id.clone(),
        },
    )
    .await;
    fx.agent.shutdown().await;
    drop(vol);
    fx.mounter.mounted.lock().unwrap().clear();

    let (a2, m2) = build(&fx.paths, &fx.transport, fast());
    a2.start().await;
    mount(&a2, &d.id).await;
    let vol2 = m2.mounted.lock().unwrap()[0].1.clone();
    overwrite(&vol2, "/f.txt", b"VERSION-TWO-CONTENT").await;
    settled(&a2, &d.id).await;
    tokio::time::sleep(Duration::from_millis(400)).await; // many deletion passes
    assert!(remote_contains(&fx, b"VERSION-TWO"));
    assert!(
        remote_contains(&fx, b"VERSION-ONE"),
        "the retained snapshot still references the old parts"
    );

    for _ in 0..2 {
        ok(
            &a2,
            RequestBody::SnapshotNow {
                drive: d.id.clone(),
            },
        )
        .await;
    }
    eventually("the retired parts to be deleted", || async {
        !remote_contains(&fx, b"VERSION-ONE")
    })
    .await;
    a2.shutdown().await;
}

fn transfers_of(info: ResponseBody) -> TransferInfo {
    let ResponseBody::Transfers { transfers } = info else {
        panic!()
    };
    transfers[0].stats
}

async fn wait_import(a: &Ag, id: u64) -> ImportInfo {
    let end = Instant::now() + Duration::from_secs(120);
    loop {
        let ResponseBody::Import(info) = ok(a, RequestBody::ImportStatus { id }).await else {
            panic!()
        };
        if info.state != ImportState::Running {
            return info;
        }
        assert!(Instant::now() < end, "timed out waiting for the import");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn importing_a_path_uploads_it_without_a_local_copy_and_reports_the_diagnostics() {
    // The local-write diagnostics below measure the disk staging queue: pin that mode (the default
    // is the RAM buffer).
    let fx = fixture_with_write_settings(fast(), r#"{"write_mode":"safer_power_loss"}"#).await;
    let d = add(&fx.agent, "imp", "X:").await;
    mount(&fx.agent, &d.id).await;
    let vol = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let src_dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(src_dir.path().join("sub")).unwrap();
    let big: Vec<u8> = (0..600_000u32).map(|i| (i % 249) as u8).collect();
    std::fs::write(src_dir.path().join("film.bin"), &big).unwrap();
    std::fs::write(src_dir.path().join("sub").join("n.txt"), b"IMPORTED-NOTE").unwrap();

    let ResponseBody::Import(started) = ok(
        &fx.agent,
        RequestBody::ImportPath {
            drive: d.id.clone(),
            source: src_dir.path().display().to_string(),
            dest: "/Backup".into(),
            replace: false,
        },
    )
    .await
    else {
        panic!()
    };
    let done = wait_import(&fx.agent, started.id).await;
    assert_eq!(done.state, ImportState::Done, "{:?}", done.message);
    assert_eq!((done.files, done.bytes), (2, 600_013));
    assert_eq!(done.total_bytes, 600_013);

    let h = vol.open_file("/Backup/film.bin").unwrap();
    assert_eq!(vol.read(h, 0, 700_000).await.unwrap(), big);
    assert!(remote_contains(&fx, b"IMPORTED-NOTE"));
    let stats = transfers_of(
        ok(
            &fx.agent,
            RequestBody::Transfers {
                drive: Some(d.id.clone()),
            },
        )
        .await,
    );
    assert_eq!(stats.local_write_staging_bytes, 0, "no local copy was made");
    assert_eq!(stats.upload_queue_bytes, 0);
    assert!(stats.confirmed_bytes >= 600_013);

    // the same bytes through the drive do cost local writes, and the diagnostics say so
    write_file(&vol, "/copied.bin", &big).await;
    settled(&fx.agent, &d.id).await;
    let stats = transfers_of(
        ok(
            &fx.agent,
            RequestBody::Transfers {
                drive: Some(d.id.clone()),
            },
        )
        .await,
    );
    assert!(stats.local_write_staging_bytes >= 600_000, "{stats:?}");
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn an_import_needs_a_mounted_drive_a_readable_source_and_can_be_cancelled() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "imp2", "X:").await;
    let import = |source: &str| RequestBody::ImportPath {
        drive: d.id.clone(),
        source: source.into(),
        dest: "/x".into(),
        replace: false,
    };
    assert_eq!(
        fx.agent
            .handle(import("C:\\anything"))
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict,
        "the drive is not mounted"
    );
    mount(&fx.agent, &d.id).await;
    assert_eq!(
        fx.agent
            .handle(import("Z:\\no\\such\\file"))
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    for body in [
        RequestBody::ImportStatus { id: 77 },
        RequestBody::CancelImport { id: 77 },
    ] {
        assert_eq!(
            fx.agent.handle(body).await.unwrap_err().code,
            ErrorCode::NotFound
        );
    }
    // a source that disappears is reported by the status, not lost
    let src_dir = tempfile::tempdir().unwrap();
    let src = src_dir.path().join("f.bin");
    std::fs::write(&src, vec![1u8; 4096]).unwrap();
    let ResponseBody::Import(info) = ok(&fx.agent, import(&src.display().to_string())).await else {
        panic!()
    };
    ok(&fx.agent, RequestBody::CancelImport { id: info.id }).await;
    let done = wait_import(&fx.agent, info.id).await;
    assert!(matches!(
        done.state,
        ImportState::Cancelled | ImportState::Done
    ));
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn clear_cache_needs_a_mounted_drive_and_reports_the_freed_bytes() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    let error = fx
        .agent
        .handle(RequestBody::ClearCache {
            drive: d.id.clone(),
        })
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(error.message.contains("mount"), "{}", error.message);
    mount(&fx.agent, &d.id).await;
    assert_eq!(
        ok(
            &fx.agent,
            RequestBody::ClearCache {
                drive: d.id.clone()
            }
        )
        .await,
        ResponseBody::CacheCleared { freed_bytes: 0 }
    );
    let missing = fx
        .agent
        .handle(RequestBody::ClearCache {
            drive: "nope".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound);
    fx.agent.shutdown().await;
}

/// Mount a drive, write a file and unmount it, optionally after the upload settled.
async fn drive_with_a_file(fx: &Fx, name: &str, confirmed: bool) -> DriveInfo {
    let d = add(&fx.agent, name, "X:").await;
    mount(&fx.agent, &d.id).await;
    unmount_after_write(fx, &d.id, confirmed).await;
    d
}

async fn unmount_after_write(fx: &Fx, id: &str, confirmed: bool) {
    let vol = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    if !confirmed {
        fx.transport
            .fail_next("save_file_part", 100, TgError::Io("offline".into()));
        fx.transport
            .fail_next("send_document", 100, TgError::Io("offline".into()));
    }
    write_file(&vol, "/f.bin", &vec![3u8; 64 << 10]).await;
    if confirmed {
        settled(&fx.agent, id).await;
    }
    ok(&fx.agent, RequestBody::Unmount { drive: id.into() }).await;
    drop(vol);
    fx.mounter.mounted.lock().unwrap().clear();
}

#[tokio::test]
async fn removing_a_confirmed_drive_deletes_only_its_own_folder() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &d.id).await;
    snapshot_then_unmount(&fx, &d.id).await;
    let other = fx.paths.drive_dir("someone-else");
    std::fs::create_dir_all(other.join("vol")).unwrap();
    assert!(fx.paths.volume_dir(&d.id).exists());

    ok(
        &fx.agent,
        RequestBody::RemoveDrive {
            drive: d.id.clone(),
        },
    )
    .await;

    assert!(!fx.paths.drive_dir(&d.id).exists());
    assert!(
        other.join("vol").exists(),
        "other folders are never touched"
    );
    assert!(fx.paths.drives_file().exists());
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn removing_a_drive_with_files_still_waiting_to_upload_deletes_nothing() {
    // The disk staging queue is what this test measures: pin that mode (the default is the RAM buffer).
    let fx = fixture_with_write_settings(fast(), r#"{"write_mode":"safer_power_loss"}"#).await;
    let d = drive_with_a_file(&fx, "v", false).await;

    let error = fx
        .agent
        .handle(RequestBody::RemoveDrive {
            drive: d.id.clone(),
        })
        .await
        .unwrap_err();

    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(
        error.message.contains("waiting to upload"),
        "{}",
        error.message
    );
    assert!(fx.paths.volume_dir(&d.id).exists());
    let ResponseBody::Drives { drives } = ok(&fx.agent, RequestBody::ListDrives).await else {
        panic!()
    };
    assert_eq!(drives.len(), 1, "the drive stays registered");
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn removing_a_drive_deletes_only_its_subfolder_of_a_custom_cache_folder() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    let custom = fx._dir.path().join("custom-cache");
    std::fs::create_dir_all(&custom).unwrap();
    std::fs::write(custom.join("keep.txt"), b"mine").unwrap();
    let body = serde_json::from_value::<RequestBody>(serde_json::json!({
        "type": "set_storage_options",
        "drive": d.id,
        "cache_limit": 20_000_000_000_u64,
        "read_cache": true,
        "cache_dir": custom.to_string_lossy(),
    }))
    .unwrap();
    ok(&fx.agent, body).await;
    mount(&fx.agent, &d.id).await;
    snapshot_then_unmount(&fx, &d.id).await;
    assert!(
        custom
            .join(format!("{}-v{CURRENT_SCHEMA_VERSION}", d.id))
            .exists(),
        "the drive cached into its subfolder"
    );

    ok(
        &fx.agent,
        RequestBody::RemoveDrive {
            drive: d.id.clone(),
        },
    )
    .await;

    assert!(
        !custom
            .join(format!("{}-v{CURRENT_SCHEMA_VERSION}", d.id))
            .exists()
    );
    assert!(custom.join("keep.txt").exists(), "the shared folder stays");
    assert!(!fx.paths.drive_dir(&d.id).exists());
    fx.agent.shutdown().await;
}

/// Write a file, let it upload, publish a snapshot of the catalog, then unmount.
async fn snapshot_then_unmount(fx: &Fx, id: &str) {
    let vol = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&vol, "/f.bin", &vec![3u8; 64 << 10]).await;
    settled(&fx.agent, id).await;
    ok(&fx.agent, RequestBody::SnapshotNow { drive: id.into() }).await;
    ok(&fx.agent, RequestBody::Unmount { drive: id.into() }).await;
    drop(vol);
    fx.mounter.mounted.lock().unwrap().clear();
}

const NOT_SAVED: &str = "the drive's latest file list is not saved on Telegram yet";

async fn assert_remove_refused_and_nothing_deleted(fx: &Fx, id: &str) {
    let error = fx
        .agent
        .handle(RequestBody::RemoveDrive { drive: id.into() })
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(error.message.contains(NOT_SAVED), "{}", error.message);
    assert!(fx.paths.volume_dir(id).join("catalog.db").exists());
    let ResponseBody::Drives { drives } = ok(&fx.agent, RequestBody::ListDrives).await else {
        panic!()
    };
    assert_eq!(drives.len(), 1, "the drive stays registered");
}

#[tokio::test]
async fn removing_a_drive_whose_latest_changes_were_never_published_deletes_nothing() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &d.id).await;
    let vol = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&vol, "/first.bin", &vec![1u8; 64 << 10]).await;
    settled(&fx.agent, &d.id).await;
    ok(
        &fx.agent,
        RequestBody::SnapshotNow {
            drive: d.id.clone(),
        },
    )
    .await;
    write_file(&vol, "/second.bin", &vec![2u8; 64 << 10]).await; // after the snapshot
    settled(&fx.agent, &d.id).await;
    ok(
        &fx.agent,
        RequestBody::Unmount {
            drive: d.id.clone(),
        },
    )
    .await;
    drop(vol);
    fx.mounter.mounted.lock().unwrap().clear();

    assert_remove_refused_and_nothing_deleted(&fx, &d.id).await;
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn removing_a_drive_with_a_missing_or_damaged_snapshot_ledger_deletes_nothing() {
    for damage in [false, true] {
        let fx = fixture(fast(), true).await;
        let d = add(&fx.agent, "v", "X:").await;
        mount(&fx.agent, &d.id).await;
        snapshot_then_unmount(&fx, &d.id).await;
        let ledger = fx.paths.drive_dir(&d.id).join(BACKUP_LEDGER);
        assert!(ledger.exists(), "a published snapshot leaves a ledger");
        if damage {
            std::fs::write(&ledger, b"{not json").unwrap();
        } else {
            std::fs::remove_file(&ledger).unwrap();
        }
        assert_remove_refused_and_nothing_deleted(&fx, &d.id).await;
        fx.agent.shutdown().await;
    }
}

#[tokio::test]
async fn a_folder_that_cannot_be_deleted_is_reported_not_swallowed() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    let custom = fx._dir.path().join("custom-cache");
    std::fs::create_dir_all(&custom).unwrap();
    let body = serde_json::from_value::<RequestBody>(serde_json::json!({
        "type": "set_storage_options",
        "drive": d.id,
        "cache_limit": 20_000_000_000_u64,
        "read_cache": true,
        "cache_dir": custom.to_string_lossy(),
    }))
    .unwrap();
    ok(&fx.agent, body).await;
    mount(&fx.agent, &d.id).await;
    snapshot_then_unmount(&fx, &d.id).await;
    // the drive's cache subfolder is replaced by a plain file: deleting it as a folder fails
    std::fs::remove_dir_all(custom.join(format!("{}-v{CURRENT_SCHEMA_VERSION}", d.id))).unwrap();
    std::fs::write(
        custom.join(format!("{}-v{CURRENT_SCHEMA_VERSION}", d.id)),
        b"x",
    )
    .unwrap();
    let mut events = fx.agent.subscribe();

    ok(
        &fx.agent,
        RequestBody::RemoveDrive {
            drive: d.id.clone(),
        },
    )
    .await;

    let mut notice = None;
    while let Ok(event) = events.try_recv() {
        if let Event::Notice { message, .. } = event {
            notice = Some(message);
        }
    }
    let notice = notice.expect("the failed deletion is reported to the UI");
    assert!(notice.contains("could not delete"), "{notice}");
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn removing_after_only_reading_files_succeeds_but_a_rename_is_refused() {
    for rename in [false, true] {
        let fx = fixture(fast(), true).await;
        let d = add(&fx.agent, "v", "X:").await;
        mount(&fx.agent, &d.id).await;
        let vol = fx.mounter.mounted.lock().unwrap()[0].1.clone();
        write_file(&vol, "/f.bin", &vec![3u8; 64 << 10]).await;
        settled(&fx.agent, &d.id).await;
        ok(
            &fx.agent,
            RequestBody::SnapshotNow {
                drive: d.id.clone(),
            },
        )
        .await;
        if rename {
            vol.rename("/f.bin", "/g.bin", false).unwrap();
        } else {
            // a read only moves the access time
            let h = vol.open_file("/f.bin").unwrap();
            vol.set_times(h, None, None, Some(987_654_321)).unwrap();
            vol.close(h).unwrap();
        }
        settled(&fx.agent, &d.id).await;
        ok(
            &fx.agent,
            RequestBody::Unmount {
                drive: d.id.clone(),
            },
        )
        .await;
        drop(vol);
        fx.mounter.mounted.lock().unwrap().clear();
        if rename {
            assert_remove_refused_and_nothing_deleted(&fx, &d.id).await;
        } else {
            ok(
                &fx.agent,
                RequestBody::RemoveDrive {
                    drive: d.id.clone(),
                },
            )
            .await;
            assert!(!fx.paths.drive_dir(&d.id).exists());
        }
        fx.agent.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_daily_sync_runs_at_its_time_and_catches_up_after_a_missed_one() {
    const DAY: i64 = 24 * 3600;
    let now = Arc::new(std::sync::atomic::AtomicI64::new(100 * DAY + 2 * 3600));
    let clock = now.clone();
    let mut t = fast();
    t.clock = telefs_agent::schedule::Clock::new(move || (clock.load(Ordering::SeqCst), 0));
    t.schedule_poll = Duration::from_millis(20);
    let fx = fixture(t, true).await;
    let d = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &d.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/a.txt", b"a").await;
    settled(&fx.agent, &d.id).await;
    let ResponseBody::Drive(info) = ok(
        &fx.agent,
        RequestBody::SetSnapshotInterval {
            drive: d.id.clone(),
            interval_secs: 3_600,
            daily_at: Some(3 * 60),
        },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(info.snapshot_daily_at, Some(180));
    let published = || fx.transport.calls("send_document");
    let before = published();
    let quiet = || tokio::time::sleep(Duration::from_millis(300));
    quiet().await;
    assert_eq!(published(), before, "02:00 is not due yet");

    now.store(100 * DAY + 3 * 3600 + 1, Ordering::SeqCst);
    eventually("the 03:00 run", || async { published() > before }).await;
    let ran = published();
    quiet().await;
    assert_eq!(published(), ran, "once a day");

    ok(
        &fx.agent,
        RequestBody::Unmount {
            drive: d.id.clone(),
        },
    )
    .await;
    now.store(103 * DAY + 12 * 3600, Ordering::SeqCst);
    mount(&fx.agent, &d.id).await;
    let volume = fx.mounter.mounted.lock().unwrap().last().unwrap().1.clone();
    write_file(&volume, "/b.txt", b"b").await;
    eventually("the missed run", || async { published() > ran }).await;
    fx.agent.shutdown().await;
}

async fn set_pause(a: &Ag, drive: &str, volume: &Vol, path: &str, paused: bool) {
    let file = volume
        .upload_progress(0)
        .unwrap()
        .0
        .into_iter()
        .find(|file| file.path == path)
        .unwrap();
    ok(
        a,
        RequestBody::SetUploadPaused {
            drive: drive.into(),
            path: file.path,
            node: file.node,
            publication_id: file.publication_id,
            paused,
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_with_a_paused_ram_upload_stays_reachable_until_it_is_resumed() {
    let fx = fixture_with_write_settings(
        short_stop(),
        r#"{"write_mode":"save_ssd","write_buffer_mb":8}"#,
    )
    .await;
    let drive = add(&fx.agent, "Paused RAM shutdown", "X:").await;
    mount(&fx.agent, &drive.id).await;
    hold_uploads(&fx.transport);
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let data = vec![0x4b; 64 << 10];
    write_file(&volume, "/paused.bin", &data).await;
    set_pause(&fx.agent, &drive.id, &volume, "/paused.bin", true).await;

    // A refused unmount leaves the drive mounted and its uploader running.
    let refused = fx
        .agent
        .handle(RequestBody::Unmount {
            drive: drive.id.clone(),
        })
        .await;
    assert!(
        matches!(&refused, Err(error) if error.message.contains("paused")),
        "{refused:?}"
    );
    assert!(
        volume.create("/still-mounted.bin").is_ok(),
        "the drive must stay usable while a paused upload holds it"
    );

    let agent = fx.agent.clone();
    let mut stopping = tokio::spawn(async move { agent.shutdown().await });
    assert!(
        tokio::time::timeout(Duration::from_millis(1500), &mut stopping)
            .await
            .is_err(),
        "the agent must not exit while its RAM edits are unsaved"
    );
    release_uploads(&fx.transport);
    // The window can still reach the agent, so the user can resume.
    let mut admitted = false;
    for _ in 0..100 {
        if fx
            .agent
            .handle(RequestBody::UploadProgress {
                drive: Some(drive.id.clone()),
            })
            .await
            .is_ok()
        {
            admitted = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(admitted, "shutdown closed the agent to the user");
    set_pause(&fx.agent, &drive.id, &volume, "/paused.bin", false).await;

    tokio::time::timeout(Duration::from_secs(20), stopping)
        .await
        .expect("the shutdown ends once the upload is resumed")
        .unwrap();
    assert!(remote_contains(&fx, &data));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paused_upload_saved_on_disk_does_not_hold_a_ram_buffer_shutdown() {
    let fx = fixture_with_write_settings(
        short_stop(),
        r#"{"write_mode":"safer_power_loss","write_buffer_mb":8}"#,
    )
    .await;
    let drive = add(&fx.agent, "Paused on disk", "X:").await;
    mount(&fx.agent, &drive.id).await;
    hold_uploads(&fx.transport);
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/on-disk.bin", &vec![0x2f; 64 << 10]).await;
    set_pause(&fx.agent, &drive.id, &volume, "/on-disk.bin", true).await;
    fx.agent.shutdown().await;

    std::fs::write(
        fx.paths.ui_settings_file(),
        r#"{"write_mode":"save_ssd","write_buffer_mb":8}"#,
    )
    .unwrap();
    let (restarted, _mounter) = build(&fx.paths, &fx.transport, short_stop());
    restarted.start().await;
    mount(&restarted, &drive.id).await;

    tokio::time::timeout(Duration::from_secs(20), restarted.shutdown())
        .await
        .expect("data already on disk must not keep the agent alive");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_daily_sync_runs_once_when_the_local_hour_repeats() {
    use std::sync::atomic::AtomicI64;
    const DAY: i64 = 24 * 3600;
    // local 01:00, one hour ahead of UTC
    let time = Arc::new((AtomicI64::new(100 * DAY), AtomicI64::new(3600)));
    let clock = time.clone();
    let mut t = fast();
    t.clock = telefs_agent::schedule::Clock::new(move || {
        (
            clock.0.load(Ordering::SeqCst),
            clock.1.load(Ordering::SeqCst),
        )
    });
    t.schedule_poll = Duration::from_millis(20);
    let fx = fixture(t, true).await;
    let d = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &d.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/a.txt", b"a").await;
    settled(&fx.agent, &d.id).await;
    ok(
        &fx.agent,
        RequestBody::SetSnapshotInterval {
            drive: d.id.clone(),
            interval_secs: 3_600,
            daily_at: Some(90),
        },
    )
    .await;
    let published = || fx.transport.calls("send_document");
    let quiet = || tokio::time::sleep(Duration::from_millis(300));
    let before = published();

    time.0.store(100 * DAY + 1801, Ordering::SeqCst); // first 01:30
    eventually("the first 01:30", || async { published() > before }).await;
    quiet().await;
    let ran = published();

    // the clock goes back an hour and shows 01:30 again
    time.1.store(0, Ordering::SeqCst);
    time.0.store(100 * DAY + 5401, Ordering::SeqCst);
    quiet().await;
    assert_eq!(published(), ran, "the repeated 01:30 is the same day's run");

    time.0.store(101 * DAY + 5401, Ordering::SeqCst);
    eventually("the next day's run", || async { published() > ran }).await;
    fx.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_upload_that_fails_after_the_drive_left_is_retried_by_the_next_unmount() {
    let fx = fixture_with_write_settings(
        short_stop(),
        r#"{"write_mode":"save_ssd","write_buffer_mb":8}"#,
    )
    .await;
    let drive = add(&fx.agent, "Failed after unmount", "X:").await;
    mount(&fx.agent, &drive.id).await;
    hold_uploads(&fx.transport);
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let data = vec![0x58; 64 << 10];
    write_file(&volume, "/failed.bin", &data).await;
    let unmount = || {
        fx.agent.handle(RequestBody::Unmount {
            drive: drive.id.clone(),
        })
    };
    assert!(unmount().await.is_err(), "the upload is still held");

    fx.transport
        .fail_next("send_document", 1, TgError::rpc(400, "MEDIA_INVALID", None));
    release_uploads(&fx.transport);
    eventually("the upload to fail for good", || async {
        volume.stats().unwrap().queue.failed == 1
    })
    .await;

    // The drive is already gone: nothing but another stop attempt can move this file. The retry is
    // held past the stop budget, as a slow network or disk would: that stop is refused too, but it
    // has queued the upload again, and the uploader it left running finishes it.
    hold_uploads(&fx.transport);
    assert!(unmount().await.is_err(), "the retry is still held");
    assert_eq!(
        volume.stats().unwrap().queue.failed,
        0,
        "the next unmount retries the failed upload"
    );
    release_uploads(&fx.transport);
    eventually("the retried upload", || async {
        remote_contains(&fx, &data)
            && volume.stats().unwrap().queue.queued == 0
            && volume.stats().unwrap().queue.uploading == 0
    })
    .await;
    unmount()
        .await
        .expect("nothing is left that could refuse the unmount");
    fx.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_daily_time_that_cannot_be_saved_leaves_the_pending_run_due() {
    const DAY: i64 = 24 * 3600;
    let now = Arc::new(std::sync::atomic::AtomicI64::new(100 * DAY + 2 * 3600));
    let clock = now.clone();
    let mut t = fast();
    t.clock = telefs_agent::schedule::Clock::new(move || (clock.load(Ordering::SeqCst), 0));
    t.schedule_poll = Duration::from_millis(20);
    let fx = fixture(t, true).await;
    let d = add(&fx.agent, "v", "X:").await;
    let daily = |minute| RequestBody::SetSnapshotInterval {
        drive: d.id.clone(),
        interval_secs: 3_600,
        daily_at: Some(minute),
    };
    ok(&fx.agent, daily(3 * 60)).await;

    // 03:00 passes while the drive is not mounted: its run is pending
    now.store(100 * DAY + 3 * 3600 + 1, Ordering::SeqCst);
    // a directory where the drive records are written first makes the save fail
    let block = fx.paths.drives_file().with_extension("json.tmp");
    std::fs::create_dir(&block).unwrap();
    assert!(fx.agent.handle(daily(2 * 60 + 30)).await.is_err());
    std::fs::remove_dir(&block).unwrap();

    let before = fx.transport.calls("send_document");
    mount(&fx.agent, &d.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/a.txt", b"a").await;
    eventually("the pending 03:00 run", || async {
        // the file upload is one document, the catalog snapshot another
        fx.transport.calls("send_document") > before + 1
    })
    .await;
    fx.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_daily_run_of_the_old_time_does_not_overwrite_the_new_times_marker() {
    const DAY: i64 = 24 * 3600;
    let now = Arc::new(std::sync::atomic::AtomicI64::new(99 * DAY + 12 * 3600));
    let clock = now.clone();
    let mut t = fast();
    t.clock = telefs_agent::schedule::Clock::new(move || (clock.load(Ordering::SeqCst), 0));
    t.schedule_poll = Duration::from_millis(20);
    let fx = fixture(t, true).await;
    let d = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &d.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let daily = |minute| RequestBody::SetSnapshotInterval {
        drive: d.id.clone(),
        interval_secs: 3_600,
        daily_at: Some(minute),
    };
    ok(&fx.agent, daily(18 * 60)).await;
    write_file(&volume, "/a.txt", b"a").await;
    settled(&fx.agent, &d.id).await;

    // yesterday's 18:00 run starts late and is still publishing when the time is changed
    let before = fx.transport.calls("send_document");
    fx.transport.close_gate("send_document");
    now.store(100 * DAY + 10 * 3600, Ordering::SeqCst);
    eventually("the late 18:00 run", || async {
        fx.transport.calls("send_document") > before
    })
    .await;
    ok(&fx.agent, daily(9 * 60)).await;
    fx.transport.open_gate("send_document");

    // long enough for the released publish to finish and for a run it unlocks to start
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        fx.transport.calls("send_document"),
        before + 1,
        "today's 09:00 passed before it was chosen: it must not run"
    );
    let marker = fx.paths.drive_dir(&d.id).join("daily-sync-day");
    assert_eq!(
        std::fs::read_to_string(marker).unwrap(),
        "100 540",
        "today's 09:00 passed before it was chosen, so it stays served"
    );
    fx.agent.shutdown().await;
}

/// Real `TelegramStorage` limits (the agent's own): many small files must publish side by side,
/// also when they arrive after the uploader already started on the first one.
#[tokio::test]
async fn many_small_files_upload_side_by_side_with_telegram_limits() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "small files", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    hold_uploads(&fx.transport);
    fx.transport.open_gate("save_file_part");

    write_file(&volume, "/first.txt", b"first").await;
    eventually("the first file to reach Telegram", || async {
        fx.transport.in_flight("send_document") == 1
    })
    .await;
    for i in 0..32 {
        write_file(&volume, &format!("/small-{i}.txt"), b"tiny").await;
    }
    let widened = tokio::time::timeout(Duration::from_secs(10), async {
        while fx.transport.in_flight("send_document") < 8 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .is_ok();
    let in_flight = fx.transport.in_flight("send_document");

    release_uploads(&fx.transport);
    settled(&fx.agent, &drive.id).await;
    fx.agent.shutdown().await;
    assert!(
        widened,
        "only {in_flight} small files were being published at once"
    );
}

/// Files that fill a whole chunk window stay two at a time, and do not keep small ones waiting.
#[tokio::test]
async fn large_files_upload_two_at_a_time_and_let_small_files_pass() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "mixed files", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    hold_uploads(&fx.transport);
    fx.transport.open_gate("save_file_part");

    let large = vec![0x42; 16 << 20];
    for i in 0..4 {
        write_file(&volume, &format!("/large-{i}.bin"), &large).await;
    }
    eventually("two large files to reach Telegram", || async {
        fx.transport.in_flight("send_document") >= 2
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(fx.transport.in_flight("send_document"), 2);

    for i in 0..16 {
        write_file(&volume, &format!("/small-{i}.txt"), b"tiny").await;
    }
    eventually("small files to fill the other slots", || async {
        fx.transport.in_flight("send_document") == 8
    })
    .await;

    release_uploads(&fx.transport);
    settled(&fx.agent, &drive.id).await;
    fx.agent.shutdown().await;
}

/// With the RAM write buffer an edit made before the login is confirmed could be stranded in
/// memory by a rejection, so the provisional mount takes none.
#[tokio::test]
async fn a_provisional_ram_mount_is_read_only_until_the_session_is_confirmed() {
    let (fx, _) = restart_with_an_unanswered_session_check().await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();

    let written = async {
        let h = volume.create("/during.txt")?;
        volume.write(h, 0, b"typed before the answer").await?;
        volume.close(h)
    }
    .await;
    assert!(written.is_err(), "a provisional RAM mount accepted a write");
    assert!(volume.mkdir("/folder").is_err());
    assert!(volume.rename("/pending.txt", "/moved.txt", false).is_err());
    assert!(volume.delete("/pending.txt").is_err());
    assert_eq!(volume.memory_staging_stats().0, 0);

    fx.transport.set_authorized(false);
    eventually("the login to be rejected", || async {
        ok(&fx.agent, RequestBody::AuthStatus).await == ResponseBody::Auth(AuthInfo::LoggedOut)
    })
    .await;
    let ResponseBody::Drives { drives } = ok(&fx.agent, RequestBody::ListDrives).await else {
        panic!()
    };
    assert_eq!(drives[0].state, DriveState::Stopped);
    assert_eq!(volume.memory_staging_stats().0, 0);
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn a_provisional_ram_mount_takes_writes_once_the_session_is_confirmed() {
    let (fx, id) = restart_with_an_unanswered_session_check().await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    eventually("the login to be confirmed", || async {
        ok(&fx.agent, RequestBody::AuthStatus).await == ResponseBody::Auth(AuthInfo::LoggedIn)
    })
    .await;
    write_file(&volume, "/after.txt", b"typed after the answer").await;
    settled(&fx.agent, &id).await;
    fx.agent.shutdown().await;
}

/// An agent restarted with one auto-mount drive and a saved, still valid login.
async fn restartable_drive() -> Fx {
    let mut fx = fixture(fast(), true).await;
    let mut options = opts("X:");
    options.auto_mount = true;
    ok(
        &fx.agent,
        RequestBody::AddDrive(AddDrive {
            name: "Drive".into(),
            channel: None,
            options,
        }),
    )
    .await;
    fx.agent.shutdown().await;
    (fx.agent, fx.mounter) = build(&fx.paths, &fx.transport, fast());
    fx
}

async fn in_flight(t: &FakeTransport, op: &'static str) {
    eventually(op, || async { t.in_flight(op) == 1 }).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn logout_cancels_a_stalled_code_submission() {
    let fx = fixture(fast(), false).await;
    ok(
        &fx.agent,
        RequestBody::AuthRequestCode {
            phone: Secret::new("+15550000000"),
        },
    )
    .await;
    fx.transport.close_gate("sign_in");
    let agent = fx.agent.clone();
    let submission = tokio::spawn(async move {
        agent
            .handle(RequestBody::AuthSubmitCode {
                code: Secret::new("12345"),
            })
            .await
    });
    in_flight(&fx.transport, "sign_in").await;

    let agent = fx.agent.clone();
    let mut logout = tokio::spawn(async move { agent.handle(RequestBody::AuthLogout).await });
    let logout_before_release = tokio::time::timeout(Duration::from_secs(1), &mut logout).await;
    let logout_was_prompt = logout_before_release.is_ok();

    fx.transport.open_gate("sign_in");
    let submission_result = tokio::time::timeout(Duration::from_secs(5), submission)
        .await
        .expect("the code submission did not leave the fake Telegram call")
        .unwrap();
    let logout_result = match logout_before_release {
        Ok(joined) => joined.unwrap(),
        Err(_) => tokio::time::timeout(Duration::from_secs(5), &mut logout)
            .await
            .expect("logout did not finish after the fake Telegram call was released")
            .unwrap(),
    };
    fx.agent.shutdown().await;

    assert!(
        logout_was_prompt,
        "logout waited for the stalled sign-in RPC"
    );
    assert!(
        submission_result.is_err(),
        "logout did not cancel code submission"
    );
    assert!(logout_result.is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_cancels_a_stalled_code_submission_before_draining_requests() {
    let fx = fixture(fast(), false).await;
    ok(
        &fx.agent,
        RequestBody::AuthRequestCode {
            phone: Secret::new("+15550000000"),
        },
    )
    .await;
    fx.transport.close_gate("sign_in");
    let agent = fx.agent.clone();
    let submission = tokio::spawn(async move {
        agent
            .handle(RequestBody::AuthSubmitCode {
                code: Secret::new("12345"),
            })
            .await
    });
    in_flight(&fx.transport, "sign_in").await;

    let agent = fx.agent.clone();
    let mut shutdown = tokio::spawn(async move { agent.shutdown().await });
    let shutdown_before_release = tokio::time::timeout(Duration::from_secs(1), &mut shutdown).await;
    let shutdown_was_prompt = shutdown_before_release.is_ok();

    fx.transport.open_gate("sign_in");
    let submission_result = tokio::time::timeout(Duration::from_secs(5), submission)
        .await
        .expect("the code submission did not leave the fake Telegram call")
        .unwrap();
    if shutdown_before_release.is_err() {
        tokio::time::timeout(Duration::from_secs(5), &mut shutdown)
            .await
            .expect("shutdown did not drain after the fake Telegram call was released")
            .unwrap();
    }

    assert!(
        shutdown_was_prompt,
        "shutdown waited for the stalled sign-in RPC"
    );
    assert!(
        submission_result.is_err(),
        "shutdown did not cancel code submission"
    );
}

/// Signs out while the session check is unanswered; the old session's answer arrives after the
/// drives were stopped and before Telegram confirmed the sign-out.
async fn sign_out_across_the_session_check(fx: &Fx) {
    in_flight(&fx.transport, "is_authorized").await;
    fx.transport.close_gate("log_out");
    let agent = fx.agent.clone();
    let logout = tokio::spawn(async move { agent.handle(RequestBody::AuthLogout).await });
    in_flight(&fx.transport, "log_out").await;
    fx.transport.open_gate("is_authorized");
    tokio::time::sleep(Duration::from_millis(200)).await;
    fx.transport.open_gate("log_out");
    logout.await.unwrap().unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;

    let mounted = fx.mounter.mounted.lock().unwrap().clone();
    assert!(
        mounted.iter().all(|m| m.2.load(Ordering::SeqCst)),
        "a drive was mounted with the session that was being signed out"
    );
    let ResponseBody::Drives { drives } = ok(&fx.agent, RequestBody::ListDrives).await else {
        panic!()
    };
    assert_eq!(drives[0].state, DriveState::Stopped);
    assert_eq!(
        ok(&fx.agent, RequestBody::AuthStatus).await,
        ResponseBody::Auth(AuthInfo::LoggedOut)
    );
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn a_startup_check_finishing_during_logout_mounts_nothing() {
    let fx = restartable_drive().await;
    fx.transport.close_gate("is_authorized");
    let agent = fx.agent.clone();
    let startup = tokio::spawn(async move { agent.start().await });
    sign_out_across_the_session_check(&fx).await;
    startup.await.unwrap();
}

#[tokio::test]
async fn a_retried_check_finishing_during_logout_mounts_nothing() {
    let fx = restartable_drive().await;
    fx.transport
        .fail_next("is_authorized", 1, TgError::Io("no network".into()));
    fx.agent.start().await;
    // no await since `start` returned: the retry has not run yet
    fx.transport.close_gate("is_authorized");
    sign_out_across_the_session_check(&fx).await;
}

/// A restarted agent whose auto-mount drive has no local catalog, so mounting it starts with a
/// remote restore, and Telegram does not answer that.
async fn restart_with_an_unanswered_restore(logged_in_start: bool) -> (Fx, String) {
    let fx = restartable_drive().await;
    let id = load_drives(&fx.paths.drives_file()).unwrap()[0].id.clone();
    fx.transport.close_gate("pinned_messages");
    if logged_in_start {
        let agent = fx.agent.clone();
        tokio::spawn(async move { agent.start().await });
        in_flight(&fx.transport, "pinned_messages").await;
    }
    (fx, id)
}

/// The answer to a request that must not wait for the unanswered restore.
async fn promptly(a: &Ag, what: &str, b: RequestBody) -> Result<ResponseBody, ErrorBody> {
    tokio::time::timeout(Duration::from_secs(5), a.handle(b))
        .await
        .unwrap_or_else(|_| panic!("{what} waited for the remote"))
}

async fn assert_signed_out_and_unmounted(fx: &Fx) {
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(fx.mounter.mounted.lock().unwrap().is_empty());
    let ResponseBody::Drives { drives } = ok(&fx.agent, RequestBody::ListDrives).await else {
        panic!()
    };
    assert_eq!(drives[0].state, DriveState::Stopped);
}

#[tokio::test]
async fn the_window_is_not_left_checking_while_a_startup_mount_restores() {
    let (fx, _) = restart_with_an_unanswered_restore(true).await;
    assert_eq!(
        promptly(&fx.agent, "AuthStatus", RequestBody::AuthStatus).await,
        Ok(ResponseBody::Auth(AuthInfo::LoggedIn))
    );
    promptly(&fx.agent, "ListDrives", RequestBody::ListDrives)
        .await
        .unwrap();
    fx.transport.open_gate("pinned_messages");
    eventually("the restored drive to mount", || async {
        fx.mounter.mounted.lock().unwrap().len() == 1
    })
    .await;
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn logout_does_not_wait_for_a_startup_restore_and_nothing_mounts() {
    let (fx, _) = restart_with_an_unanswered_restore(true).await;
    promptly(&fx.agent, "AuthLogout", RequestBody::AuthLogout)
        .await
        .unwrap();
    fx.transport.open_gate("pinned_messages");
    assert_signed_out_and_unmounted(&fx).await;
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn logout_does_not_wait_for_a_catalog_restore_request() {
    let (fx, drive) = restart_with_an_unanswered_restore(false).await;
    fx.transport.set_authorized(true);
    let mut records = load_drives(&fx.paths.drives_file()).unwrap();
    records[0].options.auto_mount = false;
    save_drives(&fx.paths.drives_file(), &records).unwrap();
    let (agent, _) = build(&fx.paths, &fx.transport, fast());
    agent.start().await;
    let restoring = agent.clone();
    let request = tokio::spawn(async move {
        restoring
            .handle(RequestBody::RestoreCatalog { drive })
            .await
    });
    in_flight(&fx.transport, "pinned_messages").await;
    promptly(&agent, "AuthLogout", RequestBody::AuthLogout)
        .await
        .unwrap();
    assert!(request.await.unwrap().is_err());
    agent.shutdown().await;
}

#[tokio::test]
async fn logout_does_not_wait_for_an_encryption_key_lookup() {
    let (fx, drive) = restart_with_an_unanswered_restore(false).await;
    let mut records = load_drives(&fx.paths.drives_file()).unwrap();
    records[0].options.auto_mount = false;
    save_drives(&fx.paths.drives_file(), &records).unwrap();
    let (agent, _) = build(&fx.paths, &fx.transport, fast());
    agent.start().await;
    let looking = agent.clone();
    let request = tokio::spawn(async move {
        looking
            .handle(RequestBody::SetEncryption {
                drive,
                enabled: true,
                password: Secret::new("password1"),
                hint: None,
            })
            .await
    });
    in_flight(&fx.transport, "pinned_messages").await;
    promptly(&agent, "AuthLogout", RequestBody::AuthLogout)
        .await
        .unwrap();
    assert!(request.await.unwrap().is_err());
    agent.shutdown().await;
}

#[tokio::test]
async fn shutdown_does_not_wait_for_a_mount_request_that_is_restoring() {
    let (fx, drive) = restart_with_an_unanswered_restore(false).await;
    let mut records = load_drives(&fx.paths.drives_file()).unwrap();
    records[0].options.auto_mount = false;
    save_drives(&fx.paths.drives_file(), &records).unwrap();
    let (agent, mounter) = build(&fx.paths, &fx.transport, fast());
    agent.start().await;
    let mounting = agent.clone();
    let request = tokio::spawn(async move { mounting.handle(RequestBody::Mount { drive }).await });
    in_flight(&fx.transport, "pinned_messages").await;
    tokio::time::timeout(Duration::from_secs(5), agent.shutdown())
        .await
        .expect("shutdown waited for the remote restore");
    assert!(request.await.unwrap().is_err());
    assert!(mounter.mounted.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_mount_requested_during_sign_out_mounts_nothing() {
    let fx = restartable_drive().await;
    let id = load_drives(&fx.paths.drives_file()).unwrap()[0].id.clone();
    let mut records = load_drives(&fx.paths.drives_file()).unwrap();
    records[0].options.auto_mount = false;
    save_drives(&fx.paths.drives_file(), &records).unwrap();
    let (agent, mounter) = build(&fx.paths, &fx.transport, fast());
    agent.start().await;
    fx.transport.close_gate("log_out");
    let signing_out = agent.clone();
    let logout = tokio::spawn(async move { signing_out.handle(RequestBody::AuthLogout).await });
    in_flight(&fx.transport, "log_out").await;
    let mounted = agent.handle(RequestBody::Mount { drive: id }).await;
    fx.transport.open_gate("log_out");
    logout.await.unwrap().unwrap();
    assert!(mounted.is_err(), "a drive mounted during sign-out");
    assert!(mounter.mounted.lock().unwrap().is_empty());
    agent.shutdown().await;
}

#[tokio::test]
async fn unmount_cancels_a_mount_that_is_still_restoring() {
    let (fx, id) = restart_with_an_unanswered_restore(true).await;
    promptly(&fx.agent, "Unmount", RequestBody::Unmount { drive: id })
        .await
        .unwrap();
    fx.transport.open_gate("pinned_messages");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(fx.mounter.mounted.lock().unwrap().is_empty());
    let ResponseBody::Drives { drives } = ok(&fx.agent, RequestBody::ListDrives).await else {
        panic!()
    };
    assert_eq!(drives[0].state, DriveState::Stopped);
    fx.agent.shutdown().await;
}

/// A manual snapshot is still waited for by a stop, but only within the stop budget, and it does
/// not freeze the drive list.
#[tokio::test]
async fn a_slow_manual_snapshot_delays_sign_out_only_by_the_stop_budget() {
    let fx = fixture(short_stop(), true).await;
    let drive = add(&fx.agent, "snapshot", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/a.txt", b"content").await;
    settled(&fx.agent, &drive.id).await;
    fx.transport.close_gate("pin_message");
    let (agent, id) = (fx.agent.clone(), drive.id.clone());
    let snapshot =
        tokio::spawn(async move { agent.handle(RequestBody::SnapshotNow { drive: id }).await });
    in_flight(&fx.transport, "pin_message").await;

    promptly(&fx.agent, "ListDrives", RequestBody::ListDrives)
        .await
        .unwrap();
    let refused = promptly(&fx.agent, "AuthLogout", RequestBody::AuthLogout).await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::Conflict);
    assert!(
        !fx.mounter.mounted.lock().unwrap()[0]
            .2
            .load(Ordering::SeqCst)
    );

    fx.transport.open_gate("pin_message");
    snapshot.await.unwrap().unwrap();
    ok(&fx.agent, RequestBody::AuthLogout).await;
    fx.agent.shutdown().await;
}

/// Everything a mounted drive can ask of Telegram.
fn drive_calls(t: &FakeTransport) -> Vec<(&'static str, u64)> {
    [
        "is_premium",
        "get_message",
        "get_file",
        "save_file_part",
        "send_document",
        "delete_messages",
        "pinned_messages",
        "find_document_by_marker",
    ]
    .into_iter()
    .map(|op| (op, t.calls(op)))
    .collect()
}

#[tokio::test]
async fn a_provisional_mount_asks_telegram_nothing_until_the_session_is_confirmed() {
    let mut fx = fixture(fast(), true).await;
    let mut options = opts("X:");
    options.auto_mount = true;
    let ResponseBody::Drive(drive) = ok(
        &fx.agent,
        RequestBody::AddDrive(AddDrive {
            name: "Drive".into(),
            channel: None,
            options,
        }),
    )
    .await
    else {
        panic!()
    };
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/remote.txt", b"only on Telegram").await;
    settled(&fx.agent, &drive.id).await;
    ok(
        &fx.agent,
        RequestBody::ClearCache {
            drive: drive.id.clone(),
        },
    )
    .await;
    fx.agent.shutdown().await;
    drop(volume);

    fx.transport.never_answer_next_call("is_authorized");
    fx.transport
        .fail_next("is_authorized", 5, TgError::Io("no network".into()));
    (fx.agent, fx.mounter) = build(&fx.paths, &fx.transport, fast());
    let before = drive_calls(&fx.transport);
    tokio::time::pause();
    let agent = fx.agent.clone();
    let startup = tokio::spawn(async move { agent.start().await });
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(30)).await;
    startup.await.unwrap();
    tokio::time::resume();

    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let h = volume.open_file("/remote.txt").unwrap();
    let read = volume.read(h, 0, 16).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        ok(&fx.agent, RequestBody::AuthStatus).await,
        ResponseBody::Auth(AuthInfo::Checking)
    );
    assert_eq!(drive_calls(&fx.transport), before);
    assert!(read.is_err(), "remote content cannot be read yet");

    let premium = fx.transport.calls("is_premium");
    eventually("the premium probe after the login is confirmed", || async {
        fx.transport.calls("is_premium") > premium
    })
    .await;
    assert_eq!(volume.read(h, 0, 16).await.unwrap(), b"only on Telegram");
    volume.close(h).unwrap();
    fx.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crash_between_saving_a_daily_time_and_its_marker_runs_nothing_retroactively() {
    const DAY: i64 = 24 * 3600;
    let now = Arc::new(std::sync::atomic::AtomicI64::new(100 * DAY + 10 * 3600));
    let clock = now.clone();
    let mut t = fast();
    t.clock = telefs_agent::schedule::Clock::new(move || (clock.load(Ordering::SeqCst), 0));
    t.schedule_poll = Duration::from_millis(20);
    let fx = fixture(t.clone(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    ok(
        &fx.agent,
        RequestBody::SetSnapshotInterval {
            drive: d.id.clone(),
            interval_secs: 3_600,
            daily_at: Some(18 * 60),
        },
    )
    .await;
    fx.agent.shutdown().await;

    // what a crash leaves: the new time is saved, the marker is still the old time's
    let mut records = load_drives(&fx.paths.drives_file()).unwrap();
    records[0].snapshot_daily_at = Some(9 * 60);
    save_drives(&fx.paths.drives_file(), &records).unwrap();

    let (agent, mounter) = build(&fx.paths, &fx.transport, t);
    agent.start().await;
    let before = fx.transport.calls("send_document");
    mount(&agent, &d.id).await;
    let volume = mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/a.txt", b"a").await;
    settled(&agent, &d.id).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        fx.transport.calls("send_document"),
        before + 1,
        "only the file: today's 09:00 passed before it was chosen"
    );
    agent.shutdown().await;
}

#[tokio::test]
async fn removing_an_import_leaves_a_colliding_user_folder_and_the_drive_mountable() {
    let fx = fixture_with_write_settings(fast(), r#"{"language":"pt-BR"}"#).await;
    let drive = add(&fx.agent, "imports", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let dialog = fx.transport.seed_group("Reference group");
    let root = format!("/Canais/Reference group ({})", dialog.id);
    let mine = format!("{root}/mine.txt");
    volume.mkdir("/Canais").unwrap();
    volume.mkdir(&root).unwrap();
    volume.close(volume.create(&mine).unwrap()).unwrap();

    // removed while mounted, then removed while stopped and mounted again
    for stopped in [false, true] {
        ok(
            &fx.agent,
            RequestBody::ImportChat {
                chat_id: dialog.id,
                options: Default::default(),
            },
        )
        .await;
        if stopped {
            ok(
                &fx.agent,
                RequestBody::Unmount {
                    drive: drive.id.clone(),
                },
            )
            .await;
        }
        ok(
            &fx.agent,
            RequestBody::RemoveImportedChat { chat_id: dialog.id },
        )
        .await;
    }
    mount(&fx.agent, &drive.id).await;

    let remounted = fx.mounter.mounted.lock().unwrap()[1].1.clone();
    assert!(remounted.stat(&mine).is_ok(), "the user's folder was lost");
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn removing_an_import_survives_a_failure_between_its_two_writes() {
    let fx = fixture_with_write_settings(fast(), r#"{"language":"pt-BR"}"#).await;
    let drive = add(&fx.agent, "imports", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let dialog = fx.transport.seed_group("Reference group");
    fx.transport
        .seed_document(dialog.id, "reference.txt", b"remote".to_vec());
    let root = format!("/Canais/Reference group ({})", dialog.id);
    ok(
        &fx.agent,
        RequestBody::ImportChat {
            chat_id: dialog.id,
            options: Default::default(),
        },
    )
    .await;
    eventually("the imported folder", || async {
        volume.stat(&root).is_ok()
    })
    .await;
    let unmount = RequestBody::Unmount {
        drive: drive.id.clone(),
    };
    ok(&fx.agent, unmount.clone()).await;

    // the registry cannot be rewritten: the removal stops between its two writes
    let paths = fx.paths.clone();
    let blocker = paths.imported_chats_file().with_extension("json.tmp");
    std::fs::create_dir(&blocker).unwrap();
    let remove = RequestBody::RemoveImportedChat { chat_id: dialog.id };
    assert!(fx.agent.handle(remove.clone()).await.is_err());
    let saved = std::fs::read_to_string(paths.drives_file()).unwrap();
    assert!(
        saved.contains(&root),
        "no cleanup intent was saved: {saved}"
    );

    // still imported, so a mount must not take its folder away
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[1].1.clone();
    assert!(volume.stat(&root).is_ok());
    ok(&fx.agent, unmount).await;

    std::fs::remove_dir(&blocker).unwrap();
    ok(&fx.agent, remove).await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[2].1.clone();
    assert!(volume.stat(&root).is_err());
    fx.agent.shutdown().await;
}

/// With grouping on, small files are reported as packages, never one by one, and "Pause all" and
/// "Cancel all" reach them.
#[tokio::test]
async fn waiting_small_files_are_reported_as_a_package_and_cancelled_with_the_rest() {
    let fx = fixture(fast(), true).await;
    fx.agent.set_bundle_limit(1 << 20);
    let drive = add(&fx.agent, "packages", "X:").await;
    fx.transport.close_gate("save_file_part");
    fx.transport.close_gate("send_document");
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/large.bin", &vec![1u8; (1 << 20) + 1]).await;
    for i in 0..3 {
        write_file(&volume, &format!("/small-{i}.txt"), b"tiny").await;
    }
    let progress = || async {
        let request = RequestBody::UploadProgress {
            drive: Some(drive.id.clone()),
        };
        match ok(&fx.agent, request).await {
            ResponseBody::UploadProgress { mut drives } => drives.remove(0),
            other => panic!("{other:?}"),
        }
    };

    let listed = progress().await;
    let names: Vec<_> = listed.files.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["large.bin"]);
    assert_eq!(listed.omitted.files, 3);
    let [pack] = &listed.packs[..] else {
        panic!("{:?}", listed.packs);
    };
    assert_eq!(
        (pack.number, pack.of, pack.files, pack.bytes),
        (1, 1, 3, 12)
    );

    let page = ok(
        &fx.agent,
        RequestBody::UploadPackFiles {
            drive: drive.id.clone(),
            pack: pack.pack,
            offset: 1,
        },
    )
    .await;
    let ResponseBody::UploadPackFiles { total, files, .. } = page else {
        panic!("{page:?}");
    };
    assert_eq!(total, 3);
    let names: Vec<_> = files.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["small-1.txt", "small-2.txt"]);

    let all = Some(drive.id.clone());
    ok(
        &fx.agent,
        RequestBody::PauseAllUploads { drive: all.clone() },
    )
    .await;
    assert_eq!(progress().await.packs[0].paused, 3);
    let resume = RequestBody::ResumeUploadPack {
        drive: drive.id.clone(),
        pack: pack.pack,
    };
    ok(&fx.agent, resume).await;
    assert_eq!(progress().await.packs[0].paused, 0);
    ok(&fx.agent, RequestBody::CancelAllUploads { drive: all }).await;
    let after = progress().await;
    assert!(
        after.packs.is_empty() && after.files.is_empty(),
        "{after:?}"
    );

    fx.transport.open_gate("save_file_part");
    fx.transport.open_gate("send_document");
    fx.agent.shutdown().await;
}

/// A mounted drive packs the small files that pile up while an upload is under way.
#[tokio::test]
async fn a_mounted_drive_uploads_waiting_small_files_together() {
    let fx = fixture(fast(), true).await;
    fx.agent.set_bundle_limit(1 << 20);
    let drive = add(&fx.agent, "small files", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    fx.transport.close_gate("send_document");

    write_file(&volume, "/first.txt", b"first").await;
    eventually("the first file to reach Telegram", || async {
        fx.transport.in_flight("send_document") >= 1
    })
    .await;
    for i in 0..40 {
        write_file(&volume, &format!("/small-{i}.txt"), b"tiny").await;
    }
    fx.transport.open_gate("send_document");
    settled(&fx.agent, &drive.id).await;

    let sends = fx.transport.calls("send_document");
    assert!(sends <= 4, "{sends} documents were sent for 41 small files");
    volume.clear_read_cache().unwrap();
    let h = volume.open_file("/small-39.txt").unwrap();
    assert_eq!(volume.read(h, 0, 4).await.unwrap(), b"tiny");
    volume.close(h).unwrap();
    fx.agent.shutdown().await;
}

/// Regression: a stop that timed out waiting for a background task has already told the drive's
/// tasks to end, so a Mount must not answer "mounted" for it: nothing would upload its files.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mount_is_refused_while_a_timed_out_stop_is_still_ending_the_tasks() {
    let mut t = short_stop();
    t.remote_check_every = Duration::from_millis(20);
    let fx = fixture(t, true).await;
    let d = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &d.id).await;
    fx.transport.close_gate("pinned_messages");
    // the remote check is now waiting for an answer that does not come
    tokio::time::sleep(Duration::from_millis(200)).await;
    let unmount = || RequestBody::Unmount {
        drive: d.id.clone(),
    };
    let stopped = fx.agent.handle(unmount()).await.unwrap_err();
    assert!(stopped.message.contains("in progress"), "{stopped:?}");

    let mounted = fx
        .agent
        .handle(RequestBody::Mount {
            drive: d.id.clone(),
        })
        .await;
    assert_eq!(
        mounted.map_err(|e| e.code).unwrap_err(),
        ErrorCode::Conflict
    );

    fx.transport.open_gate("pinned_messages");
    ok(&fx.agent, unmount()).await;
    mount(&fx.agent, &d.id).await;
    fx.agent.shutdown().await;
}

/// Two PCs on one channel: what either writes shows up on the other while both are mounted, and
/// neither one's catalog snapshot is taken for a conflict.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_synced_drive_shows_each_pc_what_the_other_writes() {
    async fn reads(volume: &Vol, path: &str) -> Option<Vec<u8>> {
        let h = volume.open_file(path).ok()?;
        let data = volume.read(h, 0, 100).await.ok();
        volume.close(h).unwrap();
        data
    }
    async fn sync_on(agent: &Ag, drive: &str) {
        ok(
            agent,
            RequestBody::SetDriveSync {
                drive: drive.into(),
                enabled: true,
            },
        )
        .await;
    }
    async fn snapshot(agent: &Ag, drive: &str) {
        let answer = ok(
            agent,
            RequestBody::SnapshotNow {
                drive: drive.into(),
            },
        )
        .await;
        assert!(matches!(answer, ResponseBody::Snapshot(_)), "{answer:?}");
    }

    let first = fixture(fast(), true).await;
    let original = add(&first.agent, "shared", "X:").await;
    mount(&first.agent, &original.id).await;
    sync_on(&first.agent, &original.id).await;
    let a = first.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&a, "/a.txt", b"from a").await;
    eventually("A to publish its file", || async {
        a.sync_pending().unwrap().is_empty() && a.stat("/a.txt").unwrap().version > 0
    })
    .await;
    snapshot(&first.agent, &original.id).await;
    let channel =
        telefs_agent::drive::load_drives(&first.paths.drives_file()).unwrap()[0].channel_id;

    let other_pc = tempfile::tempdir().unwrap();
    let paths = Paths::new(other_pc.path().join("agent"));
    let (second, mounter) = build(&paths, &first.transport, fast());
    second.start().await;
    let adopted = match ok(
        &second,
        RequestBody::AddDrive(AddDrive {
            name: "shared".into(),
            channel: Some(channel),
            options: opts("Y:"),
        }),
    )
    .await
    {
        ResponseBody::Drive(d) => d,
        other => panic!("{other:?}"),
    };
    mount(&second, &adopted.id).await;
    sync_on(&second, &adopted.id).await;
    let b = mounter.mounted.lock().unwrap()[0].1.clone();

    write_file(&b, "/b.txt", b"from b").await;
    eventually("B's file on A", || async {
        reads(&a, "/b.txt").await.as_deref() == Some(b"from b".as_slice())
    })
    .await;
    write_file(&a, "/later.txt", b"a again").await;
    eventually("A's new file on B", || async {
        reads(&b, "/later.txt").await.as_deref() == Some(b"a again".as_slice())
    })
    .await;

    // each published a snapshot the other did not: that is news, not a conflict
    snapshot(&second, &adopted.id).await;
    snapshot(&first.agent, &original.id).await;

    assert_eq!(a.list("/").unwrap().len(), 3);
    assert_eq!(b.list("/").unwrap().len(), 3);

    // the first PC waits for the second before deleting, until it is told not to
    let mut events = first.agent.subscribe();
    let status = next_sync(&mut events, |s| !s.devices.is_empty()).await;
    ok(
        &first.agent,
        RequestBody::ForgetSyncDevice {
            drive: original.id.clone(),
            device: status.devices[0].clone(),
        },
    )
    .await;
    second.shutdown().await;
    let mut events = first.agent.subscribe();
    next_sync(&mut events, |s| s.devices.is_empty()).await;
    first.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_sync_on_client_conflicts_with_a_sync_off_snapshot_publish() {
    let base = fixture(fast(), true).await;
    let original = add(&base.agent, "shared", "X:").await;
    mount(&base.agent, &original.id).await;
    let original_volume = base.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&original_volume, "/base.txt", b"common base").await;
    settled(&base.agent, &original.id).await;
    ok(
        &base.agent,
        RequestBody::SnapshotNow {
            drive: original.id.clone(),
        },
    )
    .await;
    let channel =
        telefs_agent::drive::load_drives(&base.paths.drives_file()).unwrap()[0].channel_id;

    let local = tempfile::tempdir().unwrap();
    let paths = Paths::new(local.path().join("agent"));
    let mut timings = fast();
    timings.remote_check_every = Duration::from_millis(20);
    let (synced, mounter) = build(&paths, &base.transport, timings);
    synced.start().await;
    let drive = match ok(
        &synced,
        RequestBody::AddDrive(AddDrive {
            name: "shared-sync-on".into(),
            channel: Some(channel),
            options: opts("Y:"),
        }),
    )
    .await
    {
        ResponseBody::Drive(drive) => drive,
        other => panic!("{other:?}"),
    };
    mount(&synced, &drive.id).await;
    ok(
        &synced,
        RequestBody::SetDriveSync {
            drive: drive.id.clone(),
            enabled: true,
        },
    )
    .await;
    let local_volume = mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&local_volume, "/local-edit.txt", b"local edit to preserve").await;
    settled(&synced, &drive.id).await;
    eventually("the local edit to enter the sync log", || async {
        local_volume.sync_pending().unwrap().is_empty() && local_volume.sync_position().unwrap() > 0
    })
    .await;

    // This mounted client has sync off, so its new catalog content never enters the sync log.
    write_file(&original_volume, "/remote-edit.txt", b"not in the sync log").await;
    settled(&base.agent, &original.id).await;
    ok(
        &base.agent,
        RequestBody::SnapshotNow {
            drive: original.id.clone(),
        },
    )
    .await;
    let storage = telefs_telegram::storage::TelegramStorage::new(
        base.transport.clone(),
        telefs_telegram::transport::ChannelRef {
            id: channel,
            access_hash: channel * 7,
        },
        telefs_telegram::storage::StorageConfig::default(),
        tokio_util::sync::CancellationToken::new(),
    );
    let remote = telefs_telegram::snapshot::SnapshotStore::new(storage, None);
    let remote_head = remote.latest().await.unwrap().unwrap().0;

    let result = synced
        .handle(RequestBody::SnapshotNow {
            drive: drive.id.clone(),
        })
        .await
        .unwrap_err();
    assert_eq!(result.code, ErrorCode::Conflict);
    assert_eq!(
        remote.latest().await.unwrap().unwrap().0,
        remote_head,
        "the sync-on client must not replace a head whose changes are absent from its log"
    );

    synced.shutdown().await;
    base.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_synced_drive_reports_where_it_stands() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let mut events = fx.agent.subscribe();
    ok(
        &fx.agent,
        RequestBody::SetDriveSync {
            drive: drive.id.clone(),
            enabled: true,
        },
    )
    .await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/a.txt", b"a").await;

    let told = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Ok(Event::Sync(status)) = events.recv().await
                && status.on
                && status.pending == 0
                && volume.stat("/a.txt").unwrap().version > 0
            {
                return status;
            }
        }
    })
    .await
    .expect("the drive says it is up to date");

    assert_eq!((told.drive, told.conflicts), (drive.id, 0));
    assert!(told.remote_check_succeeded);
    fx.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_remote_history_read_with_no_local_changes_is_not_confirmed_as_current() {
    let mut timings = fast();
    timings.tick = Duration::from_millis(500);
    let fx = fixture(timings, true).await;
    let drive = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let mut events = fx.agent.subscribe();
    ok(
        &fx.agent,
        RequestBody::SetDriveSync {
            drive: drive.id.clone(),
            enabled: true,
        },
    )
    .await;

    let current = next_sync(&mut events, |status| status.on && status.pending == 0).await;
    assert_eq!(
        current.pending, 0,
        "the local queue is empty before the failure"
    );

    fx.transport
        .fail_next("history_after", 3, TgError::Io("offline".into()));
    // The loop may have entered one read just before the failure was armed. Two events cover
    // that in-flight success and the first failed read without timing assumptions.
    let _ = next_sync(&mut events, |status| status.on && status.pending == 0).await;
    let failed = next_sync(&mut events, |status| status.on && status.pending == 0).await;

    assert_eq!(
        failed.pending, 0,
        "remote failure does not add local pending work"
    );
    assert_eq!(
        serde_json::to_value(&failed).unwrap()["remote_check_succeeded"],
        false
    );
    fx.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn slow_sync_history_does_not_block_upload_drain_or_part_collection() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "sync upload", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/file.txt", b"before sync").await;
    settled(&fx.agent, &drive.id).await;
    let deletes_before = fx.transport.calls("delete_messages");

    fx.transport.close_gate("history_after");
    ok(
        &fx.agent,
        RequestBody::SetDriveSync {
            drive: drive.id.clone(),
            enabled: true,
        },
    )
    .await;
    in_flight(&fx.transport, "history_after").await;

    overwrite(&volume, "/file.txt", b"after sync").await;
    settled(&fx.agent, &drive.id).await;
    assert_eq!(fx.transport.in_flight("history_after"), 1);
    assert_eq!(
        fx.transport.calls("delete_messages"),
        deletes_before,
        "remote parts were collected before the sync ACK",
    );

    fx.transport.open_gate("history_after");
    eventually(
        "obsolete remote parts to be collected after sync ACK",
        || async { fx.transport.calls("delete_messages") > deletes_before },
    )
    .await;
    fx.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn disabling_sync_while_a_history_read_is_running_does_not_publish_after_success() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "sync setting", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/pending.txt", b"pending sync record").await;
    volume.run_uploads(2).await.unwrap();
    assert!(!volume.sync_pending().unwrap().is_empty());
    let publishes_before = fx.transport.calls("send_document");

    let (reached, release) = fx.transport.pause_next_call("history_after");
    ok(
        &fx.agent,
        RequestBody::SetDriveSync {
            drive: drive.id.clone(),
            enabled: true,
        },
    )
    .await;
    reached.notified().await;

    let disabled = tokio::time::timeout(
        Duration::from_secs(1),
        ok(
            &fx.agent,
            RequestBody::SetDriveSync {
                drive: drive.id.clone(),
                enabled: false,
            },
        ),
    )
    .await;
    if disabled.is_err() {
        release.notify_one();
    }
    disabled.expect("turning sync off waited for the slow history read");

    let mut events = fx.agent.subscribe();
    release.notify_one();
    next_sync(&mut events, |status| !status.on).await;

    assert_eq!(
        fx.transport.calls("send_document"),
        publishes_before,
        "the in-flight pass must recheck sync before publishing"
    );
    assert!(!volume.sync_pending().unwrap().is_empty());
    fx.agent.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn disabling_sync_waits_for_an_in_flight_part_before_returning_success() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "sync send gate", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/pending.txt", b"pending sync record").await;
    volume.run_uploads(2).await.unwrap();
    assert!(!volume.sync_pending().unwrap().is_empty());

    let mut events = fx.agent.subscribe();
    let publishes_before = fx.transport.calls("send_document");
    let (reached, release) = fx.transport.pause_next_call("save_file_part");
    ok(
        &fx.agent,
        RequestBody::SetDriveSync {
            drive: drive.id.clone(),
            enabled: true,
        },
    )
    .await;
    reached.notified().await;

    let (started, started_rx) = tokio::sync::oneshot::channel();
    let agent = fx.agent.clone();
    let drive_id = drive.id.clone();
    let disable = tokio::spawn(async move {
        let _ = started.send(());
        ok(
            &agent,
            RequestBody::SetDriveSync {
                drive: drive_id,
                enabled: false,
            },
        )
        .await
    });
    started_rx.await.unwrap();
    let waited_for_part = !disable.is_finished();

    release.notify_one();
    disable.await.unwrap();
    next_sync(&mut events, |status| !status.on).await;

    assert!(
        waited_for_part,
        "sync-off success waits for the active part send"
    );
    assert_eq!(
        fx.transport.calls("send_document"),
        publishes_before,
        "no document publication starts after sync-off succeeds"
    );
    fx.agent.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn disabling_sync_and_unmounting_cancel_a_held_sync_send() {
    let fx = fixture(short_stop(), true).await;
    let drive = add(&fx.agent, "sync stop", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/pending.txt", b"pending sync record").await;
    volume.run_uploads(2).await.unwrap();
    assert!(!volume.sync_pending().unwrap().is_empty());

    let publishes_before = fx.transport.calls("send_document");
    let (reached, release) = fx.transport.pause_next_call("save_file_part");
    ok(
        &fx.agent,
        RequestBody::SetDriveSync {
            drive: drive.id.clone(),
            enabled: true,
        },
    )
    .await;
    reached.notified().await;

    let (disable_started, disable_started_rx) = tokio::sync::oneshot::channel();
    let disable_agent = fx.agent.clone();
    let disable_drive = drive.id.clone();
    let disabling = tokio::spawn(async move {
        let _ = disable_started.send(());
        disable_agent
            .handle(RequestBody::SetDriveSync {
                drive: disable_drive,
                enabled: false,
            })
            .await
    });
    disable_started_rx.await.unwrap();

    let (unmount_started, unmount_started_rx) = tokio::sync::oneshot::channel();
    let unmount_agent = fx.agent.clone();
    let unmount_drive = drive.id.clone();
    let unmounting = tokio::spawn(async move {
        let _ = unmount_started.send(());
        unmount_agent
            .handle(RequestBody::Unmount {
                drive: unmount_drive,
            })
            .await
    });
    unmount_started_rx.await.unwrap();

    let disabled = disabling.await.unwrap();
    release.notify_one();
    let unmounted = unmounting.await.unwrap();
    fx.agent.shutdown().await;

    assert!(
        disabled.is_ok(),
        "unmount must cancel the held sync send so disabling sync can finish: {disabled:?}"
    );
    assert!(
        unmounted.is_ok(),
        "unmount must finish within its stop budget: {unmounted:?}"
    );
    assert_eq!(
        fx.transport.calls("send_document"),
        publishes_before,
        "no sync document may start after sync-off succeeds"
    );
}

/// Regression: a pass that sync was turned off under is not a check of the other PCs, so it must
/// not be reported as one, also when sync is back on by the time it ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_sync_pass_interrupted_by_a_toggle_is_not_reported_as_a_check() {
    for back_on in [false, true] {
        let fx = fixture(fast(), true).await;
        let drive = add(&fx.agent, "v", "X:").await;
        mount(&fx.agent, &drive.id).await;
        let toggle = |enabled| RequestBody::SetDriveSync {
            drive: drive.id.clone(),
            enabled,
        };
        let (reached, release) = fx.transport.pause_next_call("history_after");
        ok(&fx.agent, toggle(true)).await;
        reached.notified().await;
        ok(&fx.agent, toggle(false)).await;
        if back_on {
            ok(&fx.agent, toggle(true)).await;
        }
        let mut events = fx.agent.subscribe();
        // the next pass is held too, so only the interrupted one can report in between
        let (next, release_next) = fx.transport.pause_next_call("history_after");
        release.notify_one();
        let reported: Vec<SyncStatus> = if back_on {
            next.notified().await;
            std::iter::from_fn(|| events.try_recv().ok())
                .filter_map(|event| match event {
                    Event::Sync(status) => Some(status),
                    _ => None,
                })
                .collect()
        } else {
            // other events may come first: the arm has to see what sync itself says
            vec![next_sync(&mut events, |_| true).await]
        };
        for status in reported {
            assert!(
                !status.remote_check_succeeded,
                "back_on={back_on}: {status:?}"
            );
        }
        release_next.notify_one();
        fx.agent.shutdown().await;
    }
}

async fn next_sync(
    events: &mut tokio::sync::broadcast::Receiver<Event>,
    wanted: impl Fn(&SyncStatus) -> bool,
) -> SyncStatus {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Ok(Event::Sync(status)) = events.recv().await
                && wanted(&status)
            {
                return status;
            }
        }
    })
    .await
    .expect("the drive reports the awaited sync state")
}

/// Regression: a refused unmount says to keep TeleFS open until the edits are uploaded, so they
/// must go on uploading without another unmount, also the files no uploader had started yet.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn edits_keep_uploading_after_a_refused_unmount() {
    // The drive's own uploader never wakes: the refusal comes from the stop's upload wait.
    refused_unmount_then_uploads(Duration::from_secs(3600), "only in memory").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn edits_keep_uploading_after_a_timed_out_unmount() {
    // The drive's own uploader is inside a held upload and cannot end within the budget.
    refused_unmount_then_uploads(fast().tick, "in progress").await;
}

async fn refused_unmount_then_uploads(tick: Duration, refusal: &str) {
    let fx = fixture_with_write_settings(
        Timings {
            tick,
            ..short_stop()
        },
        r#"{"write_mode":"save_ssd","write_buffer_mb":8}"#,
    )
    .await;
    let drive = add(&fx.agent, "Refused unmount", "X:").await;
    mount(&fx.agent, &drive.id).await;
    hold_uploads(&fx.transport);
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    for i in 0..40u8 {
        write_file(&volume, &format!("/{i}.bin"), &[i; 4096]).await;
    }
    // let an uploader that does wake reach the held call
    tokio::time::sleep(Duration::from_millis(200)).await;
    let refused = fx
        .agent
        .handle(RequestBody::Unmount {
            drive: drive.id.clone(),
        })
        .await
        .expect_err("the uploads are still held");
    assert!(refused.message.contains(refusal), "{refused:?}");

    release_uploads(&fx.transport);
    eventually("every edit to be uploaded", || async {
        volume.ram_only_uploads().unwrap().0 == 0
    })
    .await;
    ok(
        &fx.agent,
        RequestBody::Unmount {
            drive: drive.id.clone(),
        },
    )
    .await;
    fx.agent.shutdown().await;
}

/// Regression: a refused unmount has already ended the drive's sync task, so turning sync on then
/// was accepted and the card stayed on "checking" for good, with nothing syncing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sync_cannot_be_turned_on_while_a_refused_unmount_has_stopped_the_drive() {
    let fx = fixture(short_stop(), true).await;
    let drive = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let unmount = || RequestBody::Unmount {
        drive: drive.id.clone(),
    };
    let turn_on = || RequestBody::SetDriveSync {
        drive: drive.id.clone(),
        enabled: true,
    };
    fx.mounter
        .set_unmount_delay("X:", Duration::from_millis(1500));
    let refused = fx.agent.handle(unmount()).await.expect_err("still held");
    assert!(refused.message.contains("in progress"), "{refused:?}");

    let answer = fx.agent.handle(turn_on()).await;
    let refused = answer.expect_err("nothing is left to sync this drive");
    assert!(refused.message.contains("unmount again"), "{refused:?}");

    // once the unmount is through and the drive is back, sync turns on and reports
    fx.mounter.set_unmount_delay("X:", Duration::ZERO);
    eventually("the unmount to finish", || async {
        fx.agent.handle(unmount()).await.is_ok()
    })
    .await;
    mount(&fx.agent, &drive.id).await;
    let mut events = fx.agent.subscribe();
    ok(&fx.agent, turn_on()).await;
    let told = next_sync(&mut events, |status| status.on).await;
    assert!(told.remote_check_succeeded, "{told:?}");
    fx.agent.shutdown().await;
}

/// Regression: an unmount that was refused or did not finish has stopped the drive's background
/// work, but the drive was still reported as mounted and healthy.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_drive_left_partly_unmounted_says_so_until_the_unmount_is_through() {
    let fx = fixture(short_stop(), true).await;
    let drive = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let unmount = || RequestBody::Unmount {
        drive: drive.id.clone(),
    };
    assert!(!drive_info(&fx.agent).await.partly_unmounted);
    fx.mounter
        .set_unmount_delay("X:", Duration::from_millis(1500));
    let mut events = fx.agent.subscribe();
    fx.agent.handle(unmount()).await.expect_err("still held");

    let told = next_drive(&mut events).await;
    assert!(told.partly_unmounted, "{told:?}");
    assert_eq!(told.state, DriveState::Mounted, "the mount is still live");
    assert_eq!(told.mounted_at.as_deref(), Some("X:"));

    fx.mounter.set_unmount_delay("X:", Duration::ZERO);
    eventually("the unmount to finish", || async {
        fx.agent.handle(unmount()).await.is_ok()
    })
    .await;
    let done = drive_info(&fx.agent).await;
    assert!(!done.partly_unmounted, "{done:?}");
    assert_eq!(done.state, DriveState::Stopped);
    mount(&fx.agent, &drive.id).await;
    let back = drive_info(&fx.agent).await;
    assert!(!back.partly_unmounted, "{back:?}");
    assert_eq!(back.state, DriveState::Mounted);
    fx.agent.shutdown().await;
}

/// Regression: an unmount blocked after the drive letter is gone (edits only in memory) has
/// stopped the background work too, also when it is a sign-out that was refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unmount_blocked_late_leaves_the_drive_reported_as_partly_unmounted() {
    let fx = fixture_with_write_settings(
        Timings {
            tick: Duration::from_secs(3600),
            ..short_stop()
        },
        r#"{"write_mode":"save_ssd","write_buffer_mb":8}"#,
    )
    .await;
    let drive = add(&fx.agent, "Late block", "X:").await;
    mount(&fx.agent, &drive.id).await;
    hold_uploads(&fx.transport);
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/a.bin", &[7; 4096]).await;

    let mut events = fx.agent.subscribe();
    let refused = fx
        .agent
        .handle(RequestBody::AuthLogout)
        .await
        .expect_err("the uploads are still held");
    assert!(refused.message.contains("only in memory"), "{refused:?}");

    let told = next_drive(&mut events).await;
    assert!(told.partly_unmounted, "{told:?}");
    assert_eq!(told.state, DriveState::Error);
    assert_eq!(told.mounted_at, None);
    assert_eq!(told.last_error.as_deref(), Some(refused.message.as_str()));

    release_uploads(&fx.transport);
    eventually("the unmount to finish", || async {
        fx.agent
            .handle(RequestBody::Unmount {
                drive: drive.id.clone(),
            })
            .await
            .is_ok()
    })
    .await;
    assert!(!drive_info(&fx.agent).await.partly_unmounted);
    fx.agent.shutdown().await;
}

/// Regression: the drive kept saying its edits were not uploaded after the uploader left running by
/// a refused unmount had sent them all.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_partly_unmounted_drive_stops_saying_edits_are_waiting_once_they_are_uploaded() {
    let fx = fixture_with_write_settings(
        Timings {
            tick: Duration::from_secs(3600),
            ..short_stop()
        },
        r#"{"write_mode":"save_ssd","write_buffer_mb":8}"#,
    )
    .await;
    let drive = add(&fx.agent, "Late block", "X:").await;
    mount(&fx.agent, &drive.id).await;
    hold_uploads(&fx.transport);
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/a.bin", &[7; 4096]).await;
    let unmount = RequestBody::Unmount {
        drive: drive.id.clone(),
    };
    let refused = fx
        .agent
        .handle(unmount)
        .await
        .expect_err("uploads are held");
    let waiting = drive_info(&fx.agent).await;
    assert_eq!(waiting.last_error, Some(refused.message));

    release_uploads(&fx.transport);
    eventually("the drive to say the uploads are through", || async {
        drive_info(&fx.agent).await.last_error.as_deref()
            == Some("Everything is uploaded. Unmount this drive again to finish.")
    })
    .await;
    assert!(drive_info(&fx.agent).await.partly_unmounted);
    fx.agent.shutdown().await;
}

/// Regression: a shutdown that cannot go through sends the drive's state, not only a notice.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_shutdown_that_is_refused_sends_the_partly_unmounted_drive() {
    let fx = fixture_with_write_settings(
        Timings {
            tick: Duration::from_secs(3600),
            ..short_stop()
        },
        r#"{"write_mode":"save_ssd","write_buffer_mb":8}"#,
    )
    .await;
    let drive = add(&fx.agent, "Late block", "X:").await;
    mount(&fx.agent, &drive.id).await;
    hold_uploads(&fx.transport);
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/a.bin", &[7; 4096]).await;

    let mut events = fx.agent.subscribe();
    let agent = fx.agent.clone();
    let shutdown = tokio::spawn(async move { agent.shutdown().await });

    let told = next_drive(&mut events).await;
    assert!(told.partly_unmounted, "{told:?}");
    assert_eq!(told.mounted_at, None);

    release_uploads(&fx.transport);
    shutdown.await.unwrap();
}

async fn drive_info(agent: &Ag) -> DriveInfo {
    match ok(agent, RequestBody::ListDrives).await {
        ResponseBody::Drives { mut drives } => drives.remove(0),
        other => panic!("{other:?}"),
    }
}

async fn next_drive(events: &mut tokio::sync::broadcast::Receiver<Event>) -> DriveInfo {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Ok(Event::Drive(info)) = events.recv().await {
                return info;
            }
        }
    })
    .await
    .expect("the drive's state is sent")
}

/// The setting the window saves turns grouping on for drives mounted afterwards.
#[tokio::test]
async fn the_saved_setting_groups_small_files_from_the_next_mount() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "small files", "X:").await;
    // saved while the agent runs: the next mount reads it
    std::fs::create_dir_all(fx.paths.root()).unwrap();
    std::fs::write(fx.paths.root().join("group-small-files"), []).unwrap();
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    for i in 0..20 {
        write_file(
            &volume,
            &format!("/small-{i}.txt"),
            format!("file {i}").as_bytes(),
        )
        .await;
    }
    settled(&fx.agent, &drive.id).await;

    let sends = fx.transport.calls("send_document");
    assert!(sends <= 3, "{sends} documents were sent for 20 small files");
    fx.agent.shutdown().await;
}

/// A group still waiting for more files does not keep an unmount waiting with it.
#[tokio::test]
async fn an_unmount_does_not_wait_for_a_group_to_fill() {
    let fx = fixture_with_write_settings(
        short_stop(),
        r#"{"write_mode":"save_ssd","write_buffer_mb":8}"#,
    )
    .await;
    let drive = add(&fx.agent, "Grouped unmount", "X:").await;
    std::fs::write(fx.paths.root().join("group-small-files"), []).unwrap();
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let data = vec![0x58; 64 << 10];
    write_file(&volume, "/only.bin", &data).await;

    ok(
        &fx.agent,
        RequestBody::Unmount {
            drive: drive.id.clone(),
        },
    )
    .await;

    assert!(remote_contains(&fx, &data));
    fx.agent.shutdown().await;
}

/// Regression: an unmount refused because a snapshot was still being saved left the sync send gate
/// closed, so a drive that stayed mounted with sync on never sent another change.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_unmount_leaves_sync_sending() {
    let fx = fixture(short_stop(), true).await;
    let drive = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &drive.id).await;
    ok(
        &fx.agent,
        RequestBody::SetDriveSync {
            drive: drive.id.clone(),
            enabled: true,
        },
    )
    .await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/a.txt", b"before").await;
    settled(&fx.agent, &drive.id).await;
    eventually("the first change to be sent", || async {
        volume.sync_pending().unwrap().is_empty() && volume.stat("/a.txt").unwrap().version > 0
    })
    .await;

    fx.transport.close_gate("pin_message");
    let (agent, id) = (fx.agent.clone(), drive.id.clone());
    let snapshot =
        tokio::spawn(async move { agent.handle(RequestBody::SnapshotNow { drive: id }).await });
    in_flight(&fx.transport, "pin_message").await;
    let refused = fx
        .agent
        .handle(RequestBody::Unmount {
            drive: drive.id.clone(),
        })
        .await
        .unwrap_err();
    assert!(refused.message.contains("in progress"), "{refused:?}");
    fx.transport.open_gate("pin_message");
    snapshot.await.unwrap().unwrap();

    write_file(&volume, "/b.txt", b"after").await;
    eventually(
        "the change made after the refused unmount to be sent",
        || async {
            volume.sync_pending().unwrap().is_empty() && volume.stat("/b.txt").unwrap().version > 0
        },
    )
    .await;
    fx.agent.shutdown().await;
}

/// Regression: a PC joining the sync while a grouped send was in flight took the busy sync pass
/// for a conflict and saved a conflict copy.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_busy_sync_pass_is_not_a_conflict() {
    async fn sync_on(agent: &Ag, drive: &str) {
        ok(
            agent,
            RequestBody::SetDriveSync {
                drive: drive.into(),
                enabled: true,
            },
        )
        .await;
    }
    let first = fixture(fast(), true).await;
    let original = add(&first.agent, "shared", "X:").await;
    mount(&first.agent, &original.id).await;
    sync_on(&first.agent, &original.id).await;
    let a = first.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&a, "/a.txt", b"from a").await;
    eventually("A to publish its file", || async {
        a.sync_pending().unwrap().is_empty() && a.stat("/a.txt").unwrap().version > 0
    })
    .await;
    ok(
        &first.agent,
        RequestBody::SnapshotNow {
            drive: original.id.clone(),
        },
    )
    .await;
    let channel =
        telefs_agent::drive::load_drives(&first.paths.drives_file()).unwrap()[0].channel_id;

    let other_pc = tempfile::tempdir().unwrap();
    let paths = Paths::new(other_pc.path().join("agent"));
    let (second, mounter) = build(&paths, &first.transport, fast());
    second.start().await;
    second.set_bundle_limit(1 << 20);
    let adopted = match ok(
        &second,
        RequestBody::AddDrive(AddDrive {
            name: "shared".into(),
            channel: Some(channel),
            options: opts("Y:"),
        }),
    )
    .await
    {
        ResponseBody::Drive(d) => d,
        other => panic!("{other:?}"),
    };
    mount(&second, &adopted.id).await;
    let b = mounter.mounted.lock().unwrap()[0].1.clone();
    // a head newer than the one B started from
    write_file(&a, "/a2.txt", b"more from a").await;
    eventually("A to publish its second file", || async {
        a.sync_pending().unwrap().is_empty() && a.stat("/a2.txt").unwrap().version > 0
    })
    .await;
    ok(
        &first.agent,
        RequestBody::SnapshotNow {
            drive: original.id.clone(),
        },
    )
    .await;
    // The three must make one grouped send. The upload pass takes a small file as soon as it is
    // queued, even while another is on its way, so they are written with uploads paused and let
    // go together. The hold matches the bytes: the first PC sends in the background too, and
    // must not be the one held.
    b.pause_all_uploads().unwrap();
    for path in ["/b1.txt", "/b2.txt", "/b3.txt"] {
        write_file(&b, path, b"from b").await;
    }
    assert_eq!(b.stats().unwrap().queue.queued, 3);
    let (reached, release) = first.transport.hold_upload_of(b"from bfrom bfrom b");
    b.resume_all_uploads().unwrap();
    reached.notified().await;
    assert_eq!(b.stats().unwrap().queue.uploading, 3);
    sync_on(&second, &adopted.id).await;

    let busy = second
        .handle(RequestBody::SnapshotNow {
            drive: adopted.id.clone(),
        })
        .await;
    release.send_replace(true);
    let busy = busy.unwrap_err();
    assert_ne!(busy.code, ErrorCode::Conflict, "{busy:?}");
    // only a pass that found the bundle lock taken answers this
    assert!(busy.message.contains("busy sending files"), "{busy:?}");

    second.shutdown().await;
    first.agent.shutdown().await;
}

/// Two PCs sharing one drive, each with it mounted.
struct SharedDrive {
    first: Fx,
    second: Arc<Ag>,
    a: Vol,
    b: Vol,
    on_a: String,
    on_b: String,
    channel: i64,
    _other_pc: tempfile::TempDir,
}

async fn volume_file_bytes(volume: &Vol, path: &str) -> Option<Vec<u8>> {
    let handle = volume.open_file(path).ok()?;
    let result = match volume.fstat(handle) {
        Ok(stat) => volume.read(handle, 0, stat.size as usize).await.ok(),
        Err(_) => None,
    };
    let _ = volume.close(handle);
    result
}

impl SharedDrive {
    async fn new(check_a: Duration, check_b: Duration) -> Self {
        let mut timings = fast();
        timings.remote_check_every = check_a;
        let first = fixture(timings.clone(), true).await;
        let original = add(&first.agent, "shared", "X:").await;
        mount(&first.agent, &original.id).await;
        let a = first.mounter.mounted.lock().unwrap()[0].1.clone();
        ok(
            &first.agent,
            RequestBody::SnapshotNow {
                drive: original.id.clone(),
            },
        )
        .await;
        let channel =
            telefs_agent::drive::load_drives(&first.paths.drives_file()).unwrap()[0].channel_id;

        let other_pc = tempfile::tempdir().unwrap();
        let paths = Paths::new(other_pc.path().join("agent"));
        timings.remote_check_every = check_b;
        let (second, mounter) = build(&paths, &first.transport, timings);
        second.start().await;
        let adopted = match ok(
            &second,
            RequestBody::AddDrive(AddDrive {
                name: "shared".into(),
                channel: Some(channel),
                options: opts("Y:"),
            }),
        )
        .await
        {
            ResponseBody::Drive(d) => d,
            other => panic!("{other:?}"),
        };
        mount(&second, &adopted.id).await;
        let b = mounter.mounted.lock().unwrap()[0].1.clone();
        Self {
            first,
            second,
            a,
            b,
            on_a: original.id,
            on_b: adopted.id,
            channel,
            _other_pc: other_pc,
        }
    }

    async fn sync_on(&self, agent: &Ag, drive: &str) {
        let request = RequestBody::SetDriveSync {
            drive: drive.into(),
            enabled: true,
        };
        ok(agent, request).await;
    }

    async fn routes(agent: &Ag, drive: &str) -> Vec<(String, i64)> {
        let request = RequestBody::ListFolderChannels {
            drive: drive.into(),
        };
        match ok(agent, request).await {
            ResponseBody::FolderChannels { mappings, .. } => mappings
                .into_iter()
                .map(|mapping| (mapping.folder, mapping.channel_id))
                .collect(),
            other => panic!("{other:?}"),
        }
    }

    async fn shutdown(self) {
        self.second.shutdown().await;
        self.first.agent.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_channel_routes_file_changes_between_two_pcs() {
    let pcs = SharedDrive::new(Duration::from_millis(100), Duration::from_millis(100)).await;
    pcs.sync_on(&pcs.first.agent, &pcs.on_a).await;
    pcs.sync_on(&pcs.second, &pcs.on_b).await;
    pcs.a.mkdir("/Fotos12").unwrap();
    eventually("the folder on B", || async {
        pcs.b.stat("/Fotos12").is_ok()
    })
    .await;
    let channel = pcs.first.transport.seed_channel("Fotos12", "").channel.id;
    for (agent, drive) in [(&pcs.first.agent, &pcs.on_a), (&pcs.second, &pcs.on_b)] {
        let request = RequestBody::SetFolderChannel {
            drive: drive.clone(),
            folder: "/Fotos12".into(),
            chat_id: Some(channel),
        };
        ok(agent, request).await;
    }

    write_file(&pcs.a, "/Fotos12/from-a.txt", b"file from A").await;
    eventually("A's routed file to reach B", || async {
        volume_file_bytes(&pcs.b, "/Fotos12/from-a.txt")
            .await
            .as_deref()
            == Some(&b"file from A"[..])
    })
    .await;
    write_file(&pcs.b, "/Fotos12/from-b.txt", b"file from B").await;
    eventually("B's routed file to reach A", || async {
        volume_file_bytes(&pcs.a, "/Fotos12/from-b.txt")
            .await
            .as_deref()
            == Some(&b"file from B"[..])
    })
    .await;

    for volume in [&pcs.a, &pcs.b] {
        let mut names: Vec<_> = volume
            .list("/Fotos12")
            .unwrap()
            .into_iter()
            // the read-only "Telegram" view of the channel is not one of the files
            .filter(|node| !node.readonly)
            .map(|node| node.name)
            .collect();
        names.sort();
        assert_eq!(names, ["from-a.txt".to_owned(), "from-b.txt".to_owned()]);
    }
    assert!(!pcs.first.transport.message_ids(channel).is_empty());
    pcs.shutdown().await;
}

/// PC B syncs but never links the channel A chose for a folder.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_synced_pc_reads_a_file_stored_in_another_pcs_folder_channel() {
    let pcs = SharedDrive::new(Duration::from_millis(100), Duration::from_millis(100)).await;
    pcs.sync_on(&pcs.first.agent, &pcs.on_a).await;
    pcs.sync_on(&pcs.second, &pcs.on_b).await;
    pcs.a.mkdir("/Archive").unwrap();
    let chosen = pcs.first.transport.seed_channel("Chosen", "");
    let request = RequestBody::SetFolderChannel {
        drive: pcs.on_a.clone(),
        folder: "/Archive".into(),
        chat_id: Some(chosen.channel.id),
    };
    ok(&pcs.first.agent, request).await;

    write_file(&pcs.a, "/Archive/a.txt", b"routed bytes from A").await;
    eventually("the file's entry to reach B", || async {
        pcs.b
            .stat("/Archive/a.txt")
            .is_ok_and(|node| node.size == 19)
    })
    .await;
    assert!(
        !pcs.first
            .transport
            .message_ids(chosen.channel.id)
            .is_empty()
    );
    let handle = pcs.b.open_file("/Archive/a.txt").unwrap();
    assert_eq!(
        pcs.b.read(handle, 0, 19).await.unwrap(),
        b"routed bytes from A"
    );
    pcs.b.close(handle).unwrap();
    pcs.shutdown().await;
}

/// Another computer that adopts the drive in `channel`, restoring its latest backup.
async fn third_pc(
    transport: &Arc<FakeTransport>,
    channel: i64,
) -> (tempfile::TempDir, Arc<Ag>, Vol, String) {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("agent"));
    let (agent, mounter) = build(&paths, transport, fast());
    agent.start().await;
    let request = RequestBody::AddDrive(AddDrive {
        name: "shared".into(),
        channel: Some(channel),
        options: opts("Z:"),
    });
    let drive = match ok(&agent, request).await {
        ResponseBody::Drive(d) => d,
        other => panic!("{other:?}"),
    };
    mount(&agent, &drive.id).await;
    let volume = mounter.mounted.lock().unwrap()[0].1.clone();
    (dir, agent, volume, drive.id)
}

/// B's backup refers to a file in A's folder channel: a new PC restoring it must read that file.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_pc_reads_a_routed_file_from_another_synced_pcs_backup() {
    let pcs = SharedDrive::new(Duration::from_millis(100), Duration::from_millis(100)).await;
    pcs.sync_on(&pcs.first.agent, &pcs.on_a).await;
    pcs.sync_on(&pcs.second, &pcs.on_b).await;
    pcs.a.mkdir("/Archive").unwrap();
    let chosen = pcs.first.transport.seed_channel("Chosen", "");
    let request = RequestBody::SetFolderChannel {
        drive: pcs.on_a.clone(),
        folder: "/Archive".into(),
        chat_id: Some(chosen.channel.id),
    };
    ok(&pcs.first.agent, request).await;
    write_file(&pcs.a, "/Archive/a.txt", b"routed bytes from A").await;
    eventually("the file's entry to reach B", || async {
        pcs.b
            .stat("/Archive/a.txt")
            .is_ok_and(|node| node.size == 19)
    })
    .await;
    let request = RequestBody::SnapshotNow {
        drive: pcs.on_b.clone(),
    };
    ok(&pcs.second, request).await;

    let (_dir, third, volume, _) = third_pc(&pcs.first.transport, pcs.channel).await;
    let handle = volume.open_file("/Archive/a.txt").unwrap();
    assert_eq!(
        volume.read(handle, 0, 19).await.unwrap(),
        b"routed bytes from A"
    );
    volume.close(handle).unwrap();
    third.shutdown().await;
    pcs.shutdown().await;
}

#[tokio::test]
async fn a_restored_new_pc_keeps_sending_a_routed_folders_files_to_its_channel() {
    let owner = fixture(fast(), true).await;
    let drive = add(&owner.agent, "shared", "X:").await;
    mount(&owner.agent, &drive.id).await;
    let volume = owner.mounter.mounted.lock().unwrap()[0].1.clone();
    volume.mkdir("/Archive").unwrap();
    let chosen = owner.transport.seed_channel("Chosen", "");
    let request = RequestBody::SetFolderChannel {
        drive: drive.id.clone(),
        folder: "/Archive".into(),
        chat_id: Some(chosen.channel.id),
    };
    ok(&owner.agent, request).await;
    write_file(&volume, "/Archive/old.txt", b"routed before restore").await;
    settled(&owner.agent, &drive.id).await;
    let request = RequestBody::SnapshotNow {
        drive: drive.id.clone(),
    };
    ok(&owner.agent, request).await;
    let primary =
        telefs_agent::drive::load_drives(&owner.paths.drives_file()).unwrap()[0].channel_id;
    owner.agent.shutdown().await;

    let (_dir, agent, restored, id) = third_pc(&owner.transport, primary).await;
    assert_eq!(
        SharedDrive::routes(&agent, &id).await,
        [("/Archive".to_owned(), chosen.channel.id)]
    );
    let before = owner.transport.message_ids(chosen.channel.id).len();
    write_file(&restored, "/Archive/new.txt", b"routed after restore").await;
    settled(&agent, &id).await;
    assert_eq!(
        owner.transport.message_ids(chosen.channel.id).len(),
        before + 1
    );
    agent.shutdown().await;
}

/// PC A is closed with a file still uploading; after reopening it reaches the other PC.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_upload_cut_by_an_agent_restart_still_syncs_to_the_other_pc() {
    let pcs = SharedDrive::new(Duration::from_millis(100), Duration::from_millis(100)).await;
    let request = RequestBody::SetWriteMode {
        mode: WriteMode::SaferPowerLoss,
        buffer_limit_mb: 64,
        upload_part_size_mb: None,
    };
    ok(&pcs.first.agent, request).await;
    let request = RequestBody::Unmount {
        drive: pcs.on_a.clone(),
    };
    ok(&pcs.first.agent, request).await;
    mount(&pcs.first.agent, &pcs.on_a).await;
    let a = pcs
        .first
        .mounter
        .mounted
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .1
        .clone();
    pcs.sync_on(&pcs.first.agent, &pcs.on_a).await;
    pcs.sync_on(&pcs.second, &pcs.on_b).await;

    hold_uploads(&pcs.first.transport);
    let data = vec![0x42; 256 << 10];
    write_file(&a, "/cut.bin", &data).await;
    eventually("the upload to be in flight", || async {
        pcs.first.transport.calls("save_file_part") + pcs.first.transport.calls("send_document") > 1
    })
    .await;
    pcs.first.agent.shutdown().await;
    drop(a);
    assert!(pcs.b.stat("/cut.bin").is_err());
    release_uploads(&pcs.first.transport);

    let mut timings = fast();
    timings.remote_check_every = Duration::from_millis(100);
    let (restarted, _mounter) = build(&pcs.first.paths, &pcs.first.transport, timings);
    restarted.start().await;
    mount(&restarted, &pcs.on_a).await;
    eventually("the file to reach B after A restarted", || async {
        volume_file_bytes(&pcs.b, "/cut.bin").await.as_ref() == Some(&data)
    })
    .await;
    restarted.shutdown().await;
    pcs.second.shutdown().await;
}

/// A backs up while B is editing: a PC restored from that backup catches up with B's later edits.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_backup_taken_between_the_other_pcs_edits_catches_up_after_restore() {
    let pcs = SharedDrive::new(Duration::from_millis(100), Duration::from_millis(100)).await;
    pcs.sync_on(&pcs.first.agent, &pcs.on_a).await;
    pcs.sync_on(&pcs.second, &pcs.on_b).await;
    write_file(&pcs.b, "/kept.txt", b"first version").await;
    write_file(&pcs.b, "/removed.txt", b"short lived").await;
    eventually("B's files to reach A", || async {
        volume_file_bytes(&pcs.a, "/kept.txt").await.is_some()
            && volume_file_bytes(&pcs.a, "/removed.txt").await.is_some()
    })
    .await;
    let request = RequestBody::SnapshotNow {
        drive: pcs.on_a.clone(),
    };
    ok(&pcs.first.agent, request).await;

    overwrite(&pcs.b, "/kept.txt", b"second version, after the backup").await;
    pcs.b.delete("/removed.txt").unwrap();
    write_file(&pcs.b, "/later.txt", b"made after the backup").await;
    eventually("B's later edits to reach A", || async {
        volume_file_bytes(&pcs.a, "/later.txt").await.is_some()
            && pcs.a.stat("/removed.txt").is_err()
    })
    .await;

    let (_dir, third, volume, id) = third_pc(&pcs.first.transport, pcs.channel).await;
    pcs.sync_on(&third, &id).await;
    eventually("the restored PC to catch up with B", || async {
        volume_file_bytes(&volume, "/kept.txt").await.as_deref()
            == Some(&b"second version, after the backup"[..])
            && volume_file_bytes(&volume, "/later.txt").await.as_deref()
                == Some(&b"made after the backup"[..])
            && volume.stat("/removed.txt").is_err()
    })
    .await;
    third.shutdown().await;
    pcs.shutdown().await;
}

/// A test build with folder mirroring left `folder-mirroring.json` behind: the agent starts, the
/// route it made still takes that folder's files, and the file changes nothing.
#[tokio::test]
async fn a_leftover_folder_mirroring_file_is_ignored_and_routes_keep_working() {
    let mut timings = fast();
    timings.remote_check_every = Duration::from_millis(100);
    let fx = fixture(timings.clone(), true).await;
    let drive = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    volume.mkdir("/Phone").unwrap();
    let phone = fx.transport.seed_channel("Phone", "").channel.id;
    route_folder(&fx, &drive.id, "/Phone", Some(phone)).await;
    fx.agent.shutdown().await;
    drop(volume);

    let file = fx.paths.drive_dir(&drive.id).join("folder-mirroring.json");
    let leftover = br#"{"folders":[],"channels":[],"titles":{},"adopting":{}}"#;
    std::fs::write(&file, leftover).unwrap();
    let channels = fx.transport.calls("create_channel");

    let (agent, mounter) = build(&fx.paths, &fx.transport, timings);
    agent.start().await;
    mount(&agent, &drive.id).await;
    let volume = mounter.mounted.lock().unwrap()[0].1.clone();
    let sent = fx.transport.message_ids(phone).len();
    write_file(&volume, "/Phone/after.txt", b"still routed").await;
    settled(&agent, &drive.id).await;
    volume.mkdir("/New").unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;

    assert_eq!(fx.transport.message_ids(phone).len(), sent + 1);
    assert_eq!(fx.transport.calls("create_channel"), channels);
    assert_eq!(
        SharedDrive::routes(&agent, &drive.id).await,
        [("/Phone".to_owned(), phone)]
    );
    assert_eq!(std::fs::read(&file).unwrap(), leftover);
    agent.shutdown().await;
}

async fn route_folder(fx: &Fx, drive: &str, folder: &str, chat_id: Option<i64>) {
    let request = RequestBody::SetFolderChannel {
        drive: drive.into(),
        folder: folder.into(),
        chat_id,
    };
    ok(&fx.agent, request).await;
}

async fn remote_head(transport: &Arc<FakeTransport>, channel: i64) -> Option<i32> {
    let storage = telefs_telegram::storage::TelegramStorage::new(
        transport.clone(),
        telefs_telegram::transport::ChannelRef {
            id: channel,
            access_hash: channel * 7,
        },
        telefs_telegram::storage::StorageConfig::default(),
        tokio_util::sync::CancellationToken::new(),
    );
    let remote = telefs_telegram::snapshot::SnapshotStore::new(storage, None);
    remote.latest().await.unwrap().map(|(id, _)| id)
}

/// Write `path` and leave it waiting: it is paused before a byte of it can leave.
async fn write_paused(agent: &Ag, transport: &FakeTransport, drive: &str, vol: &Vol, path: &str) {
    transport.close_gate("save_file_part");
    write_file(vol, path, b"not uploaded yet").await;
    set_pause(agent, drive, vol, path, true).await;
    transport.open_gate("save_file_part");
}

/// Regression: a backup made with sync on while an upload was pending published a head without a
/// sync position, which the other PC could only take for a conflict.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_backup_of_a_synced_drive_waits_for_pending_uploads() {
    let first = fixture(fast(), true).await;
    let original = add(&first.agent, "shared", "X:").await;
    mount(&first.agent, &original.id).await;
    let turn_on = |drive: &str| RequestBody::SetDriveSync {
        drive: drive.into(),
        enabled: true,
    };
    let backup = |drive: &str| RequestBody::SnapshotNow {
        drive: drive.into(),
    };
    ok(&first.agent, turn_on(&original.id)).await;
    let a = first.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&a, "/a.txt", b"from a").await;
    eventually("A to publish its file", || async {
        a.sync_pending().unwrap().is_empty() && a.stat("/a.txt").unwrap().version > 0
    })
    .await;
    ok(&first.agent, backup(&original.id)).await;
    let channel =
        telefs_agent::drive::load_drives(&first.paths.drives_file()).unwrap()[0].channel_id;

    let other_pc = tempfile::tempdir().unwrap();
    let paths = Paths::new(other_pc.path().join("agent"));
    let (second, mounter) = build(&paths, &first.transport, fast());
    second.start().await;
    let adopted = match ok(
        &second,
        RequestBody::AddDrive(AddDrive {
            name: "shared".into(),
            channel: Some(channel),
            options: opts("Y:"),
        }),
    )
    .await
    {
        ResponseBody::Drive(d) => d,
        other => panic!("{other:?}"),
    };
    mount(&second, &adopted.id).await;
    ok(&second, turn_on(&adopted.id)).await;
    let b = mounter.mounted.lock().unwrap()[0].1.clone();

    write_paused(&second, &first.transport, &adopted.id, &b, "/held.txt").await;
    let head = remote_head(&first.transport, channel).await;
    let refused = second
        .handle(backup(&adopted.id))
        .await
        .expect_err("the backup is postponed");
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert!(
        refused.message.starts_with("backup postponed"),
        "{refused:?}"
    );
    assert_eq!(remote_head(&first.transport, channel).await, head);
    ok(&first.agent, backup(&original.id)).await;

    set_pause(&second, &adopted.id, &b, "/held.txt", false).await;
    eventually("B's file to be told to A", || async {
        b.sync_pending().unwrap().is_empty() && a.stat("/held.txt").is_ok()
    })
    .await;
    ok(&second, backup(&adopted.id)).await;
    ok(&first.agent, backup(&original.id)).await;

    second.shutdown().await;
    first.agent.shutdown().await;
}

/// The same wait for the scheduled backup: the day is not served until it can be made.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_daily_backup_of_a_synced_drive_is_made_after_pending_uploads() {
    const DAY: i64 = 24 * 3600;
    let now = Arc::new(std::sync::atomic::AtomicI64::new(100 * DAY + 2 * 3600));
    let clock = now.clone();
    let mut t = fast();
    t.clock = telefs_agent::schedule::Clock::new(move || (clock.load(Ordering::SeqCst), 0));
    t.schedule_poll = Duration::from_millis(20);
    let fx = fixture(t, true).await;
    let d = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &d.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    ok(
        &fx.agent,
        RequestBody::SetDriveSync {
            drive: d.id.clone(),
            enabled: true,
        },
    )
    .await;
    ok(
        &fx.agent,
        RequestBody::SetSnapshotInterval {
            drive: d.id.clone(),
            interval_secs: 3_600,
            daily_at: Some(3 * 60),
        },
    )
    .await;
    write_paused(&fx.agent, &fx.transport, &d.id, &volume, "/held.txt").await;
    let channel = telefs_agent::drive::load_drives(&fx.paths.drives_file()).unwrap()[0].channel_id;
    let mut events = fx.agent.subscribe();

    now.store(100 * DAY + 3 * 3600 + 1, Ordering::SeqCst);
    let said = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Ok(Event::Notice { message, .. }) = events.recv().await
                && message.starts_with("backup postponed")
            {
                return;
            }
        }
    })
    .await;
    said.expect("the window is told why there is no backup");
    assert_eq!(remote_head(&fx.transport, channel).await, None);
    // a postponed backup must not go on holding back the deletion of replaced parts
    let ledger = std::fs::read(fx.paths.drive_dir(&d.id).join(BACKUP_LEDGER)).unwrap();
    let ledger: serde_json::Value = serde_json::from_slice(&ledger).unwrap();
    assert!(
        ledger["pending"].is_null(),
        "nothing was exported: {ledger}"
    );

    set_pause(&fx.agent, &d.id, &volume, "/held.txt", false).await;
    eventually("the upload to be told", || async {
        volume.stat("/held.txt").unwrap().version > 0 && volume.sync_pending().unwrap().is_empty()
    })
    .await;
    let mut events = fx.agent.subscribe();
    now.store(100 * DAY + 4 * 3600, Ordering::SeqCst);
    let published = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Ok(Event::BackupPublished { drive }) = events.recv().await
                && drive == d.id
            {
                return;
            }
        }
    })
    .await;
    published.expect("the window is told the postponed backup was made");
    assert!(remote_head(&fx.transport, channel).await.is_some());
    fx.agent.shutdown().await;
}

/// Regression: the drive was reported up to date while a file still waited for its upload.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_synced_drive_says_a_file_waits_for_its_upload() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let mut events = fx.agent.subscribe();
    ok(
        &fx.agent,
        RequestBody::SetDriveSync {
            drive: drive.id.clone(),
            enabled: true,
        },
    )
    .await;
    write_paused(&fx.agent, &fx.transport, &drive.id, &volume, "/held.txt").await;

    let told = next_sync(&mut events, |status| status.waiting == 1).await;
    assert_eq!(told.pending, 0);
    set_pause(&fx.agent, &drive.id, &volume, "/held.txt", false).await;
    next_sync(&mut events, |status| {
        status.waiting == 0 && status.pending == 0
    })
    .await;
    fx.agent.shutdown().await;
}

/// Regression: a setting that could not be read was taken for sync off: the mount closed the send
/// gate and every publication failed until sync was switched again. A folder in the file's place
/// stands for a file another program holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unreadable_sync_setting_refuses_the_mount() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "v", "X:").await;
    let file = fx.paths.drive_dir(&drive.id).join("sync");
    std::fs::create_dir_all(&file).unwrap();

    let answer = fx
        .agent
        .handle(RequestBody::Mount {
            drive: drive.id.clone(),
        })
        .await;
    assert!(answer.is_err(), "{answer:?}");

    std::fs::remove_dir(&file).unwrap();
    mount(&fx.agent, &drive.id).await;
    fx.agent.shutdown().await;
}

/// Regression: a key file that could not be read was taken for none, and backups then left without
/// the key another PC needs to open them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unreadable_key_file_refuses_the_mount_and_the_backup() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "v", "X:").await;
    let file = fx.paths.drive_dir(&drive.id).join("key.bin");
    std::fs::create_dir_all(&file).unwrap();
    let request = RequestBody::Mount {
        drive: drive.id.clone(),
    };
    let answer = fx.agent.handle(request).await;
    assert!(answer.is_err(), "{answer:?}");

    std::fs::remove_dir(&file).unwrap();
    mount(&fx.agent, &drive.id).await;
    std::fs::create_dir(&file).unwrap();
    let request = RequestBody::SnapshotNow {
        drive: drive.id.clone(),
    };
    let answer = fx.agent.handle(request).await;
    assert!(answer.is_err(), "{answer:?}");
    fx.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_damaged_channel_list_refuses_the_mount_and_is_kept() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "v", "X:").await;
    let dir = fx.paths.drive_dir(&drive.id);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("synced-channels.json");
    std::fs::write(&file, b"[{").unwrap();

    let answer = fx
        .agent
        .handle(RequestBody::Mount {
            drive: drive.id.clone(),
        })
        .await;
    assert!(answer.is_err(), "{answer:?}");
    assert_eq!(std::fs::read(&file).unwrap(), b"[{");

    std::fs::write(&file, b"[]").unwrap();
    mount(&fx.agent, &drive.id).await;
    fx.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_damaged_sync_setting_is_not_replaced_by_a_new_pc_name() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "v", "X:").await;
    let dir = fx.paths.drive_dir(&drive.id);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("sync");
    std::fs::write(&file, b"on").unwrap();

    let answer = fx
        .agent
        .handle(RequestBody::SetDriveSync {
            drive: drive.id.clone(),
            enabled: true,
        })
        .await;
    assert!(answer.is_err(), "{answer:?}");
    assert_eq!(std::fs::read(&file).unwrap(), b"on");
    fx.agent.shutdown().await;
}

/// Regression: a damaged sync setting refused the mount and also refused to be turned off, so
/// nothing in the window could repair the drive.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn turning_sync_off_removes_a_damaged_setting() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "v", "X:").await;
    let dir = fx.paths.drive_dir(&drive.id);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("sync");
    std::fs::write(&file, b"on").unwrap();

    let request = RequestBody::Mount {
        drive: drive.id.clone(),
    };
    let answer = fx.agent.handle(request).await;
    assert!(answer.is_err(), "{answer:?}");
    let listed = fx.agent.handle(RequestBody::ListDrives).await.unwrap();
    let ResponseBody::Drives { drives } = listed else {
        panic!("{listed:?}");
    };
    assert!(drives[0].sync_setting_damaged);

    let request = RequestBody::SetDriveSync {
        drive: drive.id.clone(),
        enabled: false,
    };
    let answer = fx.agent.handle(request).await.unwrap();
    let ResponseBody::Drive(info) = answer else {
        panic!("{answer:?}");
    };
    assert!(!info.sync_setting_damaged);
    assert!(!file.exists());
    mount(&fx.agent, &drive.id).await;
    fx.agent.shutdown().await;
}

/// Regression: repairing a damaged sync setting removed this PC's name with it. Turning sync on
/// again made a new one, so the PC's own catalog was joined like another PC's: what was not yet
/// published was dropped, and its deletions were never sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn turning_sync_on_after_the_repair_keeps_this_pcs_own_changes() {
    async fn set(agent: &Ag, drive: &str, enabled: bool) {
        ok(
            agent,
            RequestBody::SetDriveSync {
                drive: drive.into(),
                enabled,
            },
        )
        .await;
    }

    let first = fixture(fast(), true).await;
    let original = add(&first.agent, "shared", "X:").await;
    mount(&first.agent, &original.id).await;
    set(&first.agent, &original.id, true).await;
    let a = first.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&a, "/published.txt", b"from a").await;
    eventually("A to publish its file", || async {
        a.sync_pending().unwrap().is_empty() && a.stat("/published.txt").unwrap().version > 0
    })
    .await;
    let answer = ok(
        &first.agent,
        RequestBody::SnapshotNow {
            drive: original.id.clone(),
        },
    )
    .await;
    assert!(matches!(answer, ResponseBody::Snapshot(_)), "{answer:?}");
    let channel =
        telefs_agent::drive::load_drives(&first.paths.drives_file()).unwrap()[0].channel_id;

    let other_pc = tempfile::tempdir().unwrap();
    let paths = Paths::new(other_pc.path().join("agent"));
    let (second, mounter) = build(&paths, &first.transport, fast());
    second.start().await;
    let adopted = match ok(
        &second,
        RequestBody::AddDrive(AddDrive {
            name: "shared".into(),
            channel: Some(channel),
            options: opts("Y:"),
        }),
    )
    .await
    {
        ResponseBody::Drive(d) => d,
        other => panic!("{other:?}"),
    };
    mount(&second, &adopted.id).await;
    set(&second, &adopted.id, true).await;
    let b = mounter.mounted.lock().unwrap()[0].1.clone();
    assert!(b.stat("/published.txt").is_ok());

    std::fs::write(first.paths.drive_dir(&original.id).join("sync"), b"on").unwrap();
    set(&first.agent, &original.id, false).await;
    let source = other_pc.path().join("imported.bin");
    std::fs::write(&source, b"imported").unwrap();
    a.import_file(&source, "/imported.bin", &ImportOptions::default())
        .await
        .unwrap();
    a.delete("/published.txt").unwrap();

    let mut events = first.agent.subscribe();
    set(&first.agent, &original.id, true).await;
    next_sync(&mut events, |s| s.on && s.remote_check_succeeded).await;
    assert!(a.stat("/imported.bin").is_ok(), "the import was dropped");
    eventually("the deletion on the other PC", || async {
        b.stat("/published.txt").is_err()
    })
    .await;
    second.shutdown().await;
    first.agent.shutdown().await;
}

/// The folder of imported chats is named in the app's language when a drive first gets it, and
/// keeps that name: another language neither moves it nor makes a second one. A drive that
/// already has a folder of either name, from before or from another PC, keeps using it.
#[tokio::test]
async fn the_imported_chats_folder_follows_the_language_it_was_created_in() {
    for (language, other, folder, unused) in [
        ("en-US", "pt-BR", "Channels", "Canais"),
        ("pt-BR", "en-US", "Canais", "Channels"),
        // the folder is already there: the language does not matter
        ("en-US", "en-US", "Canais", "Channels"),
        ("pt-BR", "pt-BR", "Channels", "Canais"),
    ] {
        let settings = |lang: &str| format!(r#"{{"language":"{lang}"}}"#);
        let fx = fixture_with_write_settings(fast(), &settings(language)).await;
        let drive = add(&fx.agent, "imports", "X:").await;
        mount(&fx.agent, &drive.id).await;
        let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
        if language == other {
            volume.mkdir(&format!("/{folder}")).unwrap();
        }
        let first = fx.transport.seed_group("Reference group");
        ok(
            &fx.agent,
            RequestBody::ImportChat {
                chat_id: first.id,
                options: Default::default(),
            },
        )
        .await;
        let root = format!("/{folder}/Reference group ({})", first.id);
        eventually("the imported folder", || async {
            volume.stat(&root).is_ok()
        })
        .await;

        std::fs::write(fx.paths.ui_settings_file(), settings(other)).unwrap();
        let second = fx.transport.seed_group("Second group");
        ok(
            &fx.agent,
            RequestBody::ImportChat {
                chat_id: second.id,
                options: Default::default(),
            },
        )
        .await;
        let next = format!("/{folder}/Second group ({})", second.id);
        eventually("the second imported folder", || async {
            volume.stat(&next).is_ok()
        })
        .await;
        assert!(volume.stat(&root).is_ok(), "{language}: the folder moved");
        assert!(
            volume.stat(&format!("/{unused}")).is_err(),
            "{language}: a second folder for imported chats"
        );
        ok(
            &fx.agent,
            RequestBody::RemoveImportedChat { chat_id: first.id },
        )
        .await;
        assert!(volume.stat(&root).is_err(), "{language}: not removed");
        fx.agent.shutdown().await;
    }
}

/// An encrypted drive can keep its password in this PC's secret store (off by default): it then
/// opens after a restart without asking. Turning that off, removing the drive or signing out
/// deletes the saved password, and a saved value that does not open the drive asks again.
#[tokio::test]
async fn a_remembered_drive_password_opens_the_drive_after_a_restart_until_forgotten() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("agent"));
    let transport = Arc::new(FakeTransport::new());
    transport.set_authorized(true);
    let secrets = Arc::new(MemorySecretStore::new());
    let start = || async {
        let mounter = FakeMounter::default();
        let agent = Agent::new(AgentDeps {
            transport: transport.clone(),
            creds: ApiCreds {
                api_id: 12345,
                api_hash: "0123456789abcdef0123456789abcdef".into(),
            },
            secrets: secrets.clone(),
            mounter,
            paths: paths.clone(),
            timings: fast(),
        })
        .unwrap();
        agent.start().await;
        agent
    };
    let remember = |drive: &str, on: bool| -> RequestBody {
        serde_json::from_value(serde_json::json!({
            "type": "set_remember_password", "drive": drive, "remember": on,
        }))
        .expect("the agent can be told to remember a drive's password")
    };
    let mount_of = |drive: &str| RequestBody::Mount {
        drive: drive.to_owned(),
    };

    let agent = start().await;
    let drive = add(&agent, "secret", "X:").await;
    let id = drive.id.as_str();
    let saved = || secrets.get(&format!("drive-password-{id}")).unwrap();
    ok(
        &agent,
        RequestBody::SetEncryption {
            drive: id.into(),
            enabled: true,
            password: Secret::new("password1"),
            hint: None,
        },
    )
    .await;
    assert_eq!(saved(), None, "off by default");
    agent.shutdown().await;

    let agent = start().await;
    assert_eq!(
        agent.handle(mount_of(id)).await.unwrap_err().code,
        ErrorCode::Locked
    );
    ok(&agent, remember(id, true)).await;
    ok(
        &agent,
        RequestBody::UnlockDrive {
            drive: id.into(),
            password: Secret::new("password1"),
        },
    )
    .await;
    assert_eq!(saved(), Some(b"password1".to_vec()));
    agent.shutdown().await;

    let agent = start().await;
    ok(&agent, mount_of(id)).await;
    ok(&agent, remember(id, false)).await;
    assert_eq!(saved(), None, "turning it off deletes it");
    agent.shutdown().await;

    let agent = start().await;
    ok(&agent, remember(id, true)).await;
    agent.shutdown().await;
    secrets
        .put(&format!("drive-password-{id}"), b"not the password")
        .unwrap();
    let agent = start().await;
    assert_eq!(
        agent.handle(mount_of(id)).await.unwrap_err().code,
        ErrorCode::Locked,
        "a wrong saved password asks again"
    );
    ok(
        &agent,
        RequestBody::UnlockDrive {
            drive: id.into(),
            password: Secret::new("password1"),
        },
    )
    .await;
    ok(&agent, RequestBody::AuthLogout).await;
    assert_eq!(saved(), None, "signing out deletes it");
    secrets
        .put(&format!("drive-password-{id}"), b"password1")
        .unwrap();
    ok(&agent, RequestBody::RemoveDrive { drive: id.into() }).await;
    assert_eq!(saved(), None, "removing the drive deletes it");
    agent.shutdown().await;
}

/// A secret store whose removals can be made to fail.
#[derive(Default)]
struct UnremovableSecrets {
    kept: MemorySecretStore,
    failing: std::sync::atomic::AtomicBool,
}

impl SecretStore for UnremovableSecrets {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, telefs_telegram::secrets::SecretError> {
        self.kept.get(key)
    }

    fn put(&self, key: &str, value: &[u8]) -> Result<(), telefs_telegram::secrets::SecretError> {
        self.kept.put(key, value)
    }

    fn remove(&self, key: &str) -> Result<(), telefs_telegram::secrets::SecretError> {
        if self.failing.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(telefs_telegram::secrets::SecretError::Io("injected".into()));
        }
        self.kept.remove(key)
    }
}

/// A saved password that could not be deleted leaves the preference on, so that turning it off
/// can be tried again: the window only asks when the value changes.
#[tokio::test]
async fn a_password_that_cannot_be_deleted_keeps_being_remembered() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("agent"));
    let transport = Arc::new(FakeTransport::new());
    transport.set_authorized(true);
    let secrets = Arc::new(UnremovableSecrets::default());
    let agent = Agent::new(AgentDeps {
        transport: transport.clone(),
        creds: ApiCreds {
            api_id: 12345,
            api_hash: "0123456789abcdef0123456789abcdef".into(),
        },
        secrets: secrets.clone(),
        mounter: FakeMounter::default(),
        paths: paths.clone(),
        timings: fast(),
    })
    .unwrap();
    agent.start().await;
    let drive = add(&agent, "secret", "X:").await;
    let id = drive.id.as_str();
    let remember = |on: bool| -> RequestBody {
        serde_json::from_value(serde_json::json!({
            "type": "set_remember_password", "drive": id, "remember": on,
        }))
        .unwrap()
    };
    let remembered = || {
        telefs_agent::drive::load_drives(&paths.drives_file()).unwrap()[0]
            .options
            .remember_password
    };
    ok(&agent, remember(true)).await;
    ok(
        &agent,
        RequestBody::SetEncryption {
            drive: id.into(),
            enabled: true,
            password: Secret::new("password1"),
            hint: None,
        },
    )
    .await;

    secrets
        .failing
        .store(true, std::sync::atomic::Ordering::SeqCst);
    agent.handle(remember(false)).await.unwrap_err();
    assert!(remembered(), "the removal could not be asked for again");

    secrets
        .failing
        .store(false, std::sync::atomic::Ordering::SeqCst);
    ok(&agent, remember(false)).await;
    assert!(!remembered());
    assert_eq!(secrets.get(&format!("drive-password-{id}")).unwrap(), None);
    agent.shutdown().await;
}

/// Regression: an ordinary folder of the other language's name, made after the chats were
/// imported, took their refreshes away from the folder that holds them.
#[tokio::test]
async fn a_folder_of_the_other_name_does_not_take_over_the_imported_chats() {
    for (language, folder, other) in [
        ("en-US", "Channels", "Canais"),
        ("pt-BR", "Canais", "Channels"),
    ] {
        // the folder is the drive's own, or one the user had made before the first import
        for made_before in [false, true] {
            let settings = format!(r#"{{"language":"{language}"}}"#);
            let fx = fixture_with_write_settings(fast(), &settings).await;
            let drive = add(&fx.agent, "imports", "X:").await;
            mount(&fx.agent, &drive.id).await;
            let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
            if made_before {
                volume.mkdir(&format!("/{folder}")).unwrap();
            }
            let first = fx.transport.seed_group("Reference group");
            ok(
                &fx.agent,
                RequestBody::ImportChat {
                    chat_id: first.id,
                    options: Default::default(),
                },
            )
            .await;
            let root = format!("/{folder}/Reference group ({})", first.id);
            eventually("the imported folder", || async {
                volume.stat(&root).is_ok()
            })
            .await;

            volume.mkdir(&format!("/{other}")).unwrap();
            let second = fx.transport.seed_group("Second group");
            ok(
                &fx.agent,
                RequestBody::ImportChat {
                    chat_id: second.id,
                    options: Default::default(),
                },
            )
            .await;
            let name = format!("Second group ({})", second.id);
            eventually("the second imported folder", || async {
                volume.stat(&format!("/{folder}/{name}")).is_ok()
                    || volume.stat(&format!("/{other}/{name}")).is_ok()
            })
            .await;
            assert!(
                volume.stat(&format!("/{folder}/{name}")).is_ok(),
                "{language}, {made_before}: the other folder took over"
            );
            fx.agent.shutdown().await;
        }
    }
}

#[tokio::test]
async fn files_past_the_trash_retention_are_purged_while_the_drive_is_mounted() {
    let timings = Timings {
        purge_every: Duration::from_millis(50),
        // the trash keeps files for 30 days: this PC's clock is 31 days ahead
        clock: telefs_agent::schedule::Clock::new(|| {
            let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs() as i64;
            (now + 31 * 86_400, 0)
        }),
        ..fast()
    };
    let fx = fixture(timings, true).await;
    let id = add(&fx.agent, "d", "T:").await.id;
    mount(&fx.agent, &id).await;
    let vol = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&vol, "/old.txt", b"deleted long ago").await;
    settled(&fx.agent, &id).await;
    vol.delete("/old.txt").unwrap();
    eventually("the expired file to leave the trash", || async {
        vol.trash().unwrap().is_empty()
    })
    .await;
}

#[tokio::test]
async fn the_trash_is_listed_restored_and_emptied_on_request() {
    let fx = fixture(fast(), true).await;
    let id = add(&fx.agent, "d", "T:").await.id;
    mount(&fx.agent, &id).await;
    let vol = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&vol, "/a.txt", b"kept in the trash").await;
    settled(&fx.agent, &id).await;
    let list = || async {
        match ok(&fx.agent, RequestBody::ListTrash { drive: id.clone() }).await {
            ResponseBody::Trash { entries } => entries,
            other => panic!("{other:?}"),
        }
    };

    vol.delete("/a.txt").unwrap();
    let entries = list().await;
    assert_eq!(entries.len(), 1);
    assert_eq!((entries[0].path.as_str(), entries[0].size), ("/a.txt", 17));
    let restore = RequestBody::RestoreTrash {
        drive: id.clone(),
        id: entries[0].id,
    };
    assert!(matches!(ok(&fx.agent, restore).await, ResponseBody::Ack));
    assert_eq!(vol.stat("/a.txt").unwrap().size, 17);

    vol.delete("/a.txt").unwrap();
    let empty = RequestBody::EmptyTrash { drive: id.clone() };
    assert!(matches!(ok(&fx.agent, empty).await, ResponseBody::Ack));
    assert!(list().await.is_empty());
}

#[tokio::test]
async fn earlier_versions_are_set_listed_restored_and_deleted_on_request() {
    let fx = fixture(fast(), true).await;
    let id = add(&fx.agent, "d", "T:").await.id;
    mount(&fx.agent, &id).await;
    let vol = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let settings = || async {
        let get = RequestBody::GetVersionSettings { drive: id.clone() };
        match ok(&fx.agent, get).await {
            ResponseBody::VersionSettings(settings) => settings,
            other => panic!("{other:?}"),
        }
    };
    let list = |offset: u64| {
        let (agent, drive) = (&fx.agent, id.clone());
        async move {
            match ok(agent, RequestBody::ListVersions { drive, offset }).await {
                ResponseBody::Versions { entries, total } => (entries, total),
                other => panic!("{other:?}"),
            }
        }
    };
    assert_eq!(settings().await, VersionSettings::default());

    // what only the phone sets stays as it was
    let mut phone = vol.version_rules().unwrap();
    phone.count_renames = true;
    phone.max_bytes = Some(1 << 30);
    phone.ignored.insert("bak".into());
    vol.set_version_rules(&phone).unwrap();
    let chosen = VersionSettings {
        on: true,
        minutes_apart: 0,
        include_temp: true,
        ..Default::default()
    };
    let set = RequestBody::SetVersionSettings {
        drive: id.clone(),
        settings: chosen,
    };
    assert!(matches!(ok(&fx.agent, set).await, ResponseBody::Ack));
    assert_eq!(settings().await, chosen);
    let rules = vol.version_rules().unwrap();
    assert!(rules.count_renames);
    assert_eq!(rules.max_bytes, Some(1 << 30));
    assert_eq!(
        rules.ignored.into_iter().collect::<Vec<_>>(),
        ["bak", "log"]
    );

    write_file(&vol, "/a.txt", b"one").await;
    settled(&fx.agent, &id).await;
    overwrite(&vol, "/a.txt", b"second").await;
    settled(&fx.agent, &id).await;
    overwrite(&vol, "/a.txt", b"the third one!").await;
    settled(&fx.agent, &id).await;

    let (entries, total) = list(0).await;
    assert_eq!(total, 2);
    let seen: Vec<_> = entries
        .iter()
        .map(|e| (e.path.as_str(), e.size, e.change))
        .collect();
    assert_eq!(seen, [("/a.txt", 6, Some(3)), ("/a.txt", 3, None)]);
    assert_eq!(list(1).await.0, entries[1..]);
    assert_eq!(list(5).await, (Vec::new(), 2));

    let restore = RequestBody::RestoreVersion {
        drive: id.clone(),
        id: entries[1].id,
    };
    assert!(matches!(ok(&fx.agent, restore).await, ResponseBody::Ack));
    assert_eq!(vol.stat("/a.txt").unwrap().size, 3);
    assert_eq!(list(0).await.1, 3, "what it held became a version");

    let delete = RequestBody::DeleteVersion {
        drive: id.clone(),
        id: entries[0].id,
    };
    assert!(matches!(
        ok(&fx.agent, delete.clone()).await,
        ResponseBody::Ack
    ));
    assert_eq!(list(0).await.1, 2);
    let gone = fx.agent.handle(delete).await.unwrap_err();
    assert_eq!(gone.code, ErrorCode::NotFound);
    fx.agent.shutdown().await;
}

/// Deleted between two pages, an entry makes none of the others go unseen.
#[tokio::test]
async fn the_next_page_of_versions_goes_on_where_the_last_one_ended() {
    let fx = fixture(fast(), true).await;
    let id = add(&fx.agent, "d", "T:").await.id;
    mount(&fx.agent, &id).await;
    let vol = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let mut rules = vol.version_rules().unwrap();
    rules.on = true;
    rules.minutes_apart = 0;
    // no limit per file: this needs more versions of one file than a page holds
    rules.per_file = 0;
    vol.set_version_rules(&rules).unwrap();
    write_file(&vol, "/a.txt", b"one").await;
    settled(&fx.agent, &id).await;
    overwrite(&vol, "/a.txt", b"second").await;
    settled(&fx.agent, &id).await;
    // each restore of the newest keeps what the file held: one more version, nothing sent
    for _ in 0..104 {
        let newest = vol.all_versions().unwrap()[0].id;
        vol.restore_version(newest).unwrap();
    }
    let all: Vec<u64> = vol.all_versions().unwrap().iter().map(|e| e.id).collect();
    assert_eq!(all.len(), 105);
    let list = |offset: u64| {
        let (agent, drive) = (&fx.agent, id.clone());
        async move {
            match ok(agent, RequestBody::ListVersions { drive, offset }).await {
                ResponseBody::Versions { entries, total } => {
                    (entries.iter().map(|e| e.id).collect::<Vec<_>>(), total)
                }
                other => panic!("{other:?}"),
            }
        }
    };
    assert_eq!(list(0).await, (all[..100].to_vec(), 105));

    let delete = RequestBody::DeleteVersion {
        drive: id.clone(),
        id: all[3],
    };
    assert!(matches!(ok(&fx.agent, delete).await, ResponseBody::Ack));

    assert_eq!(list(100).await, (all[100..].to_vec(), 104));
    fx.agent.shutdown().await;
}

/// Uploads are read back unless the person switched it off before the drive was mounted.
#[tokio::test]
async fn uploads_are_read_back_unless_switched_off() {
    for off in [false, true] {
        let fx = fixture(fast(), true).await;
        let drive = add(&fx.agent, "checked", "X:").await;
        std::fs::create_dir_all(fx.paths.root()).unwrap();
        if off {
            std::fs::write(fx.paths.root().join("skip-upload-check"), []).unwrap();
        }
        mount(&fx.agent, &drive.id).await;
        let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
        let before = fx.transport.calls("get_file");
        write_file(&volume, "/a.txt", b"checked after upload").await;
        settled(&fx.agent, &drive.id).await;

        assert_eq!(
            fx.transport.calls("get_file") == before,
            off,
            "switched off: {off}"
        );
        fx.agent.shutdown().await;
    }
}

/// The switch also reaches a drive that is already mounted, both ways.
#[tokio::test]
async fn the_upload_check_switch_applies_to_a_mounted_drive() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "switched", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let marker = fx.paths.root().join("skip-upload-check");

    for (path, off) in [("/a.txt", false), ("/b.txt", true), ("/c.txt", false)] {
        if off {
            std::fs::write(&marker, []).unwrap();
        } else if marker.is_file() {
            std::fs::remove_file(&marker).unwrap();
        }
        let before = fx.transport.calls("get_file");
        write_file(&volume, path, path.as_bytes()).await;
        settled(&fx.agent, &drive.id).await;

        assert_eq!(
            fx.transport.calls("get_file") == before,
            off,
            "switched off: {off}, {path}"
        );
    }
    fx.agent.shutdown().await;
}

/// An imported chat is listed in full once; later passes, and a restart, only ask for what is
/// newer than what is already known.
#[tokio::test]
async fn an_imported_chat_is_listed_in_full_only_once() {
    let mut timings = fast();
    timings.remote_check_every = Duration::from_millis(100);
    let fx = fixture(timings, true).await;
    let drive = add(&fx.agent, "imports", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let dialog = fx.transport.seed_group("Big chat");
    let seed = |name: &str| {
        fx.transport
            .seed_document_with_mime(dialog.id, name, "application/pdf", b"bytes".to_vec())
    };
    seed("first.pdf");
    let path = |name: &str| format!("/Channels/Big chat ({})/Documents/{name}", dialog.id);
    ok(
        &fx.agent,
        RequestBody::ImportChat {
            chat_id: dialog.id,
            options: Default::default(),
        },
    )
    .await;
    eventually("the first file", || async {
        volume.stat(&path("first.pdf")).is_ok()
    })
    .await;
    let full = fx.transport.calls("list_documents");
    seed("second.pdf");
    eventually("the newer file", || async {
        volume.stat(&path("second.pdf")).is_ok()
    })
    .await;
    assert!(volume.stat(&path("first.pdf")).is_ok());
    assert_eq!(fx.transport.calls("list_documents"), full);

    drop(volume);
    fx.mounter.mounted.lock().unwrap().clear();
    fx.agent.shutdown().await;
    seed("third.pdf");
    let (restarted, mounter) = build(&fx.paths, &fx.transport, fast());
    restarted.start().await;
    mount(&restarted, &drive.id).await;
    let volume = mounter.mounted.lock().unwrap()[0].1.clone();
    eventually("the file sent while the app was closed", || async {
        volume.stat(&path("third.pdf")).is_ok()
    })
    .await;
    assert!(volume.stat(&path("first.pdf")).is_ok());
    assert_eq!(fx.transport.calls("list_documents"), full);
    restarted.shutdown().await;
}

/// Asked to wait, the refresh leaves the chat alone until the wait is over.
#[tokio::test]
async fn a_flood_wait_pauses_the_imported_chat_refresh() {
    let mut timings = fast();
    timings.remote_check_every = Duration::from_millis(50);
    let fx = fixture(timings, true).await;
    let drive = add(&fx.agent, "imports", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let dialog = fx.transport.seed_group("Busy chat");
    fx.transport
        .seed_document(dialog.id, "a.pdf", b"bytes".to_vec());
    fx.transport.fail_next(
        "list_documents",
        100,
        TgError::rpc(420, "FLOOD_WAIT", Some(600)),
    );
    ok(
        &fx.agent,
        RequestBody::ImportChat {
            chat_id: dialog.id,
            options: Default::default(),
        },
    )
    .await;
    eventually("the listing", || async {
        fx.transport.calls("list_documents") >= 1
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let asked = fx.transport.calls("list_documents");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(fx.transport.calls("list_documents"), asked);
    fx.agent.shutdown().await;
}

/// Regression: one passing server error put a red box on the drive card.
#[tokio::test]
async fn a_passing_server_error_on_an_imported_chat_raises_no_notice() {
    let mut timings = fast();
    timings.remote_check_every = Duration::from_millis(50);
    let fx = fixture(timings, true).await;
    let drive = add(&fx.agent, "imports", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let dialog = fx.transport.seed_group("Flaky chat");
    fx.transport
        .seed_document_with_mime(dialog.id, "a.pdf", "application/pdf", b"bytes".to_vec());
    fx.transport.fail_next(
        "list_documents",
        2,
        TgError::rpc(500, "RPC_CALL_FAIL", None),
    );
    let mut events = fx.agent.subscribe();
    ok(
        &fx.agent,
        RequestBody::ImportChat {
            chat_id: dialog.id,
            options: Default::default(),
        },
    )
    .await;
    let file = format!("/Channels/Flaky chat ({})/Documents/a.pdf", dialog.id);
    eventually("the listing after the errors", || async {
        volume.stat(&file).is_ok()
    })
    .await;
    while let Ok(event) = events.try_recv() {
        if let Event::Notice { message, .. } = event {
            assert!(!message.contains("Flaky chat"), "{message}");
        }
    }
    fx.agent.shutdown().await;
}

/// A refresh that keeps failing is reported once, and taken back when it works again.
#[tokio::test]
async fn an_imported_chat_that_keeps_failing_is_reported_until_it_works() {
    let mut timings = fast();
    timings.remote_check_every = Duration::from_millis(50);
    let fx = fixture(timings, true).await;
    let drive = add(&fx.agent, "imports", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let dialog = fx.transport.seed_group("Flaky chat");
    fx.transport
        .seed_document_with_mime(dialog.id, "a.pdf", "application/pdf", b"bytes".to_vec());
    fx.transport.fail_next(
        "list_documents",
        5,
        TgError::rpc(500, "RPC_CALL_FAIL", None),
    );
    let mut events = fx.agent.subscribe();
    ok(
        &fx.agent,
        RequestBody::ImportChat {
            chat_id: dialog.id,
            options: Default::default(),
        },
    )
    .await;
    let mut notices = 0;
    let said = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match events.recv().await {
                Ok(Event::Notice { message, .. }) if message.contains("Flaky chat") => {
                    notices += 1;
                }
                Ok(Event::NoticeCleared { message, .. }) if message.contains("Flaky chat") => {
                    return;
                }
                _ => {}
            }
        }
    })
    .await;
    said.expect("the box is taken back once a refresh works");
    assert_eq!(notices, 1);
    fx.agent.shutdown().await;
}

/// Regression: the listing of a removed chat ran on, and every other chat waited behind it.
#[tokio::test]
async fn removing_an_import_stops_its_listing() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "imports", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let big = fx.transport.seed_group("Big chat");
    let other = fx.transport.seed_group("Other chat");
    fx.transport
        .seed_document_with_mime(other.id, "a.pdf", "application/pdf", b"bytes".to_vec());
    let (reached, _release) = fx.transport.pause_next_call("list_documents");
    let import = |chat_id| RequestBody::ImportChat {
        chat_id,
        options: Default::default(),
    };
    ok(&fx.agent, import(big.id)).await;
    reached.notified().await;
    ok(
        &fx.agent,
        RequestBody::RemoveImportedChat { chat_id: big.id },
    )
    .await;
    ok(&fx.agent, import(other.id)).await;
    let file = format!("/Channels/Other chat ({})/Documents/a.pdf", other.id);
    eventually("the other chat", || async { volume.stat(&file).is_ok() }).await;
    fx.agent.shutdown().await;
}

async fn next_notice(events: &mut tokio::sync::broadcast::Receiver<Event>, title: &str) {
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            if let Ok(Event::Notice { message, .. }) = events.recv().await
                && message.contains(title)
            {
                return;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no notice about {title}"));
}

/// The window keeps one box per drive: when one chat's box is taken back, another chat still
/// failing is said again, and a failure that lasts is repeated for a window opened later.
#[tokio::test]
async fn a_chat_that_keeps_failing_is_said_again() {
    let mut timings = fast();
    timings.remote_check_every = Duration::from_millis(20);
    let fx = fixture(timings, true).await;
    let drive = add(&fx.agent, "imports", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let first = fx.transport.seed_group("First chat");
    let second = fx.transport.seed_group("Second chat");
    fx.transport.fail_next(
        "list_documents",
        100_000,
        TgError::rpc(500, "RPC_CALL_FAIL", None),
    );
    let mut events = fx.agent.subscribe();
    for chat_id in [first.id, second.id] {
        ok(
            &fx.agent,
            RequestBody::ImportChat {
                chat_id,
                options: Default::default(),
            },
        )
        .await;
    }
    next_notice(&mut events, "First chat").await;
    // still failing: said again without anything else happening
    next_notice(&mut events, "First chat").await;
    ok(
        &fx.agent,
        RequestBody::RemoveImportedChat { chat_id: first.id },
    )
    .await;
    next_notice(&mut events, "Second chat").await;
    fx.agent.shutdown().await;
}

/// What was chosen at import time is what arrives: the kinds, and nothing older than the start
/// date; a later restart and newer messages keep to the same choice.
#[tokio::test]
async fn an_imported_chat_brings_only_what_was_chosen() {
    let mut timings = fast();
    timings.remote_check_every = Duration::from_millis(100);
    let fx = fixture(timings, true).await;
    let drive = add(&fx.agent, "imports", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let dialog = fx.transport.seed_group("Mixed chat");
    let seed = |name: &str, mime: &str, date: i64| {
        let (message, _) =
            fx.transport
                .seed_document_with_mime(dialog.id, name, mime, b"bytes".to_vec());
        fx.transport.set_document_date(dialog.id, message, date);
    };
    seed("old.mp4", "video/mp4", 1_000);
    seed("new.mp4", "video/mp4", 3_000);
    seed("new.jpg", "image/jpeg", 3_000);
    seed("new.pdf", "application/pdf", 3_000);
    let root = format!("/Channels/Mixed chat ({})", dialog.id);
    let options = ChatImportOptions {
        photos: false,
        videos: true,
        other: false,
        since: Some(2_000),
    };
    ok(
        &fx.agent,
        RequestBody::ImportChat {
            chat_id: dialog.id,
            options,
        },
    )
    .await;
    eventually("the wanted video", || async {
        volume.stat(&format!("{root}/Videos/new.mp4")).is_ok()
    })
    .await;
    let names = |volume: &telefs_core::volume::Volume<_>| {
        let mut names: Vec<String> = Vec::new();
        for folder in volume.list(&root).unwrap() {
            for file in volume.list(&format!("{root}/{}", folder.name)).unwrap() {
                names.push(file.name);
            }
        }
        names.sort();
        names
    };
    assert_eq!(names(&volume), ["new.mp4"]);

    drop(volume);
    fx.mounter.mounted.lock().unwrap().clear();
    fx.agent.shutdown().await;
    seed("later.mp4", "video/mp4", 4_000);
    seed("later.pdf", "application/pdf", 4_000);
    let (restarted, mounter) = build(&fx.paths, &fx.transport, fast());
    restarted.start().await;
    mount(&restarted, &drive.id).await;
    let volume = mounter.mounted.lock().unwrap()[0].1.clone();
    eventually("the newer video", || async {
        volume.stat(&format!("{root}/Videos/later.mp4")).is_ok()
    })
    .await;
    assert_eq!(names(&volume), ["later.mp4", "new.mp4"]);
    restarted.shutdown().await;
}

/// One chat can be imported with filters and also mapped to a folder: the folder shows every
/// file, the import only what was chosen.
#[tokio::test]
async fn a_filtered_import_does_not_narrow_the_same_chat_mapped_as_a_folder() {
    let fx = fixture_with_write_settings(fast(), r#"{"language":"pt-BR"}"#).await;
    let drive = add(&fx.agent, "shared", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    volume.mkdir("/Archive").unwrap();
    let channel = fx.transport.seed_channel("Archive", "mapped channel");
    for (name, mime) in [("pic.jpg", "image/jpeg"), ("guide.pdf", "application/pdf")] {
        fx.transport
            .seed_document_with_mime(channel.channel.id, name, mime, b"bytes".to_vec());
    }
    ok(
        &fx.agent,
        RequestBody::ImportChat {
            chat_id: channel.channel.id,
            options: telefs_ipc::protocol::ChatImportOptions {
                videos: false,
                other: false,
                ..Default::default()
            },
        },
    )
    .await;
    ok(
        &fx.agent,
        RequestBody::SetFolderChannel {
            drive: drive.id.clone(),
            folder: "/Archive".into(),
            chat_id: Some(channel.channel.id),
        },
    )
    .await;
    let root = format!("/Canais/Archive ({})", channel.channel.id);
    eventually("every file in the mapped folder", || async {
        volume.stat("/Archive/Telegram/Photos/pic.jpg").is_ok()
            && volume.stat("/Archive/Telegram/Documents/guide.pdf").is_ok()
    })
    .await;
    assert!(volume.stat(&format!("{root}/Photos/pic.jpg")).is_ok());
    assert!(volume.stat(&format!("{root}/Documents/guide.pdf")).is_err());
    fx.agent.shutdown().await;
}

/// A new import lists the chat in full: a listing kept from before must not bring back a file
/// that was deleted since.
#[tokio::test]
async fn a_new_import_does_not_reuse_an_older_listing_of_the_chat() {
    let fx = fixture_with_write_settings(fast(), r#"{"language":"pt-BR"}"#).await;
    let drive = add(&fx.agent, "shared", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    volume.mkdir("/Archive").unwrap();
    let channel = fx.transport.seed_channel("Archive", "mapped channel");
    let mut messages = Vec::new();
    for name in ["old.pdf", "guide.pdf"] {
        let (message, _) = fx.transport.seed_document_with_mime(
            channel.channel.id,
            name,
            "application/pdf",
            b"bytes".to_vec(),
        );
        messages.push(message);
    }
    ok(
        &fx.agent,
        RequestBody::SetFolderChannel {
            drive: drive.id.clone(),
            folder: "/Archive".into(),
            chat_id: Some(channel.channel.id),
        },
    )
    .await;
    eventually("the channel listed once", || async {
        volume.stat("/Archive/Telegram/Documents/old.pdf").is_ok()
            && volume.stat("/Archive/Telegram/Documents/guide.pdf").is_ok()
    })
    .await;
    fx.transport
        .delete_messages(channel.channel, &messages[..1])
        .await
        .unwrap();
    ok(
        &fx.agent,
        RequestBody::ImportChat {
            chat_id: channel.channel.id,
            options: Default::default(),
        },
    )
    .await;
    let root = format!("/Canais/Archive ({})", channel.channel.id);
    eventually("the imported folder", || async {
        volume.stat(&format!("{root}/Documents/guide.pdf")).is_ok()
    })
    .await;
    assert!(volume.stat(&format!("{root}/Documents/old.pdf")).is_err());
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn the_imported_chats_folder_goes_away_with_the_last_import() {
    let fx = fixture_with_write_settings(fast(), r#"{"language":"pt-BR"}"#).await;
    let drive = add(&fx.agent, "imports", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let dialog = fx.transport.seed_group("Reference group");
    let root = format!("/Canais/Reference group ({})", dialog.id);
    ok(
        &fx.agent,
        RequestBody::ImportChat {
            chat_id: dialog.id,
            options: Default::default(),
        },
    )
    .await;
    eventually("the imported folder", || async {
        volume.stat(&root).is_ok()
    })
    .await;

    ok(
        &fx.agent,
        RequestBody::RemoveImportedChat { chat_id: dialog.id },
    )
    .await;

    assert!(volume.stat("/Canais").is_err());
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn an_emptied_drive_can_turn_encryption_off() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "emptied", "X:").await;
    let set = |enabled, password: &str| RequestBody::SetEncryption {
        drive: drive.id.clone(),
        enabled,
        password: Secret::new(password),
        hint: None,
    };
    ok(&fx.agent, set(true, "password")).await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/secret.txt", b"encrypted remote data").await;
    settled(&fx.agent, &drive.id).await;
    volume.delete("/secret.txt").unwrap();
    settled(&fx.agent, &drive.id).await;
    let unmount = || RequestBody::Unmount {
        drive: drive.id.clone(),
    };
    ok(&fx.agent, unmount()).await;

    // the file waits in the trash, and only the key can bring it back
    let refused = fx.agent.handle(set(false, "")).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);

    mount(&fx.agent, &drive.id).await;
    ok(
        &fx.agent,
        RequestBody::EmptyTrash {
            drive: drive.id.clone(),
        },
    )
    .await;
    settled(&fx.agent, &drive.id).await;
    ok(&fx.agent, unmount()).await;

    ok(&fx.agent, set(false, "")).await;
    // and the drive still opens, without a password
    mount(&fx.agent, &drive.id).await;
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn a_part_size_sent_over_ipc_is_ignored_in_ram_mode() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "Parts", "X:").await;
    ok(
        &fx.agent,
        RequestBody::SetWriteMode {
            mode: WriteMode::SaveSsd,
            buffer_limit_mb: 1024,
            upload_part_size_mb: Some(128),
        },
    )
    .await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();

    fx.transport.close_gate("send_document");
    write_file(&volume, "/disc.iso", b"new file").await;
    let (files, _) = volume.upload_progress(0).unwrap();
    fx.transport.open_gate("send_document");
    settled(&fx.agent, &drive.id).await;
    fx.agent.shutdown().await;

    assert_eq!(files[0].part_size_bytes, 32 << 20);
}

/// 1.0.x refuses fields it does not know, so the files it reads must keep its shape.
#[tokio::test]
async fn saved_files_stay_readable_by_the_first_release() {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct OldOptions {
        mount_point: String,
        label: String,
        cache_limit: u64,
        read_cache: bool,
        cache_dir: Option<String>,
        auto_mount: bool,
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct OldChat {
        id: i64,
        title: String,
        kind: serde_json::Value,
    }
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "old", "X:").await;
    ok(
        &fx.agent,
        RequestBody::SetStorageOptions {
            drive: drive.id.clone(),
            cache_limit: drive.options.cache_limit,
            read_cache: drive.options.read_cache,
            cache_dir: None,
            cache_unlimited: true,
            cache_retention: Default::default(),
            size_bytes: Some(2 << 50),
            preview_limit: None,
        },
    )
    .await;
    let dialog = fx.transport.seed_group("Reference group");
    let options = telefs_ipc::protocol::ChatImportOptions {
        photos: false,
        ..Default::default()
    };
    ok(
        &fx.agent,
        RequestBody::ImportChat {
            chat_id: dialog.id,
            options,
        },
    )
    .await;
    fx.agent.shutdown().await;

    let read = |path: std::path::PathBuf| -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    };
    let drives = read(fx.paths.drives_file());
    serde_json::from_value::<OldOptions>(drives["drives"][0]["options"].clone()).unwrap();
    let chats = read(fx.paths.imported_chats_file());
    serde_json::from_value::<OldChat>(chats["chats"][0].clone()).unwrap();
    // nothing chosen is lost on the way
    let saved = telefs_agent::drive::load_drives(&fx.paths.drives_file()).unwrap();
    assert_eq!(saved[0].options.size_bytes, 2 << 50);
    assert!(saved[0].options.cache_unlimited);

    // a file an earlier 1.2 wrote is rewritten in the old shape, unknown fields and all
    let mut wide = drives.clone();
    wide["drives"][0]["options"]["size_bytes"] = serde_json::json!(3_u64 << 50);
    wide["drives"][0]["options"]["from_the_future"] = serde_json::json!(1);
    std::fs::write(fx.paths.drives_file(), serde_json::to_vec(&wide).unwrap()).unwrap();
    let saved = telefs_agent::drive::load_drives(&fx.paths.drives_file()).unwrap();
    assert_eq!(saved[0].options.size_bytes, 3 << 50);
    let drives = read(fx.paths.drives_file());
    serde_json::from_value::<OldOptions>(drives["drives"][0]["options"].clone()).unwrap();
}

/// Regression: queue reports were read on the runtime's own threads, so a few slow ones left none
/// to answer the pipe or move uploads.
#[tokio::test]
async fn a_slow_upload_report_does_not_stop_the_agent() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "Slow", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let (held_tx, held_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    // a report in progress until the test lets it end (five seconds at the most)
    let holder = std::thread::spawn(move || {
        volume.hold_reports(|| {
            held_tx.send(()).unwrap();
            release_rx.recv_timeout(Duration::from_secs(5)).is_ok()
        })
    });
    held_rx.recv().unwrap();
    let agent = fx.agent.clone();
    let progress = tokio::spawn(async move {
        agent
            .handle(RequestBody::UploadProgress { drive: None })
            .await
    });
    // this runtime has one thread: a report read on it would keep us here until the report ends
    tokio::time::sleep(Duration::from_millis(50)).await;
    let _ = release_tx.send(());

    assert!(
        holder.join().unwrap().unwrap(),
        "the runtime was stuck behind the report"
    );
    progress.await.unwrap().unwrap();
}

/// A full RAM buffer must still leave room to send several chunks of a part side by side.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_full_ram_buffer_still_uploads_several_chunks_at_once() {
    const MIB: usize = 1 << 20;
    let fx =
        fixture_with_write_settings(fast(), r#"{"write_mode":"save_ssd","write_buffer_mb":8}"#)
            .await;
    let drive = add(&fx.agent, "chunks", "X:").await;
    fx.transport.close_gate("save_file_part");
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();

    let handle = volume.create("/copy.iso").unwrap();
    let writing = volume.clone();
    let writer = tokio::spawn(async move {
        let block = vec![0x62; MIB];
        for i in 0..32 {
            writing.write(handle, (i * MIB) as u64, &block).await?;
        }
        Ok::<_, telefs_core::error::CoreError>(())
    });
    eventually("several chunks of one buffer to be on the wire", || async {
        volume.memory_staging_stats().0 >= 8 * MIB as u64
            && fx.transport.in_flight("save_file_part") > 1
    })
    .await;

    fx.transport.open_gate("save_file_part");
    writer.await.unwrap().unwrap();
    volume.close(handle).unwrap();
    fx.agent.shutdown().await;
}

/// Many files must not make the progress reply larger than one IPC frame.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_upload_progress_of_many_files_fits_one_ipc_frame() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "Many", "X:").await;
    fx.transport.close_gate("save_file_part");
    fx.transport.close_gate("send_document");
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let mut folder = String::new();
    for depth in 0..4 {
        folder = format!("{folder}/{depth}{}", "d".repeat(200));
        volume.mkdir(&folder).unwrap();
    }
    for i in 0..900 {
        write_file(&volume, &format!("{folder}/{i}{}", "f".repeat(200)), b"x").await;
    }

    let reply = ok(
        &fx.agent,
        RequestBody::UploadProgress {
            drive: Some(drive.id.clone()),
        },
    )
    .await;
    let size = serde_json::to_vec(&reply).unwrap().len();
    fx.transport.open_gate("save_file_part");
    fx.transport.open_gate("send_document");
    fx.agent.shutdown().await;

    // the frame also holds the response envelope
    assert!(size + 1024 <= telefs_ipc::frame::MAX_FRAME, "{size} bytes");
    let ResponseBody::UploadProgress { drives } = reply else {
        panic!("expected upload progress");
    };
    assert!(!drives[0].files.is_empty());
}

/// An older release publishes over any head its own cursor names, so this release must never write
/// there: after a downgrade the old release has to see a head it does not know.
#[tokio::test]
async fn a_downgraded_release_does_not_take_the_newer_backup_as_its_own() {
    downgrade_keeps_the_newer_backup("vol", "snapshot-state.json", "snapshots.json").await;
}

/// 1.2 keeps its state under other names than 1.0.x.
#[tokio::test]
async fn a_downgrade_to_1_2_does_not_take_the_newer_backup_as_its_own() {
    downgrade_keeps_the_newer_backup("vol-v28", "backup-cursor.json", "backup-ledger.json").await;
}

async fn downgrade_keeps_the_newer_backup(old_vol: &str, old_cursor: &str, old_ledger: &str) {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "d", "X:").await;
    mount(&fx.agent, &drive.id).await;
    snapshot_then_unmount(&fx, &drive.id).await;
    fx.agent.shutdown().await;

    // the folder as the old release leaves it
    let drive_dir = fx.paths.drive_dir(&drive.id);
    std::fs::rename(fx.paths.volume_dir(&drive.id), drive_dir.join(old_vol)).unwrap();
    for (new, old) in [(BACKUP_CURSOR, old_cursor), (BACKUP_LEDGER, old_ledger)] {
        if drive_dir.join(new).exists() {
            std::fs::rename(drive_dir.join(new), drive_dir.join(old)).unwrap();
        }
    }
    let seen_by_old = |drive_dir: &std::path::Path| {
        let bytes = std::fs::read(drive_dir.join(old_cursor)).unwrap();
        let cursor: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        cursor["head_message_id"].as_i64().unwrap()
    };
    let before = seen_by_old(&drive_dir);

    let (upgraded, mounter) = build(&fx.paths, &fx.transport, fast());
    upgraded.start().await;
    mount(&upgraded, &drive.id).await;
    let vol = mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&vol, "/new.bin", &vec![4u8; 64 << 10]).await;
    settled(&upgraded, &drive.id).await;
    ok(
        &upgraded,
        RequestBody::SnapshotNow {
            drive: drive.id.clone(),
        },
    )
    .await;

    let record = telefs_agent::drive::load_drives(&fx.paths.drives_file()).unwrap()[0].clone();
    let storage = TelegramStorage::new(
        fx.transport.clone(),
        telefs_telegram::transport::ChannelRef {
            id: record.channel_id,
            access_hash: record.access_hash,
        },
        telefs_telegram::storage::StorageConfig::default(),
        tokio_util::sync::CancellationToken::new(),
    );
    let head = telefs_telegram::snapshot::SnapshotStore::new(storage, None)
        .latest()
        .await
        .unwrap()
        .unwrap()
        .0;
    assert_ne!(
        i64::from(head),
        before,
        "this release published a newer head"
    );
    assert_eq!(seen_by_old(&drive_dir), before);
    assert!(!drive_dir.join(old_ledger).exists());
    upgraded.shutdown().await;
}

/// A drive this release upgraded from `vol`, the folder releases up to 1.0.2 work in. Its latest
/// file list is published, so only what happens to the older folder can stop a removal.
async fn upgraded_drive() -> (Fx, String, std::path::PathBuf) {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &d.id).await;
    snapshot_then_unmount(&fx, &d.id).await;
    fx.agent.shutdown().await;
    // copied from a folder with a schema number: a `vol` with this release's schema would be
    // taken for a development build and moved. The copy then gets `vol`'s name.
    let source = fx.paths.drive_dir(&d.id).join("vol-v20");
    std::fs::rename(fx.paths.volume_dir(&d.id), &source).unwrap();
    let fx = restarted(fx).await;
    fx.agent.shutdown().await;
    let old = fx.paths.drive_dir(&d.id).join("vol");
    std::fs::rename(source, &old).unwrap();
    let marker = fx.paths.volume_dir(&d.id).join("upgraded-from");
    let note = std::fs::read_to_string(&marker).unwrap();
    std::fs::write(&marker, note.replacen("vol-v20", "vol", 1)).unwrap();
    let fx = restarted(fx).await;
    (fx, d.id, old)
}

async fn restarted(mut fx: Fx) -> Fx {
    fx.agent.shutdown().await;
    let (agent, mounter) = build(&fx.paths, &fx.transport, fast());
    agent.start().await;
    fx.agent = agent;
    fx.mounter = mounter;
    fx
}

fn change_catalog(volume: &std::path::Path, sql: &str) {
    let db = telefs_core::db::Db::open(&volume.join("catalog.db")).unwrap();
    db.with(|c| {
        assert_eq!(c.execute(sql, [])?, 1, "{sql}");
        Ok(())
    })
    .unwrap();
}

const ADD_A_FILE: &str =
    "INSERT INTO nodes(parent, name, name_key, kind, size, mtime, ctime, deleted)
     VALUES (1, 'later', 'LATER', 1, 0, 0, 0, 0)";
const ONLY_IN_OLDER: &str = "copy your files with the older TeleFS version";

async fn refusal(fx: &Fx, body: RequestBody) -> String {
    let error = fx.agent.handle(body).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict, "{}", error.message);
    error.message
}

async fn assert_older_folder_stops_removal(fx: &Fx, id: &str, folder: &std::path::Path) {
    let message = refusal(fx, RequestBody::RemoveDrive { drive: id.into() }).await;
    assert!(message.contains(ONLY_IN_OLDER), "{message}");
    assert!(
        message.ends_with(&folder.display().to_string()),
        "{message}"
    );
    assert!(folder.join("catalog.db").exists());
    assert!(fx.paths.volume_dir(id).join("catalog.db").exists());
}

#[tokio::test]
async fn removing_a_drive_keeps_files_added_by_a_downgraded_release() {
    let (fx, id, old) = upgraded_drive().await;
    change_catalog(&old, ADD_A_FILE);

    assert_older_folder_stops_removal(&fx, &id, &old).await;

    // taking the folder away is the way to say its files are not wanted
    std::fs::remove_dir_all(&old).unwrap();
    ok(&fx.agent, RequestBody::RemoveDrive { drive: id.clone() }).await;
    assert!(!fx.paths.drive_dir(&id).exists());
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn removing_a_drive_keeps_changes_a_downgraded_release_never_uploaded() {
    let (fx, id, old) = upgraded_drive().await;
    // an edit of a file both releases know: no new file or part
    change_catalog(
        &old,
        "INSERT OR REPLACE INTO cache_entries(node, version, bytes, dirty, last_access)
         SELECT id, 0, 1, 1, 0 FROM nodes WHERE id <> 1 LIMIT 1",
    );

    assert_older_folder_stops_removal(&fx, &id, &old).await;
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn removing_a_drive_keeps_a_folder_an_older_release_made_after_this_one() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &d.id).await;
    snapshot_then_unmount(&fx, &d.id).await;
    // a drive this release created has no `vol`; a downgrade makes one
    let old = fx.paths.drive_dir(&d.id).join("vol");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::copy(
        fx.paths.volume_dir(&d.id).join("catalog.db"),
        old.join("catalog.db"),
    )
    .unwrap();

    assert_older_folder_stops_removal(&fx, &d.id, &old).await;
    fx.agent.shutdown().await;
}

/// [`upgraded_drive`] before the upgrade, which fails on every start: its data is in `older`.
async fn drive_that_cannot_be_upgraded(older: &str) -> (Fx, String, std::path::PathBuf) {
    let (fx, id, vol) = upgraded_drive().await;
    fx.agent.shutdown().await;
    std::fs::remove_dir_all(fx.paths.volume_dir(&id)).unwrap();
    let old = fx.paths.drive_dir(&id).join(older);
    std::fs::rename(vol, &old).unwrap();
    if older == "vol" {
        // the schema 1.0.1 leaves, or the folder is moved instead of copied
        let db = telefs_core::db::Db::open(&old.join("catalog.db")).unwrap();
        db.with(|c| {
            c.execute("DELETE FROM schema_migrations WHERE version > 16", [])?;
            Ok(())
        })
        .unwrap();
    }
    // a file where the copy is made
    let mut tmp = fx.paths.volume_dir(&id).into_os_string();
    tmp.push(".tmp");
    std::fs::write(tmp, b"in the way").unwrap();
    let fx = restarted(fx).await;
    assert!(!fx.paths.volume_dir(&id).exists());
    (fx, id, old)
}

#[tokio::test]
async fn a_drive_that_was_not_upgraded_cannot_be_removed_or_restored() {
    for older in ["vol", "vol-v20"] {
        let (fx, id, old) = drive_that_cannot_be_upgraded(older).await;

        for body in [
            RequestBody::RemoveDrive { drive: id.clone() },
            RequestBody::RestoreCatalog { drive: id.clone() },
        ] {
            let message = refusal(&fx, body).await;
            assert!(message.contains("not upgraded yet"), "{older}: {message}");
        }
        assert!(old.join("catalog.db").exists());
        // a restore would have made it, and the older data would never be copied
        assert!(!fx.paths.volume_dir(&id).exists());
        // the mount error must not point at a restore
        let message = refusal(&fx, RequestBody::Mount { drive: id.clone() }).await;
        assert!(
            message.starts_with("the drive could not be upgraded"),
            "{message}"
        );
        fx.agent.shutdown().await;
    }
}

#[tokio::test]
async fn the_cache_folder_of_a_drive_that_was_not_upgraded_cannot_change() {
    let (fx, id, _old) = drive_that_cannot_be_upgraded("vol").await;
    let body = serde_json::from_value::<RequestBody>(serde_json::json!({
        "type": "set_storage_options",
        "drive": id,
        "cache_limit": 20_000_000_000_u64,
        "read_cache": true,
        "cache_dir": fx._dir.path().join("elsewhere").to_string_lossy(),
    }))
    .unwrap();

    // the upgrade finds the unconfirmed files through this setting
    let message = refusal(&fx, body).await;

    assert!(message.contains("not upgraded yet"), "{message}");
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn an_upgrade_keeps_an_older_folder_changed_since_it_was_copied() {
    let (fx, id, vol) = upgraded_drive().await;
    fx.agent.shutdown().await;
    // as a later release finds it: its source is a newer folder, copied from `vol`
    let source = fx.paths.drive_dir(&id).join("vol-v20");
    std::fs::rename(fx.paths.volume_dir(&id), &source).unwrap();
    change_catalog(&vol, ADD_A_FILE);

    let fx = restarted(fx).await;

    assert!(fx.paths.volume_dir(&id).join("catalog.db").exists());
    assert!(
        vol.join("catalog.db").exists(),
        "the added file is only there"
    );
    fx.agent.shutdown().await;
}

/// Owner, 27/12: a watched folder on the PC is sent to the drive; on a move the original goes
/// once the drive has it.
#[tokio::test]
async fn a_watched_folder_is_sent_and_a_move_deletes_the_original() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "Watched", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let out = tempfile::tempdir().unwrap();
    let camera = out.path().join("Camera");
    std::fs::create_dir_all(camera.join("trip")).unwrap();
    std::fs::write(camera.join("trip").join("a.jpg"), b"picture").unwrap();
    let watch = |remove_originals| RequestBody::SetWatchFolder {
        drive: drive.id.clone(),
        folder: Some(telefs_ipc::protocol::WatchFolder {
            path: camera.to_string_lossy().into_owned(),
            remove_originals,
        }),
    };
    let on_drive = |path: &str, size: u64| volume.stat(path).is_ok_and(|n| n.size == size);

    ok(&fx.agent, watch(false)).await;
    eventually("the copy", || async {
        on_drive("/Backup/Camera/trip/a.jpg", 7)
    })
    .await;
    assert!(camera.join("trip").join("a.jpg").exists());

    ok(&fx.agent, watch(true)).await;
    std::fs::write(camera.join("b.jpg"), b"second").unwrap();
    eventually("the move", || async { !camera.join("b.jpg").exists() }).await;
    assert!(on_drive("/Backup/Camera/b.jpg", 6));
    // what a copy had already sent is left where it is
    assert!(camera.join("trip").join("a.jpg").exists());
}

/// Review 6550924143: the setting that counts is the one in force when the original would go.
#[tokio::test]
async fn a_move_turned_off_while_a_file_uploads_keeps_the_original() {
    // watching stopped, and Move turned into copy
    for remove_originals in [None, Some(false)] {
        let fx = fixture(fast(), true).await;
        let drive = add(&fx.agent, "Watched", "X:").await;
        mount(&fx.agent, &drive.id).await;
        let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
        let out = tempfile::tempdir().unwrap();
        let camera = out.path().join("Camera");
        std::fs::create_dir_all(&camera).unwrap();
        std::fs::write(camera.join("a.jpg"), b"picture").unwrap();
        let watch = |remove: Option<bool>| RequestBody::SetWatchFolder {
            drive: drive.id.clone(),
            folder: remove.map(|remove_originals| telefs_ipc::protocol::WatchFolder {
                path: camera.to_string_lossy().into_owned(),
                remove_originals,
            }),
        };

        hold_uploads(&fx.transport);
        ok(&fx.agent, watch(Some(true))).await;
        eventually("the upload", || async {
            fx.transport.in_flight("save_file_part") + fx.transport.in_flight("send_document") > 0
        })
        .await;
        ok(&fx.agent, watch(remove_originals)).await;
        release_uploads(&fx.transport);
        eventually("the copy", || async {
            volume
                .stat("/Backup/Camera/a.jpg")
                .is_ok_and(|n| n.size == 7)
        })
        .await;
        // many ticks: long enough for the backup that used to precede the deletion
        tokio::time::sleep(Duration::from_secs(2)).await;

        assert!(camera.join("a.jpg").exists(), "{remove_originals:?}");
        fx.agent.shutdown().await;
    }
}

/// Review 6550924143: what was sent is remembered across a restart, so a file changed
/// meanwhile is sent even when its size is the same.
#[tokio::test]
async fn a_file_changed_across_a_restart_is_sent_again_at_the_same_size() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "Watched", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let out = tempfile::tempdir().unwrap();
    let camera = out.path().join("Camera");
    std::fs::create_dir_all(&camera).unwrap();
    std::fs::write(camera.join("a.jpg"), b"picture").unwrap();
    ok(
        &fx.agent,
        RequestBody::SetWatchFolder {
            drive: drive.id.clone(),
            folder: Some(telefs_ipc::protocol::WatchFolder {
                path: camera.to_string_lossy().into_owned(),
                remove_originals: false,
            }),
        },
    )
    .await;
    {
        let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
        eventually("the copy", || async {
            volume
                .stat("/Backup/Camera/a.jpg")
                .is_ok_and(|n| n.size == 7)
        })
        .await;
    }
    // long enough for a few looks after the upload
    tokio::time::sleep(Duration::from_secs(1)).await;

    let fx = restarted(fx).await;
    std::fs::write(camera.join("a.jpg"), b"PICTURE").unwrap();
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();

    eventually("the changed file", || async {
        volume
            .stat("/Backup/Camera/a (2).jpg")
            .is_ok_and(|n| n.size == 7)
    })
    .await;
    // a new file is not taken to be one of the same name and size that was never sent from here
    let elsewhere = out.path().join("other.jpg");
    std::fs::write(&elsewhere, b"theirs!").unwrap();
    volume
        .import_file(&elsewhere, "/Backup/Camera/b.jpg", &Default::default())
        .await
        .unwrap();
    std::fs::write(camera.join("b.jpg"), b"mine!!!").unwrap();
    eventually("the new file", || async {
        volume
            .stat("/Backup/Camera/b (2).jpg")
            .is_ok_and(|n| n.size == 7)
    })
    .await;
    fx.agent.shutdown().await;
}

/// A watched folder "Camera" holding `a.jpg`, on a mounted drive.
async fn drive_and_camera() -> (Fx, DriveInfo, tempfile::TempDir, std::path::PathBuf) {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "Watched", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let out = tempfile::tempdir().unwrap();
    let camera = out.path().join("Camera");
    std::fs::create_dir_all(&camera).unwrap();
    std::fs::write(camera.join("a.jpg"), b"picture").unwrap();
    (fx, drive, out, camera)
}

fn watch_request(drive: &str, path: &std::path::Path, remove_originals: bool) -> RequestBody {
    RequestBody::SetWatchFolder {
        drive: drive.into(),
        folder: Some(telefs_ipc::protocol::WatchFolder {
            path: path.to_string_lossy().into_owned(),
            remove_originals,
        }),
    }
}

/// Review 6550924143: a move cut short by a restart is finished after it.
#[tokio::test]
async fn an_original_sent_before_a_restart_is_still_moved_after_it() {
    let (fx, drive, _out, camera) = drive_and_camera().await;
    // the file list is not backed up until the pin goes through
    fx.transport.close_gate("pin_message");
    ok(&fx.agent, watch_request(&drive.id, &camera, true)).await;
    eventually("the backup", || async {
        fx.transport.in_flight("pin_message") > 0
    })
    .await;
    assert!(camera.join("a.jpg").exists());

    let fx = restarted(fx).await;
    fx.transport.open_gate("pin_message");
    mount(&fx.agent, &drive.id).await;

    eventually("the move", || async { !camera.join("a.jpg").exists() }).await;
    fx.agent.shutdown().await;
}

/// The original goes only while the drive still holds what was sent: its size proves nothing.
#[tokio::test]
async fn a_move_keeps_an_original_whose_drive_copy_was_replaced_at_the_same_size() {
    let (fx, drive, out, camera) = drive_and_camera().await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    std::fs::write(camera.join("b.jpg"), b"second").unwrap();
    // the file list is not backed up until the pin goes through
    fx.transport.close_gate("pin_message");
    ok(&fx.agent, watch_request(&drive.id, &camera, true)).await;
    eventually("the backup", || async {
        fx.transport.in_flight("pin_message") > 0
    })
    .await;
    let other = out.path().join("other.jpg");
    std::fs::write(&other, b"changed").unwrap();
    let replace = telefs_core::volume::ImportOptions {
        replace: true,
        ..Default::default()
    };
    volume
        .import_file(&other, "/Backup/Camera/a.jpg", &replace)
        .await
        .unwrap();
    fx.transport.open_gate("pin_message");

    // b.jpg going shows that the originals were gone through
    eventually("the move", || async { !camera.join("b.jpg").exists() }).await;
    assert!(camera.join("a.jpg").exists());
    fx.agent.shutdown().await;
}

/// Review 6550924143: a move deletes what is in the folder, so it never holds a drive's cache,
/// however the path is written.
#[tokio::test]
async fn a_cache_folder_is_not_watched_and_a_watched_folder_holds_no_cache() {
    let (fx, drive, out, camera) = drive_and_camera().await;
    let store = out.path().join("store");
    let base = store.join("cache-base");
    std::fs::create_dir_all(&base).unwrap();
    let mut options = opts("Y:");
    options.cache_dir = Some(base.to_string_lossy().into_owned());
    ok(
        &fx.agent,
        RequestBody::AddDrive(AddDrive {
            name: "Own cache".into(),
            channel: None,
            options,
        }),
    )
    .await;
    std::fs::create_dir_all(fx._dir.path().join("x")).unwrap();
    let dotted = fx._dir.path().join("x").join("..").join("agent");

    for path in [&store, &base, &dotted] {
        let refused = fx.agent.handle(watch_request(&drive.id, path, true)).await;
        assert!(refused.is_err(), "{}", path.display());
    }
    // nor does a cache move into a folder that is already watched
    ok(&fx.agent, watch_request(&drive.id, &camera, true)).await;
    let body = serde_json::from_value::<RequestBody>(serde_json::json!({
        "type": "set_storage_options",
        "drive": drive.id,
        "cache_limit": 20_000_000_000_u64,
        "read_cache": true,
        "cache_dir": camera.join("cache").to_string_lossy(),
    }))
    .unwrap();
    assert!(fx.agent.handle(body).await.is_err());
    fx.agent.shutdown().await;
}

/// Review 6550924143: only two backups of the file list are kept, so a move does not publish
/// one for every file that arrives.
#[tokio::test]
async fn a_move_does_not_back_up_the_file_list_for_every_file() {
    let (fx, drive, _out, camera) = drive_and_camera().await;
    ok(&fx.agent, watch_request(&drive.id, &camera, true)).await;
    eventually("the first move", || async {
        !camera.join("a.jpg").exists()
    })
    .await;
    let moved = Instant::now();
    std::fs::write(camera.join("b.jpg"), b"second").unwrap();
    eventually("the second move", || async {
        !camera.join("b.jpg").exists()
    })
    .await;
    // 60 ticks of 20 ms in the tests
    assert!(
        moved.elapsed() >= Duration::from_millis(800),
        "{:?}",
        moved.elapsed()
    );
    fx.agent.shutdown().await;
}

/// Review 6550924143: the whole folder is not gone through every tick.
#[tokio::test]
async fn a_watched_folder_is_not_looked_at_every_tick() {
    let (fx, drive, _out, camera) = drive_and_camera().await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let asked = Instant::now();
    ok(&fx.agent, watch_request(&drive.id, &camera, false)).await;
    eventually("the copy", || async {
        volume.stat("/Backup/Camera/a.jpg").is_ok()
    })
    .await;
    // two looks, each 6 ticks of 20 ms after the one before
    assert!(
        asked.elapsed() >= Duration::from_millis(240),
        "{:?}",
        asked.elapsed()
    );
    fx.agent.shutdown().await;
}

/// Review 6550924143: a file that cannot be sent is said, not only logged.
#[tokio::test]
async fn a_watched_file_that_cannot_be_sent_is_said() {
    let (fx, drive, out, camera) = drive_and_camera().await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    // a file where the folder of the copies would be
    let blocker = out.path().join("blocker");
    std::fs::write(&blocker, b"x").unwrap();
    volume
        .import_file(&blocker, "/Backup", &Default::default())
        .await
        .unwrap();
    let mut events = fx.agent.subscribe();
    ok(&fx.agent, watch_request(&drive.id, &camera, false)).await;

    let said = async {
        loop {
            if let Ok(Event::Notice { message, .. }) = events.recv().await
                && message.starts_with("Watched folder: ")
            {
                return;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), said)
        .await
        .expect("no notice");
    fx.agent.shutdown().await;
}

/// Review 6550924143: a file that keeps failing is tried less and less often.
#[tokio::test]
async fn a_watched_file_that_keeps_failing_is_not_sent_every_pass() {
    let (fx, drive, _out, camera) = drive_and_camera().await;
    let before = fx.transport.calls("save_file_part");
    fx.transport.fail_next(
        "save_file_part",
        1000,
        TgError::rpc(400, "FILE_PARTS_INVALID", None),
    );
    ok(&fx.agent, watch_request(&drive.id, &camera, false)).await;
    tokio::time::sleep(Duration::from_secs(3)).await;

    let tries = fx.transport.calls("save_file_part") - before;
    assert!((1..=10).contains(&tries), "{tries} tries in 3 s");
    fx.agent.shutdown().await;
}

/// Review 6552545999: a cache that holds the watched folder, accepted when watching, does not
/// lock the drive settings.
#[tokio::test]
async fn drive_settings_are_saved_with_the_watched_folder_inside_the_cache_location() {
    let (fx, drive, out, camera) = drive_and_camera().await;
    let settings = |cache_limit: u64| {
        serde_json::from_value::<RequestBody>(serde_json::json!({
            "type": "set_storage_options",
            "drive": drive.id,
            "cache_limit": cache_limit,
            "read_cache": true,
            "cache_dir": out.path().to_string_lossy(),
        }))
        .unwrap()
    };
    ok(&fx.agent, settings(20_000_000_000)).await;
    ok(&fx.agent, watch_request(&drive.id, &camera, false)).await;
    ok(&fx.agent, settings(30_000_000_000)).await;
    fx.agent.shutdown().await;
}

/// The names in the record of what a watched folder has sent.
fn sent_names(record: &std::path::Path) -> Vec<String> {
    let Ok(bytes) = std::fs::read(record) else {
        return Vec::new();
    };
    let record: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    record["sent"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            let path = std::path::Path::new(entry[0].as_str().unwrap());
            path.file_name().unwrap().to_string_lossy().into_owned()
        })
        .collect()
}

/// Review 6552545999: the record is saved in batches, not rewritten for every file sent.
#[tokio::test]
async fn the_record_of_what_was_sent_is_not_rewritten_for_every_file() {
    let (fx, drive, _out, camera) = drive_and_camera().await;
    std::fs::write(camera.join("b.jpg"), b"second").unwrap();
    let record = fx.paths.drive_dir(&drive.id).join("watch-sent.json");
    let (reached, release) = fx.transport.hold_upload_of(b"second");
    ok(&fx.agent, watch_request(&drive.id, &camera, false)).await;
    tokio::time::timeout(Duration::from_secs(30), reached.notified())
        .await
        .expect("the second file was not sent");
    // a.jpg has been sent, and the same pass is still busy with b.jpg
    assert_eq!(sent_names(&record), Vec::<String>::new());

    release.send(true).unwrap();
    eventually("the end of the pass", || async {
        sent_names(&record).len() == 2
    })
    .await;
    fx.agent.shutdown().await;
}

/// Review 6552545999: a file that is gone from the folder leaves the record.
#[tokio::test]
async fn a_deleted_file_leaves_the_record_of_what_was_sent() {
    let (fx, drive, _out, camera) = drive_and_camera().await;
    let record = fx.paths.drive_dir(&drive.id).join("watch-sent.json");
    ok(&fx.agent, watch_request(&drive.id, &camera, false)).await;
    eventually("the record", || async { sent_names(&record) == ["a.jpg"] }).await;

    std::fs::remove_file(camera.join("a.jpg")).unwrap();
    eventually("the record without it", || async {
        sent_names(&record).is_empty()
    })
    .await;
    fx.agent.shutdown().await;
}

/// Whether the record says the folder's first looks are over.
fn past_adopting(record: &std::path::Path) -> bool {
    std::fs::read(record).is_ok_and(|bytes| {
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["adopt"] == false
    })
}

/// Review 6553661686: a folder that lists empty for a while (an unmounted volume) does not
/// have its files sent a second time when they are back.
#[tokio::test]
async fn files_back_after_the_folder_listed_empty_are_not_sent_twice() {
    let (fx, drive, out, camera) = drive_and_camera().await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let record = fx.paths.drive_dir(&drive.id).join("watch-sent.json");
    ok(&fx.agent, watch_request(&drive.id, &camera, false)).await;
    eventually("the first looks", || async { past_adopting(&record) }).await;

    let away = out.path().join("away.jpg");
    std::fs::rename(camera.join("a.jpg"), &away).unwrap();
    eventually("the empty folder", || async {
        sent_names(&record).is_empty()
    })
    .await;
    std::fs::rename(&away, camera.join("a.jpg")).unwrap();
    eventually("the file again", || async {
        sent_names(&record) == ["a.jpg"]
    })
    .await;

    assert!(volume.stat("/Backup/Camera/a (2).jpg").is_err());
    fx.agent.shutdown().await;
}

/// The files that say what was sent, as they are on disk.
fn sent_files(drive_dir: &std::path::Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    std::fs::read_dir(drive_dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.starts_with("watch-sent")
        })
        .map(|path| (path.clone(), std::fs::read(path).unwrap()))
        .collect()
}

/// Review 6553661686: a crash in the middle of a pass does not send again what had arrived.
#[tokio::test]
async fn a_crash_in_the_middle_of_a_pass_does_not_send_a_file_twice() {
    let (fx, drive, out, camera) = drive_and_camera().await;
    let drive_dir = fx.paths.drive_dir(&drive.id);
    let record = drive_dir.join("watch-sent.json");
    ok(&fx.agent, watch_request(&drive.id, &camera, false)).await;
    eventually("the first looks", || async { past_adopting(&record) }).await;

    // both arrive at once, so one pass takes them
    let both = out.path().join("both");
    std::fs::create_dir_all(&both).unwrap();
    std::fs::write(both.join("b.jpg"), b"second").unwrap();
    std::fs::write(both.join("c.jpg"), b"third file").unwrap();
    let (reached, release) = fx.transport.hold_upload_of(b"third file");
    std::fs::rename(&both, camera.join("new")).unwrap();
    tokio::time::timeout(Duration::from_secs(30), reached.notified())
        .await
        .expect("the second file was not sent");
    // what a crash here would leave
    let left = sent_files(&drive_dir);
    release.send(true).unwrap();

    let fx = restarted(fx).await;
    for (path, _) in sent_files(&drive_dir) {
        std::fs::remove_file(path).unwrap();
    }
    for (path, bytes) in left {
        std::fs::write(path, bytes).unwrap();
    }
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    eventually("the pass after the crash", || async {
        sent_names(&record).len() == 3
    })
    .await;

    assert!(volume.stat("/Backup/Camera/new/b (2).jpg").is_err());
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn telefs_data_is_not_a_folder_to_watch() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "Watched", "X:").await;
    let data = fx.paths.drive_dir(&drive.id);
    let refused = fx
        .agent
        .handle(RequestBody::SetWatchFolder {
            drive: drive.id.clone(),
            folder: Some(telefs_ipc::protocol::WatchFolder {
                path: data.to_string_lossy().into_owned(),
                remove_originals: true,
            }),
        })
        .await;
    assert!(refused.is_err());
}

/// Regression: the periodic backup of a mounted drive kept the key envelope read at mount, so
/// after a password change it went on publishing the one the old password opens.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_periodic_backup_carries_the_key_of_the_changed_password() {
    let mut timings = fast();
    timings.snapshot_every = Duration::from_millis(200);
    let fx = fixture(timings, true).await;
    let drive = add(&fx.agent, "secret", "X:").await;
    ok(
        &fx.agent,
        RequestBody::SetEncryption {
            drive: drive.id.clone(),
            enabled: true,
            password: Secret::new("password1"),
            hint: None,
        },
    )
    .await;
    mount(&fx.agent, &drive.id).await;
    ok(
        &fx.agent,
        RequestBody::ChangePassword {
            drive: drive.id.clone(),
            old: Secret::new("password1"),
            new: Secret::new("password2"),
            hint: Some(Secret::new("the second one")),
        },
    )
    .await;

    // two backups: the first may have started before the change
    let mut events = fx.agent.subscribe();
    let two_backups = async {
        let mut seen = 0;
        while seen < 2 {
            if let Ok(Event::BackupPublished { .. }) = events.recv().await {
                seen += 1;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(60), two_backups)
        .await
        .expect("the periodic backup runs");

    let record = load_drives(&fx.paths.drives_file()).unwrap()[0].clone();
    let storage = TelegramStorage::new(
        fx.transport.clone(),
        ChannelRef {
            id: record.channel_id,
            access_hash: record.access_hash,
        },
        StorageConfig::default(),
        CancellationToken::new(),
    );
    let store = SnapshotStore::new(storage, None);
    let (_, head) = store.latest().await.unwrap().unwrap();
    let key_file = fx.paths.drive_dir(&drive.id).join("key.bin");
    assert_eq!(head.key_envelope, Some(std::fs::read(key_file).unwrap()));
    assert_eq!(head.password_hint.as_deref(), Some("the second one"));
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn a_password_hint_is_shown_on_a_new_pc_and_never_holds_the_password() {
    let owner = fixture(fast(), true).await;
    let drive = add(&owner.agent, "secret", "X:").await;
    let set = |hint: &str| RequestBody::SetEncryption {
        drive: drive.id.clone(),
        enabled: true,
        password: Secret::new("same-password"),
        hint: Some(Secret::new(hint)),
    };
    let refused = owner.agent.handle(set("it is same-password")).await;
    assert!(
        matches!(&refused, Err(e) if e.code == ErrorCode::BadRequest),
        "{refused:?}"
    );
    ok(&owner.agent, set("the usual one")).await;
    mount(&owner.agent, &drive.id).await;
    let local = owner.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&local, "/secret.txt", b"hinted").await;
    settled(&owner.agent, &drive.id).await;
    ok(
        &owner.agent,
        RequestBody::SnapshotNow {
            drive: drive.id.clone(),
        },
    )
    .await;
    let channel =
        telefs_agent::drive::load_drives(&owner.paths.drives_file()).unwrap()[0].channel_id;
    owner.agent.shutdown().await;

    let new_pc = tempfile::tempdir().unwrap();
    let paths = Paths::new(new_pc.path().join("agent"));
    let (agent, _mounter) = build(&paths, &owner.transport, fast());
    agent.start().await;
    let adopted = ok(
        &agent,
        RequestBody::AddDrive(AddDrive {
            name: "secret".into(),
            channel: Some(channel),
            options: opts("Y:"),
        }),
    )
    .await;
    assert!(
        matches!(&adopted, ResponseBody::Drive(d) if d.password_hint.as_deref() == Some("the usual one")),
        "{adopted:?}"
    );
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_transfers_count_the_files_that_are_only_in_memory() {
    let fx = fixture(short_stop(), true).await;
    let drive = add(&fx.agent, "RAM count", "X:").await;
    mount(&fx.agent, &drive.id).await;
    hold_uploads(&fx.transport);
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/a.bin", &[1; 4096]).await;
    let counted = transfers_of(ok(&fx.agent, RequestBody::Transfers { drive: None }).await);
    assert_eq!(counted.ram_only_files, 1);
    release_uploads(&fx.transport);
    fx.agent.shutdown().await;
}

fn channel_of(fx: &Fx, id: &str) -> ChannelRef {
    let records = load_drives(&fx.paths.drives_file()).unwrap();
    let record = records.iter().find(|record| record.id == id).unwrap();
    ChannelRef {
        id: record.channel_id,
        access_hash: record.access_hash,
    }
}

async fn on_telegram(fx: &Fx, channel: ChannelRef) -> bool {
    let own = fx.transport.owned_channels().await.unwrap();
    own.iter().any(|info| info.channel.id == channel.id)
}

fn delete(id: &str, name: &str) -> RequestBody {
    RequestBody::DeleteDrive {
        drive: id.into(),
        name: name.into(),
    }
}

async fn unmount(fx: &Fx, id: &str) {
    ok(&fx.agent, RequestBody::Unmount { drive: id.into() }).await;
    fx.mounter.mounted.lock().unwrap().clear(); // the test mounter's volume handle
}

async fn delete_info(fx: &Fx, id: &str) -> (bool, bool, Vec<String>) {
    let request = RequestBody::DeleteDriveInfo { drive: id.into() };
    match ok(&fx.agent, request).await {
        ResponseBody::DeleteDriveInfo {
            synced,
            unsent,
            linked_folders,
            ..
        } => (synced, unsent, linked_folders),
        other => panic!("{other:?}"),
    }
}

/// The drive, its channel and its local folder are all still there.
async fn assert_kept(fx: &Fx, id: &str, channel: ChannelRef) {
    assert!(on_telegram(fx, channel).await);
    assert!(fx.paths.volume_dir(id).exists());
    let records = load_drives(&fx.paths.drives_file()).unwrap();
    assert!(records.iter().any(|record| record.id == id));
}

#[tokio::test]
async fn deleting_one_of_several_drives_leaves_the_others_and_the_linked_channel() {
    let fx = fixture(fast(), true).await;
    let first = add(&fx.agent, "first", "X:").await;
    let doomed = add(&fx.agent, "doomed", "Y:").await;
    let last = add(&fx.agent, "last", "Z:").await;
    // a drive has local data only once it was mounted: give the ones that stay some to keep
    for kept in [&first, &last] {
        mount(&fx.agent, &kept.id).await;
        let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
        volume.mkdir("/Kept").unwrap();
        drop(volume);
        unmount(&fx, &kept.id).await;
    }
    mount(&fx.agent, &doomed.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    volume.mkdir("/Archive").unwrap();
    let linked = fx
        .transport
        .seed_channel("Archive", "existing user channel");
    let chats = match ok(&fx.agent, RequestBody::ListAvailableChats).await {
        ResponseBody::AvailableChats { chats } => chats,
        other => panic!("{other:?}"),
    };
    let chat_id = chats
        .iter()
        .find(|chat| chat.title == "Archive")
        .unwrap()
        .id;
    ok(
        &fx.agent,
        RequestBody::SetFolderChannel {
            drive: doomed.id.clone(),
            folder: "/Archive".into(),
            chat_id: Some(chat_id),
        },
    )
    .await;
    drop(volume);
    unmount(&fx, &doomed.id).await;
    let (gone, kept_a, kept_b) = (
        channel_of(&fx, &doomed.id),
        channel_of(&fx, &first.id),
        channel_of(&fx, &last.id),
    );
    let (_, _, folders) = delete_info(&fx, &doomed.id).await;
    assert_eq!(folders, vec!["/Archive".to_owned()]);

    ok(&fx.agent, delete(&doomed.id, "doomed")).await;

    assert!(!on_telegram(&fx, gone).await);
    assert!(
        on_telegram(&fx, linked.channel).await,
        "a linked channel stays"
    );
    assert!(!fx.paths.drive_dir(&doomed.id).exists());
    assert_kept(&fx, &first.id, kept_a).await;
    assert_kept(&fx, &last.id, kept_b).await;
    assert_eq!(load_drives(&fx.paths.drives_file()).unwrap().len(), 2);
    for kept in [&first, &last] {
        mount(&fx.agent, &kept.id).await;
        let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
        volume.stat("/Kept").unwrap();
        drop(volume);
        unmount(&fx, &kept.id).await;
    }
}

#[tokio::test]
async fn a_wrong_name_or_a_mounted_drive_deletes_nothing() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "photos", "X:").await;
    let channel = channel_of(&fx, &d.id);
    mount(&fx.agent, &d.id).await;
    let message = refusal(&fx, delete(&d.id, "photos")).await;
    assert!(message.contains("unmount"), "{message}");
    unmount(&fx, &d.id).await;

    for typed in ["", "Photos", "photo"] {
        let error = fx.agent.handle(delete(&d.id, typed)).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::BadRequest, "{typed:?}");
    }

    assert_eq!(fx.transport.calls("delete_channel"), 0);
    assert_kept(&fx, &d.id, channel).await;
}

#[tokio::test]
async fn a_deletion_telegram_refuses_touches_nothing_here() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &d.id).await;
    unmount(&fx, &d.id).await;
    let channel = channel_of(&fx, &d.id);
    for error in [
        TgError::rpc(400, "CHAT_ADMIN_REQUIRED", None),
        TgError::rpc(420, "FLOOD_WAIT_30", None),
        TgError::Io("offline".into()),
        // the account's own channels still hold it: only the access failed
        TgError::rpc(400, "CHANNEL_PRIVATE", None),
    ] {
        fx.transport.fail_next("delete_channel", 1, error.clone());
        let answer = fx.agent.handle(delete(&d.id, "v")).await;
        assert!(answer.is_err(), "{error:?}");
        assert_kept(&fx, &d.id, channel).await;
    }
    // nor when Telegram cannot say whether the channel is still there
    fx.transport.fail_next(
        "delete_channel",
        1,
        TgError::rpc(400, "CHANNEL_PRIVATE", None),
    );
    fx.transport
        .fail_next("owned_channels", 1, TgError::Io("offline".into()));
    assert!(fx.agent.handle(delete(&d.id, "v")).await.is_err());
    assert_kept(&fx, &d.id, channel).await;

    ok(&fx.agent, delete(&d.id, "v")).await;
    assert!(!fx.paths.drive_dir(&d.id).exists());
}

#[tokio::test]
async fn trying_again_finishes_a_deletion_cut_after_telegram() {
    for name in ["CHANNEL_PRIVATE", "CHANNEL_INVALID", "CHAT_FORBIDDEN"] {
        let fx = fixture(fast(), true).await;
        let d = add(&fx.agent, "v", "X:").await;
        mount(&fx.agent, &d.id).await;
        unmount(&fx, &d.id).await;
        // what an agent that died between the two halves leaves behind
        fx.transport
            .delete_channel(channel_of(&fx, &d.id))
            .await
            .unwrap();
        fx.transport
            .fail_next("delete_channel", 1, TgError::rpc(400, name, None));

        ok(&fx.agent, delete(&d.id, "v")).await;

        assert!(!fx.paths.drive_dir(&d.id).exists(), "{name}");
        assert!(load_drives(&fx.paths.drives_file()).unwrap().is_empty());
    }
}

#[tokio::test]
async fn files_not_sent_yet_are_announced_and_do_not_block_deleting() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    assert_eq!(delete_info(&fx, &d.id).await, (false, false, Vec::new()));
    // on disk, so that the drive unmounts with files still to send
    ok(
        &fx.agent,
        RequestBody::SetWriteMode {
            mode: WriteMode::SaferPowerLoss,
            buffer_limit_mb: DEFAULT_WRITE_BUFFER_MB,
            upload_part_size_mb: None,
        },
    )
    .await;
    mount(&fx.agent, &d.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    fx.transport
        .fail_next("save_file_part", 1000, TgError::Io("offline".into()));
    write_file(&volume, "/pending.bin", b"only on this PC").await;
    drop(volume);
    unmount(&fx, &d.id).await;
    ok(
        &fx.agent,
        RequestBody::SetDriveSync {
            drive: d.id.clone(),
            enabled: true,
        },
    )
    .await;

    assert_eq!(delete_info(&fx, &d.id).await, (true, true, Vec::new()));
    assert!(
        fx.agent
            .handle(RequestBody::RemoveDrive {
                drive: d.id.clone()
            })
            .await
            .is_err(),
        "removing still waits for the files"
    );
    ok(&fx.agent, delete(&d.id, "v")).await;
    assert!(!fx.paths.drive_dir(&d.id).exists());
}

/// A drive with a file that is only on this PC, unmounted.
async fn drive_with_unsent_file(fx: &Fx) -> String {
    let d = add(&fx.agent, "v", "X:").await;
    ok(
        &fx.agent,
        RequestBody::SetWriteMode {
            mode: WriteMode::SaferPowerLoss,
            buffer_limit_mb: DEFAULT_WRITE_BUFFER_MB,
            upload_part_size_mb: None,
        },
    )
    .await;
    mount(&fx.agent, &d.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    fx.transport
        .fail_next("save_file_part", 1000, TgError::Io("offline".into()));
    write_file(&volume, "/pending.bin", b"only on this PC").await;
    drop(volume);
    unmount(fx, &d.id).await;
    d.id
}

/// Telegram cannot tell a channel that is gone from one of another account, so files that were
/// never sent are not dropped on the first press.
#[tokio::test]
async fn unsent_files_are_not_dropped_for_a_channel_this_account_cannot_see() {
    let fx = fixture(fast(), true).await;
    let id = drive_with_unsent_file(&fx).await;
    // to this account the channel is not there
    fx.transport
        .delete_channel(channel_of(&fx, &id))
        .await
        .unwrap();

    // a dialog opened again warns again
    for _ in 0..2 {
        delete_info(&fx, &id).await;
        let message = refusal(&fx, delete(&id, "v")).await;
        assert!(message.contains("Nothing was deleted"), "{message}");
        assert!(fx.paths.volume_dir(&id).exists());
        assert_eq!(load_drives(&fx.paths.drives_file()).unwrap().len(), 1);
    }

    // asked again after having read it
    ok(&fx.agent, delete(&id, "v")).await;
    assert!(!fx.paths.drive_dir(&id).exists());
}

/// A folder of one drive may keep its files in another drive's own channel.
#[tokio::test]
async fn a_channel_another_drive_keeps_folder_files_in_is_not_deleted() {
    let fx = fixture(fast(), true).await;
    let target = add(&fx.agent, "target", "X:").await;
    let borrower = add(&fx.agent, "borrower", "Y:").await;
    mount(&fx.agent, &target.id).await;
    unmount(&fx, &target.id).await;
    let channel = channel_of(&fx, &target.id);
    let chat_id = fx
        .transport
        .list_dialogs()
        .await
        .unwrap()
        .into_iter()
        .find(|dialog| dialog.channel == Some(channel))
        .unwrap()
        .id;
    mount(&fx.agent, &borrower.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    volume.mkdir("/Shared").unwrap();
    ok(
        &fx.agent,
        RequestBody::SetFolderChannel {
            drive: borrower.id.clone(),
            folder: "/Shared".into(),
            chat_id: Some(chat_id),
        },
    )
    .await;
    drop(volume);
    unmount(&fx, &borrower.id).await;

    let message = refusal(&fx, delete(&target.id, "target")).await;

    assert!(message.contains("borrower"), "{message}");
    assert_eq!(fx.transport.calls("delete_channel"), 0);
    assert_kept(&fx, &target.id, channel).await;
}

/// A drive another device made and published with `routing` in its list, sealed when `key` is
/// given, then imported on this PC and never mounted. Returns its id here and its channel.
async fn import_published(
    fx: &Fx,
    name: &str,
    mount_point: &str,
    routing: RemoteRouting,
    key: Option<MasterKey>,
) -> (String, ChannelRef) {
    let (made, _) = ChannelManager::new(fx.transport.clone())
        .create(name)
        .await
        .unwrap();
    let storage = TelegramStorage::new(
        fx.transport.clone(),
        made.channel,
        StorageConfig::default(),
        CancellationToken::new(),
    );
    SnapshotStore::new(storage, key)
        .publish_with_routing(b"catalog", 1, routing)
        .await
        .unwrap();
    let request = RequestBody::AddDrive(AddDrive {
        name: name.into(),
        channel: Some(made.channel.id),
        options: opts(mount_point),
    });
    match ok(&fx.agent, request).await {
        ResponseBody::Drive(d) => (d.id, made.channel),
        other => panic!("{other:?}"),
    }
}

/// The routes of a drive with a folder whose files are in `channel`.
fn folder_in(channel: ChannelRef) -> RemoteRouting {
    let route = ChannelRoute {
        dialog_id: 1,
        channel,
        node_id: None,
    };
    RemoteRouting {
        folder_channels: BTreeMap::from([("Shared".to_owned(), route)]),
        ..RemoteRouting::default()
    }
}

/// This PC has no routes of a drive it never mounted: its file list has them.
#[tokio::test]
async fn the_file_list_of_a_drive_never_mounted_names_the_channel_it_uses() {
    let fx = fixture(fast(), true).await;
    let target = add(&fx.agent, "target", "X:").await;
    let channel = channel_of(&fx, &target.id);
    import_published(&fx, "borrower", "Y:", folder_in(channel), None).await;

    let message = refusal(&fx, delete(&target.id, "target")).await;

    assert!(message.contains("borrower"), "{message}");
    assert_eq!(fx.transport.calls("delete_channel"), 0);
    assert!(on_telegram(&fx, channel).await);
    assert_eq!(load_drives(&fx.paths.drives_file()).unwrap().len(), 2);
}

#[tokio::test]
async fn a_drive_whose_channel_is_gone_holds_nothing_back() {
    for name in ["CHANNEL_PRIVATE", "CHANNEL_INVALID", "CHAT_FORBIDDEN"] {
        let fx = fixture(fast(), true).await;
        let target = add(&fx.agent, "target", "X:").await;
        let other = add(&fx.agent, "other", "Y:").await;
        fx.transport
            .delete_channel(channel_of(&fx, &other.id))
            .await
            .unwrap();
        // Telegram refuses to read a deleted channel; the fake would answer an empty one.
        fx.transport
            .fail_next("pinned_messages", 1, TgError::rpc(400, name, None));

        ok(&fx.agent, delete(&target.id, "target")).await;

        assert_eq!(load_drives(&fx.paths.drives_file()).unwrap().len(), 1);
    }
}

#[tokio::test]
async fn a_file_list_that_cannot_be_read_refuses_and_says_why() {
    let fx = fixture(fast(), true).await;
    let target = add(&fx.agent, "target", "X:").await;
    add(&fx.agent, "other", "Y:").await;
    let channel = channel_of(&fx, &target.id);
    let private = || TgError::rpc(400, "CHANNEL_PRIVATE", None);
    let refused = async |said: &str| {
        let error = fx
            .agent
            .handle(delete(&target.id, "target"))
            .await
            .expect_err(said);
        assert!(error.message.contains(said), "{}", error.message);
        assert!(error.message.contains("deleted"), "{}", error.message);
        assert!(on_telegram(&fx, channel).await);
    };
    for (error, said) in [
        (TgError::Io("reset".into()), "Could not reach Telegram"),
        (
            TgError::rpc(420, "FLOOD_WAIT_30", None),
            "limiting requests",
        ),
        // Still one of the account's channels: only the access failed.
        (private(), "Could not check"),
    ] {
        fx.transport.fail_next("pinned_messages", 1, error);
        refused(said).await;
    }
    // Nor when Telegram cannot say whether the channel is still there.
    fx.transport.fail_next("pinned_messages", 1, private());
    fx.transport
        .fail_next("owned_channels", 1, TgError::Io("reset".into()));
    refused("Could not reach Telegram").await;
    assert_eq!(fx.transport.calls("delete_channel"), 0);
}

/// Post and pin `text` in `channel`, as another device does.
async fn pin(fx: &Fx, channel: ChannelRef, text: &str) {
    let sent = fx.transport.send_text(channel, text).await.unwrap();
    fx.transport.pin_message(channel, sent.id).await.unwrap();
}

/// A list in a format this build cannot read may name the channel, whatever an older one says.
#[tokio::test]
async fn a_file_list_in_a_newer_format_refuses_the_deletion() {
    for older_list in [true, false] {
        let fx = fixture(fast(), true).await;
        let target = add(&fx.agent, "target", "X:").await;
        let other = add(&fx.agent, "borrower", "Y:").await;
        let channel = channel_of(&fx, &target.id);
        let theirs = channel_of(&fx, &other.id);
        if older_list {
            let storage = TelegramStorage::new(
                fx.transport.clone(),
                theirs,
                StorageConfig::default(),
                CancellationToken::new(),
            );
            let store = SnapshotStore::new(storage, None);
            store.publish(b"catalog", 1).await.unwrap();
        }
        pin(&fx, theirs, r#"telefs:1 head {"v":3,"lists":{}}"#).await;

        let answer = fx.agent.handle(delete(&target.id, "target")).await;

        let message = answer.expect_err("a newer list was passed over").message;
        assert!(message.contains("newer"), "{message}");
        assert!(message.contains("borrower"), "{message}");
        assert_eq!(fx.transport.calls("delete_channel"), 0);
        assert!(on_telegram(&fx, channel).await);
    }
}

#[tokio::test]
async fn a_pinned_message_that_is_not_a_file_list_holds_nothing_back() {
    let fx = fixture(fast(), true).await;
    let target = add(&fx.agent, "target", "X:").await;
    let other = add(&fx.agent, "other", "Y:").await;
    let channel = channel_of(&fx, &target.id);
    for text in ["hello", "telefs:1 head nonsense", "telefs:1 head {}"] {
        pin(&fx, channel_of(&fx, &other.id), text).await;
    }

    ok(&fx.agent, delete(&target.id, "target")).await;

    assert!(!on_telegram(&fx, channel).await);
}

/// An encrypted list publishes no routes in clear, so a drive never opened here cannot be told
/// apart from one that does not use the channel, and does not hold the deletion.
#[tokio::test]
async fn an_encrypted_drive_never_opened_here_does_not_refuse() {
    let fx = fixture(fast(), true).await;
    let target = add(&fx.agent, "target", "X:").await;
    let channel = channel_of(&fx, &target.id);
    let key = create_key(&MemoryKeyStore::new(), "a password", fast().kdf).unwrap();
    import_published(&fx, "sealed", "Y:", folder_in(channel), Some(key)).await;

    ok(&fx.agent, delete(&target.id, "target")).await;

    assert!(!on_telegram(&fx, channel).await);
}

/// The answer can be lost after Telegram did delete the channel.
#[tokio::test]
async fn a_lost_answer_does_not_claim_the_channel_is_still_there() {
    let fx = fixture(fast(), true).await;
    let d = add(&fx.agent, "v", "X:").await;
    fx.transport
        .fail_next("delete_channel", 1, TgError::Io("reset".into()));
    let error = fx.agent.handle(delete(&d.id, "v")).await.unwrap_err();
    assert!(
        error.message.contains("Nothing on this PC was deleted"),
        "{}",
        error.message
    );
}

// --- speed limits -------------------------------------------------------------------------------

async fn speed_limits(a: &Ag) -> SpeedSettings {
    match ok(a, RequestBody::GetSpeedLimits).await {
        ResponseBody::SpeedLimits { limits } => limits,
        other => panic!("{other:?}"),
    }
}

/// Sending held to the lowest rate, downloading chosen but switched off.
fn slow_sending() -> SpeedSettings {
    SpeedSettings {
        upload: SpeedLimit {
            on: true,
            bytes_per_sec: 100_000,
        },
        download: SpeedLimit {
            on: false,
            bytes_per_sec: 3_000_000,
        },
    }
}

#[tokio::test]
async fn speed_limits_start_off_and_are_kept_across_a_restart() {
    let fx = fixture(fast(), true).await;
    assert_eq!(speed_limits(&fx.agent).await, SpeedSettings::default());
    ok(
        &fx.agent,
        RequestBody::SetSpeedLimits {
            limits: slow_sending(),
        },
    )
    .await;
    assert_eq!(speed_limits(&fx.agent).await, slow_sending());
    fx.agent.shutdown().await;
    let (agent, _) = build(&fx.paths, &fx.transport, fast());
    agent.start().await;
    assert_eq!(speed_limits(&agent).await, slow_sending());
    agent.shutdown().await;
}

#[tokio::test]
async fn an_unusable_speed_limit_is_refused_and_nothing_changes() {
    let fx = fixture(fast(), true).await;
    for bytes_per_sec in [0, u64::MAX] {
        let mut limits = slow_sending();
        limits.upload.bytes_per_sec = bytes_per_sec;
        let refused = fx
            .agent
            .handle(RequestBody::SetSpeedLimits { limits })
            .await
            .unwrap_err();
        assert_eq!(refused.code, ErrorCode::BadRequest, "{bytes_per_sec}");
    }
    assert_eq!(speed_limits(&fx.agent).await, SpeedSettings::default());
    fx.agent.shutdown().await;
}

/// The kept limit holds a drive mounted after a restart, and switching it off reaches the
/// upload already waiting.
#[tokio::test]
async fn a_speed_limit_holds_uploads_until_it_is_switched_off() {
    let fx = fixture(fast(), true).await;
    ok(
        &fx.agent,
        RequestBody::SetSpeedLimits {
            limits: slow_sending(),
        },
    )
    .await;
    fx.agent.shutdown().await;
    let (agent, mounter) = build(&fx.paths, &fx.transport, fast());
    agent.start().await;
    let d = add(&agent, "limited", "X:").await;
    mount(&agent, &d.id).await;
    let volume = mounter.mounted.lock().unwrap()[0].1.clone();
    // four chunks: over 15 s at 0.1 MB/s, at once without a limit
    let before = fx.transport.calls("save_file_part");
    write_file(&volume, "/slow.bin", &vec![7u8; 4 * 512 * 1024]).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let sent = fx.transport.calls("save_file_part") - before;
    assert!(sent < 4, "{sent} chunks went through the limit");

    let mut off = slow_sending();
    off.upload.on = false;
    let released = Instant::now();
    ok(&agent, RequestBody::SetSpeedLimits { limits: off }).await;
    settled(&agent, &d.id).await;
    assert!(
        released.elapsed() < Duration::from_secs(8),
        "the waiting upload kept the old limit"
    );
    agent.shutdown().await;
}

/// What the person is told when a later TeleFS saved the drive.
const NEWER_DRIVE: &str =
    "This drive was saved by a newer version of TeleFS. Update TeleFS on this device";

fn drive_channel(paths: &Paths, drive: &str) -> ChannelRef {
    // the saved list is in no particular order
    let records = load_drives(&paths.drives_file()).unwrap();
    let record = records.iter().find(|record| record.id == drive).unwrap();
    ChannelRef {
        id: record.channel_id,
        access_hash: record.access_hash,
    }
}

/// Pin a file list as a later TeleFS might write it: only its `v` is sure to be there.
async fn pin_newer(transport: &FakeTransport, channel: ChannelRef) -> i32 {
    let message = transport
        .send_text(channel, "telefs:1 head {\"v\":3}")
        .await
        .unwrap();
    transport.pin_message(channel, message.id).await.unwrap();
    message.id
}

/// How many times the person was told since the last look.
fn newer_notices(events: &mut tokio::sync::broadcast::Receiver<Event>) -> usize {
    use tokio::sync::broadcast::error::TryRecvError;
    let mut said = 0;
    loop {
        match events.try_recv() {
            Ok(Event::Notice { message, .. }) => said += usize::from(message == NEWER_DRIVE),
            Ok(_) | Err(TryRecvError::Lagged(_)) => {}
            Err(_) => return said,
        }
    }
}

async fn told_to_update(events: &mut tokio::sync::broadcast::Receiver<Event>) {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Ok(Event::Notice { message, .. }) = events.recv().await
                && message == NEWER_DRIVE
            {
                return;
            }
        }
    })
    .await
    .expect("the window is told to update");
}

#[tokio::test]
async fn a_pc_neither_publishes_over_nor_restores_past_a_newer_file_list() {
    for older in [false, true] {
        let fx = fixture(fast(), true).await;
        let drive = add(&fx.agent, "v", "X:").await;
        mount(&fx.agent, &drive.id).await;
        let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
        write_file(&volume, "/a.txt", b"content").await;
        settled(&fx.agent, &drive.id).await;
        drop(volume);
        let backup = || RequestBody::SnapshotNow {
            drive: drive.id.clone(),
        };
        if older {
            ok(&fx.agent, backup()).await;
        }
        let channel = drive_channel(&fx.paths, &drive.id);
        pin_newer(&fx.transport, channel).await;
        let before = (
            fx.transport.message_ids(channel.id),
            fx.transport.calls("pin_message"),
        );

        let refused = fx.agent.handle(backup()).await.unwrap_err();
        assert_eq!(refused.message, NEWER_DRIVE, "older list: {older}");

        ok(
            &fx.agent,
            RequestBody::Unmount {
                drive: drive.id.clone(),
            },
        )
        .await;
        fx.mounter.mounted.lock().unwrap().clear();
        let restore = RequestBody::RestoreCatalog {
            drive: drive.id.clone(),
        };
        let refused = fx.agent.handle(restore).await.unwrap_err();
        assert_eq!(refused.message, NEWER_DRIVE, "older list: {older}");

        // another PC, with nothing of the drive yet
        let other = tempfile::tempdir().unwrap();
        let paths = Paths::new(other.path().join("agent"));
        let (second, _mounter) = build(&paths, &fx.transport, fast());
        second.start().await;
        let request = RequestBody::AddDrive(AddDrive {
            name: "v".into(),
            channel: Some(channel.id),
            options: opts("Y:"),
        });
        let ResponseBody::Drive(adopted) = ok(&second, request).await else {
            panic!()
        };
        let mounting = RequestBody::Mount {
            drive: adopted.id.clone(),
        };
        let refused = second.handle(mounting).await.unwrap_err();
        assert_eq!(refused.message, NEWER_DRIVE, "older list: {older}");
        assert!(!paths.volume_dir(&adopted.id).join("catalog.db").exists());
        assert_eq!(
            (
                fx.transport.message_ids(channel.id),
                fx.transport.calls("pin_message"),
            ),
            before
        );
        second.shutdown().await;
        fx.agent.shutdown().await;
    }
}

#[tokio::test]
async fn a_pc_keeps_unsent_files_under_a_newer_list_and_sends_them_once_it_can_be_read() {
    for synced in [false, true] {
        let mut timings = fast();
        timings.remote_check_every = Duration::from_millis(100);
        let fx = fixture(timings, true).await;
        let drive = add(&fx.agent, "v", "X:").await;
        let other = add(&fx.agent, "other", "Y:").await;
        mount(&fx.agent, &drive.id).await;
        mount(&fx.agent, &other.id).await;
        let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
        let mut events = fx.agent.subscribe();
        if synced {
            let request = RequestBody::SetDriveSync {
                drive: drive.id.clone(),
                enabled: true,
            };
            ok(&fx.agent, request).await;
            // in the change log before the newer list is there
            loop {
                if let Ok(Event::Sync(status)) = events.recv().await
                    && status.on
                    && status.remote_check_succeeded
                {
                    break;
                }
            }
        }
        let channel = drive_channel(&fx.paths, &drive.id);
        let newer = pin_newer(&fx.transport, channel).await;
        told_to_update(&mut events).await;
        let messages = fx.transport.message_ids(channel.id);

        write_file(&volume, "/later.txt", b"made while held").await;
        volume.mkdir("/later").unwrap();
        // several looks at the channel and many upload passes
        tokio::time::sleep(Duration::from_millis(600)).await;

        assert_eq!(fx.transport.message_ids(channel.id), messages, "{synced}");
        assert!(volume.stats().unwrap().queue.pending_bytes > 0);
        if synced {
            assert!(!volume.sync_pending().unwrap().is_empty());
        }
        assert_eq!(newer_notices(&mut events), 0, "said once");
        // the other drive of the account is not held
        let request = RequestBody::SnapshotNow {
            drive: other.id.clone(),
        };
        ok(&fx.agent, request).await;

        fx.transport.unpin_for_test(channel.id, newer);
        settled(&fx.agent, &drive.id).await;
        assert!(fx.transport.message_ids(channel.id).len() > messages.len());
        fx.agent.shutdown().await;
    }
}

#[tokio::test]
async fn a_pc_deletes_no_remote_part_while_the_list_is_newer() {
    let mut timings = fast();
    timings.remote_check_every = Duration::from_millis(100);
    let fx = fixture(timings, true).await;
    let drive = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let channel = drive_channel(&fx.paths, &drive.id);
    let empty = fx.transport.message_ids(channel.id);
    write_file(&volume, "/a.txt", b"first").await;
    settled(&fx.agent, &drive.id).await;
    let mut first = fx.transport.message_ids(channel.id);
    first.retain(|id| !empty.contains(id));
    assert_eq!(first.len(), 1);
    drop(volume);
    ok(
        &fx.agent,
        RequestBody::Unmount {
            drive: drive.id.clone(),
        },
    )
    .await;
    fx.mounter.mounted.lock().unwrap().clear();
    // replaced while nothing was collecting: the first part now waits to be deleted
    let storage = TelegramStorage::new(
        fx.transport.clone(),
        channel,
        StorageConfig::default(),
        CancellationToken::new(),
    );
    let local = Volume::open(
        &fx.paths.volume_dir(&drive.id),
        Arc::new(storage),
        VolumeConfig::default(),
    )
    .unwrap();
    overwrite(&local, "/a.txt", b"second").await;
    local.run_uploads(1).await.unwrap();
    assert!(local.stats().unwrap().queue.obsolete_parts > 0);
    drop(local);
    let newer = pin_newer(&fx.transport, channel).await;
    let mut events = fx.agent.subscribe();

    mount(&fx.agent, &drive.id).await;
    tokio::time::sleep(Duration::from_millis(600)).await;

    assert!(fx.transport.message_ids(channel.id).contains(&first[0]));
    assert_eq!(newer_notices(&mut events), 1);
    fx.transport.unpin_for_test(channel.id, newer);
    eventually("the replaced part to be deleted", || async {
        !fx.transport.message_ids(channel.id).contains(&first[0])
    })
    .await;
    fx.agent.shutdown().await;
}

/// With the RAM write buffer, what cannot be sent is kept on disk when the drive stops: the
/// update that sends it closes TeleFS.
#[tokio::test]
async fn a_ram_buffer_drive_stops_under_a_newer_list_and_keeps_its_unsent_file() {
    let mut timings = fast();
    timings.remote_check_every = Duration::from_millis(100);
    let fx = fixture(timings, true).await;
    let mode = RequestBody::SetWriteMode {
        mode: WriteMode::SaveSsd,
        buffer_limit_mb: 8,
        upload_part_size_mb: None,
    };
    ok(&fx.agent, mode).await;
    let drive = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    let channel = drive_channel(&fx.paths, &drive.id);
    let mut events = fx.agent.subscribe();
    let newer = pin_newer(&fx.transport, channel).await;
    told_to_update(&mut events).await;
    write_file(&volume, "/later.txt", b"made while held").await;
    drop(volume);
    let messages = fx.transport.message_ids(channel.id);

    ok(
        &fx.agent,
        RequestBody::Unmount {
            drive: drive.id.clone(),
        },
    )
    .await;
    assert_eq!(fx.transport.message_ids(channel.id), messages);

    fx.mounter.mounted.lock().unwrap().clear();
    fx.transport.unpin_for_test(channel.id, newer);
    mount(&fx.agent, &drive.id).await;
    settled(&fx.agent, &drive.id).await;
    assert!(fx.transport.message_ids(channel.id).len() > messages.len());
    fx.agent.shutdown().await;
}

/// A drive with its catalog on disk, to be mounted again: nothing has read its file list then.
async fn unmounted_drive(fx: &Fx, synced: bool) -> DriveInfo {
    let drive = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &drive.id).await;
    if synced {
        let mut events = fx.agent.subscribe();
        let request = RequestBody::SetDriveSync {
            drive: drive.id.clone(),
            enabled: true,
        };
        ok(&fx.agent, request).await;
        loop {
            if let Ok(Event::Sync(status)) = events.recv().await
                && status.on
                && status.remote_check_succeeded
            {
                break;
            }
        }
    }
    let request = RequestBody::Unmount {
        drive: drive.id.clone(),
    };
    ok(&fx.agent, request).await;
    fx.mounter.mounted.lock().unwrap().clear();
    drive
}

#[tokio::test]
async fn a_drive_with_nothing_to_send_does_not_ask_for_the_file_list() {
    let fx = fixture(fast(), true).await;
    let drive = unmounted_drive(&fx, false).await;
    let reads = fx.transport.calls("pinned_messages");

    mount(&fx.agent, &drive.id).await;
    // many upload passes
    tokio::time::sleep(Duration::from_millis(500)).await;

    assert_eq!(fx.transport.calls("pinned_messages"), reads);
    fx.agent.shutdown().await;
}

#[tokio::test]
async fn a_flood_wait_on_the_first_read_of_the_file_list_is_waited_out() {
    for synced in [false, true] {
        let fx = fixture(fast(), true).await;
        let drive = unmounted_drive(&fx, synced).await;
        let flood = TgError::rpc(420, "FLOOD_WAIT", Some(2));
        fx.transport.fail_next("pinned_messages", 1, flood);
        let reads = fx.transport.calls("pinned_messages");

        mount(&fx.agent, &drive.id).await;
        let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
        // a change for the log, and a file to send
        volume.mkdir("/new").unwrap();
        write_file(&volume, "/a.txt", b"waits").await;
        eventually("the file list to be asked for", || async {
            fx.transport.calls("pinned_messages") > reads
        })
        .await;
        tokio::time::sleep(Duration::from_secs(1)).await;

        assert_eq!(fx.transport.calls("pinned_messages"), reads + 1, "{synced}");
        let queue = volume.stats().unwrap().queue;
        assert_eq!((queue.queued, queue.retries), (1, 0), "{synced}");
        settled(&fx.agent, &drive.id).await;
        fx.agent.shutdown().await;
    }
}

#[tokio::test]
async fn a_queued_file_goes_once_the_file_list_can_be_read() {
    let fx = fixture(fast(), true).await;
    let drive = unmounted_drive(&fx, false).await;
    let offline = TgError::Io("offline".into());
    fx.transport.fail_next("pinned_messages", 6, offline);
    let reads = fx.transport.calls("pinned_messages");

    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/a.txt", b"waits").await;
    tokio::time::sleep(Duration::from_millis(500)).await;

    // each failed read waits longer than the one before
    assert!(fx.transport.calls("pinned_messages") - reads <= 5);
    settled(&fx.agent, &drive.id).await;
    assert_eq!(fx.transport.calls("pinned_messages"), reads + 7);
    assert_eq!(volume.stats().unwrap().queue.retries, 0);
    fx.agent.shutdown().await;
}
