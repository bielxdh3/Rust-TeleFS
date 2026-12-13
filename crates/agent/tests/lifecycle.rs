//! Agent lifecycle against `FakeTransport` and a fake mounter: nothing is mounted, no network.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telefs_agent::config::Paths;
use telefs_agent::mounter::{MountHandle, Mounter};
use telefs_agent::{Agent, AgentDeps, Timings};
use telefs_core::crypto::KdfParams;
use telefs_core::storage::MemoryStorage;
use telefs_core::volume::{Volume, VolumeConfig};
use telefs_ipc::conn::{Client, ClientError, Handler, serve_connection};
use telefs_ipc::protocol::*;
use telefs_telegram::secrets::{ApiCreds, MemorySecretStore};
use telefs_telegram::snapshot::SnapshotStore;
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use telefs_telegram::testing::FakeTransport;
use telefs_telegram::transport::{ChannelRef, LoginToken, Transport};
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
}

struct FakeHandle {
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
}

impl Mounter<TelegramStorage<FakeTransport>> for FakeMounter {
    fn mount(&self, volume: Vol, o: &DriveOptions) -> Result<Box<dyn MountHandle>, String> {
        let flag = Arc::new(AtomicBool::new(false));
        self.mounted
            .lock()
            .unwrap()
            .push((o.mount_point.clone(), volume, flag.clone()));
        Ok(Box::new(FakeHandle {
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

    fn shutdown_ack_sent(&self) {
        self.agent.shutdown_ack_sent();
    }
}

fn fast() -> Timings {
    Timings {
        tick: Duration::from_millis(20),
        snapshot_every: Duration::from_secs(3600),
        purge_every: Duration::from_secs(3600),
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
            api_id: 1,
            api_hash: "h".into(),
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

fn opts(mp: &str) -> DriveOptions {
    DriveOptions {
        mount_point: mp.into(),
        label: "TeleFS".into(),
        cache_limit: 1 << 30,
        auto_mount: false,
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
    let end = Instant::now() + Duration::from_secs(20);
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

    fx.agent.shutdown().await;
    assert!(
        fx.mounter.mounted.lock().unwrap()[0]
            .2
            .load(Ordering::SeqCst),
        "unmounted on shutdown"
    );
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
async fn adopting_an_existing_channel_requires_restore_before_mount() {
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
    assert_eq!(mount_error, Some(ErrorCode::Conflict));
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
    fx.transport.set_latency(Duration::from_millis(300));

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
    let (returned_before_snapshot, unmount_result) =
        match tokio::time::timeout(Duration::from_millis(50), &mut unmount).await {
            Ok(result) => (true, result.unwrap()),
            Err(_) => (false, unmount.await.unwrap()),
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
            password: Secret::new("pw1"),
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
            old: Secret::new("pw1"),
            new: Secret::new("pw2"),
        },
    )
    .await;
    assert_eq!(
        a2.handle(RequestBody::UnlockDrive {
            drive: d.id.clone(),
            password: Secret::new("pw1")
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
            password: Secret::new("pw2"),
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
            password: Secret::new("pw2"),
        },
    )
    .await;
    mount(&a3, &d.id).await;
    assert_eq!(
        a3.handle(RequestBody::SetEncryption {
            drive: d.id.clone(),
            enabled: false,
            password: Secret::default()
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
            password: Secret::new("pw"),
        },
    )
    .await;

    let agent = fx.agent.clone();
    let drive = d.id.clone();
    let unlock = tokio::spawn(async move {
        agent
            .handle(RequestBody::UnlockDrive {
                drive,
                password: Secret::new("pw"),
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
            .drive_dir(&d.id)
            .join("vol")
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
async fn remove_drive_keeps_local_files_and_requires_unmount() {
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
    ok(
        &fx.agent,
        RequestBody::RemoveDrive {
            drive: d.id.clone(),
        },
    )
    .await;
    assert!(
        fx.paths.drive_dir(&d.id).join("vol").exists(),
        "unconfirmed data must not be deleted with the registration"
    );
    let ResponseBody::Drives { drives: l } = ok(&fx.agent, RequestBody::ListDrives).await else {
        panic!()
    };
    assert!(l.is_empty());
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
        .call(RequestBody::Diagnostics { max_lines: 10 })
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
            cache_limit: 12345,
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
    assert_eq!(c.cache_limit, 12345);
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
    mount(&fx.agent, &d.id).await;
    fx.transport.set_latency(Duration::from_millis(700));
    *fx.mounter.unmount_delay.lock().unwrap() = Duration::from_millis(10);
    let unmounted = fx.mounter.mounted.lock().unwrap()[0].2.clone();

    eventually("the snapshot upload to start", || async {
        fx.transport.calls("send_document") > 0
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
    fx.agent.shutdown().await;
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
    let d = add(&fx.agent, "v", "X:").await;
    mount(&fx.agent, &d.id).await;
    let vol = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&vol, "/early.txt", b"early").await;
    settled(&fx.agent, &d.id).await;
    ok(
        &fx.agent,
        RequestBody::SnapshotNow {
            drive: d.id.clone(),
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
    let root = fx.paths.drive_dir(&d.id).join("vol");
    std::fs::create_dir_all(root.join("catalog.db.before-restore").join("x")).unwrap();
    let e = fx
        .agent
        .handle(RequestBody::RestoreCatalog {
            drive: d.id.clone(),
        })
        .await
        .expect_err("the backup could not be made");
    assert_eq!(e.code, ErrorCode::Internal);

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
            Secret::new("pw")
        } else {
            Secret::default()
        },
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
            password: Secret::new("pw"),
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
            password: Secret::new("pw"),
        },
    )
    .await;
    assert_eq!(
        restarted
            .handle(RequestBody::SetEncryption {
                drive: d.id,
                enabled: false,
                password: Secret::default(),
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
