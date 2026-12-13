//! Agent lifecycle against `FakeTransport` and a fake mounter: nothing is mounted, no network.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telefs_agent::config::Paths;
use telefs_agent::mounter::{MountHandle, Mounter};
use telefs_agent::{Agent, AgentDeps, Timings};
use telefs_core::crypto::KdfParams;
use telefs_core::volume::Volume;
use telefs_ipc::conn::{Client, ClientError, Handler, serve_connection};
use telefs_ipc::protocol::*;
use telefs_telegram::secrets::{ApiCreds, MemorySecretStore};
use telefs_telegram::storage::TelegramStorage;
use telefs_telegram::testing::FakeTransport;

type Vol = Volume<TelegramStorage<FakeTransport>>;
type Ag = Agent<FakeTransport, FakeMounter>;
type MountedRec = (String, Vol, Arc<AtomicBool>);

#[derive(Clone, Default)]
struct FakeMounter {
    mounted: Arc<Mutex<Vec<MountedRec>>>,
}

struct FakeHandle {
    point: String,
    unmounted: Arc<AtomicBool>,
}

impl MountHandle for FakeHandle {
    fn mount_point(&self) -> String {
        self.point.clone()
    }

    fn unmount(&mut self, _t: Duration) -> bool {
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
        }))
    }
}

struct Fx {
    _dir: tempfile::TempDir,
    paths: Paths,
    transport: Arc<FakeTransport>,
    mounter: FakeMounter,
    agent: Arc<Ag>,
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

async fn settled(a: &Ag, id: &str) {
    let id = id.to_owned();
    eventually("the drive uploads to be confirmed", || async {
        let ResponseBody::Transfers { transfers } = ok(
            a,
            RequestBody::Transfers {
                drive: Some(id.clone()),
            },
        )
        .await
        else {
            return false;
        };
        transfers.first().is_some_and(|transfer| {
            transfer.stats.pending_bytes == 0
                && transfer.stats.staged == 0
                && transfer.stats.queued == 0
                && transfer.stats.uploading == 0
        })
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
    let root = paths.drive_dir(&adopted.id).join("vol");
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
            }
        )
        .await,
        ResponseBody::ImportedChat(ImportedChatInfo {
            id: chat.channel.id,
            title: "Archive".into(),
            kind: ChatKind::Channel,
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
        }
    );
    assert_eq!(
        ok(&fx.agent, RequestBody::ListImportedChats).await,
        ResponseBody::ImportedChats {
            drives: vec![ImportedChatInfo {
                id: chat.channel.id,
                title: "Archive".into(),
                kind: ChatKind::Channel,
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
            }],
        }
    );
    fx.agent.shutdown().await;
    restarted.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn snapshot_interval_setting_updates_the_live_scheduler_and_survives_restart() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "scheduled", "X:").await;
    mount(&fx.agent, &drive.id).await;
    let baseline = fx.transport.calls("send_text");

    let updated = ok(
        &fx.agent,
        RequestBody::SetSnapshotInterval {
            drive: drive.id.clone(),
            interval_secs: 300,
        },
    )
    .await;
    assert!(matches!(
        updated,
        ResponseBody::Drive(DriveInfo {
            snapshot_interval_secs: 300,
            ..
        })
    ));
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(299)).await;
    tokio::task::yield_now().await;
    assert_eq!(fx.transport.calls("send_text"), baseline);
    tokio::time::advance(Duration::from_secs(1)).await;
    eventually("the configured snapshot interval", || async {
        fx.transport.calls("send_text") > baseline
    })
    .await;
    fx.agent.shutdown().await;

    let (restarted, _) = build(&fx.paths, &fx.transport, fast());
    let ResponseBody::Drives { drives } = ok(&restarted, RequestBody::ListDrives).await else {
        panic!()
    };
    assert_eq!(drives[0].snapshot_interval_secs, 300);
    restarted.shutdown().await;
}

#[tokio::test]
async fn imported_chat_metadata_is_removed_when_the_telegram_account_logs_out() {
    let owner = fixture(fast(), true).await;
    let chat = owner
        .transport
        .seed_channel("Private references", "read-only source");
    assert!(matches!(
        ok(
            &owner.agent,
            RequestBody::ImportChat {
                chat_id: chat.channel.id,
            },
        )
        .await,
        ResponseBody::ImportedChat(_)
    ));
    let imported_file = owner.paths.imported_chats_file();
    assert!(imported_file.exists());

    assert!(matches!(
        ok(&owner.agent, RequestBody::AuthLogout).await,
        ResponseBody::Auth(AuthInfo::LoggedOut)
    ));
    assert!(!imported_file.exists());
    assert!(matches!(
        owner
            .agent
            .handle(RequestBody::ListImportedChats)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Unauthenticated
    ));
    owner.agent.shutdown().await;
}

#[tokio::test]
async fn an_import_finishing_after_logout_does_not_restore_account_scoped_metadata() {
    let owner = fixture(fast(), true).await;
    let chat = owner
        .transport
        .seed_channel("Private references", "read-only source");
    let initial_reads = owner.transport.calls("list_dialogs");
    owner.transport.set_latency(Duration::from_millis(100));

    let agent = owner.agent.clone();
    let import = tokio::spawn(async move {
        agent
            .handle(RequestBody::ImportChat {
                chat_id: chat.channel.id,
            })
            .await
    });
    eventually("the in-flight selected-chat lookup", || async {
        owner.transport.calls("list_dialogs") > initial_reads
    })
    .await;

    // Let the in-flight lookup finish only after logout has removed the session and metadata.
    owner.transport.set_latency(Duration::ZERO);
    assert!(matches!(
        ok(&owner.agent, RequestBody::AuthLogout).await,
        ResponseBody::Auth(AuthInfo::LoggedOut)
    ));
    let imported_file = owner.paths.imported_chats_file();
    assert!(!imported_file.exists());

    let result = import.await.unwrap();
    assert!(matches!(
        result,
        Err(ErrorBody {
            code: ErrorCode::Unauthenticated,
            ..
        })
    ));
    assert!(!imported_file.exists());
    owner.agent.shutdown().await;
}

#[tokio::test]
async fn imported_chat_names_are_not_listed_without_a_telegram_session() {
    let fx = fixture(fast(), false).await;
    let error = fx
        .agent
        .handle(RequestBody::ListImportedChats)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unauthenticated);
    fx.agent.shutdown().await;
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
async fn folder_channel_mapping_rejects_groups_without_saving_a_route() {
    let owner = fixture(fast(), true).await;
    let drive = add(&owner.agent, "shared", "X:").await;
    let group = owner.transport.seed_group("not a channel");

    let error = owner
        .agent
        .handle(RequestBody::SetFolderChannel {
            drive: drive.id.clone(),
            folder: "/Archive".into(),
            chat_id: Some(group.id),
        })
        .await
        .unwrap_err();

    assert_eq!(error.code, ErrorCode::BadRequest);
    let mappings = match ok(
        &owner.agent,
        RequestBody::ListFolderChannels {
            drive: drive.id.clone(),
        },
    )
    .await
    {
        ResponseBody::FolderChannels { mappings, .. } => mappings,
        other => panic!("{other:?}"),
    };
    assert!(mappings.is_empty());
    owner.agent.shutdown().await;
}

#[tokio::test]
async fn folder_channel_history_has_a_safe_entry_limit() {
    let owner = fixture(fast(), true).await;
    let drive = add(&owner.agent, "bounded", "X:").await;
    owner.agent.shutdown().await;

    let path = owner.paths.drives_file();
    let mut records = telefs_agent::drive::load_drives(&path).unwrap();
    records[0].known_channels = (0..telefs_telegram::snapshot::MAX_ROUTING_ENTRIES)
        .map(|index| telefs_telegram::transport::ChannelRef {
            id: 50_000 + index as i64,
            access_hash: 60_000 + index as i64,
        })
        .collect();
    telefs_agent::drive::save_drives(&path, &records).unwrap();
    let channel = owner
        .transport
        .seed_channel("Another archive", "user-owned")
        .channel;

    let (agent, _) = build(&owner.paths, &owner.transport, fast());
    agent.start().await;
    let error = agent
        .handle(RequestBody::SetFolderChannel {
            drive: drive.id.clone(),
            folder: "/Archive".into(),
            chat_id: Some(channel.id),
        })
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::TooLarge);
    agent.shutdown().await;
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

#[tokio::test]
async fn encryption_cannot_be_disabled_after_encrypted_files_have_been_written() {
    let fx = fixture(fast(), true).await;
    let drive = add(&fx.agent, "secret", "X:").await;
    ok(
        &fx.agent,
        RequestBody::SetEncryption {
            drive: drive.id.clone(),
            enabled: true,
            password: Secret::new("pw1"),
        },
    )
    .await;
    mount(&fx.agent, &drive.id).await;
    let volume = fx.mounter.mounted.lock().unwrap()[0].1.clone();
    write_file(&volume, "/secret.txt", b"encrypted data").await;
    settled(&fx.agent, &drive.id).await;
    ok(
        &fx.agent,
        RequestBody::Unmount {
            drive: drive.id.clone(),
        },
    )
    .await;

    let error = fx
        .agent
        .handle(RequestBody::SetEncryption {
            drive: drive.id,
            enabled: false,
            password: Secret::default(),
        })
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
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
