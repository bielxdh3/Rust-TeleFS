use super::*;
use telefs_telegram::auth::AuthError;

#[test]
fn every_category_is_reached_by_each_of_its_extensions_and_mime_types() {
    let extensions: [(&str, &str); 6] = [
        (
            "Programs",
            "exe msi dll sys bat cmd ps1 sh appx msix apk deb rpm dmg pkg",
        ),
        ("Archives", "zip rar 7z tar gz tgz bz2 xz zst cab iso"),
        (
            "Photos",
            "png jpg jpeg gif bmp webp tif tiff heic heif avif",
        ),
        ("Videos", "mp4 m4v mov avi mkv webm wmv mpeg mpg 3gp"),
        ("Music", "mp3 wav flac aac m4a ogg opus wma alac"),
        (
            "Documents",
            "pdf txt md rtf csv tsv doc docx xls xlsx ppt pptx odt ods odp epub",
        ),
    ];
    for (category, list) in extensions {
        for extension in list.split_whitespace() {
            for name in [
                format!("file.{extension}"),
                format!("FILE.{}", extension.to_uppercase()),
            ] {
                assert_eq!(document_category(&name, None), category, "{name}");
            }
        }
    }
    for (category, mime) in [
        ("Programs", "application/x-msdownload"),
        ("Programs", "application/vnd.microsoft.portable-executable"),
        ("Archives", "application/zip"),
        ("Archives", "application/x-7z-compressed"),
        ("Archives", "application/x-rar-compressed"),
        ("Photos", "IMAGE/PNG"),
        ("Videos", "video/quicktime"),
        ("Music", "audio/ogg"),
        ("Documents", "text/plain"),
        ("Documents", "application/pdf"),
        ("Documents", "application/msword"),
        (
            "Documents",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ),
        ("Other", "application/octet-stream"),
    ] {
        assert_eq!(document_category("unnamed", Some(mime)), category, "{mime}");
    }
    for name in ["unnamed", "blob.data", "trailing."] {
        assert_eq!(document_category(name, None), "Other", "{name}");
    }
}

#[test]
fn imported_documents_are_categorized_by_mime_and_safe_file_name() {
    assert_eq!(document_category("photo.bin", Some("image/jpeg")), "Photos");
    assert_eq!(document_category("photo.jpg", None), "Photos");
    assert_eq!(document_category("clip.mp4", None), "Videos");
    assert_eq!(document_category("track.mp3", None), "Music");
    assert_eq!(document_category("installer.exe", None), "Programs");
    assert_eq!(document_category("backup.zip", None), "Archives");
    assert_eq!(
        document_category("guide.pdf", Some("application/pdf")),
        "Documents"
    );
    assert_eq!(document_category("blob.data", None), "Other");
    assert_eq!(safe_remote_file_name("..\\outside.exe", 42), "outside.exe");
    assert_eq!(safe_remote_file_name("../", 42), "file-42");
}

#[test]
fn duplicate_remote_file_names_get_stable_message_id_suffixes() {
    let documents = [
        ChatDocument {
            message_id: 3,
            name: "report.pdf".into(),
            size: 1,
            mime_type: Some("application/pdf".into()),
            telefs_owned: false,
        },
        ChatDocument {
            message_id: 2,
            name: "report.pdf".into(),
            size: 1,
            mime_type: Some("application/pdf".into()),
            telefs_owned: false,
        },
        ChatDocument {
            message_id: 4,
            name: "report (3).pdf".into(),
            size: 1,
            mime_type: Some("application/pdf".into()),
            telefs_owned: false,
        },
    ];

    let (_, files) = remote_tree_entries(-1001, &documents);
    let paths: std::collections::BTreeSet<_> = files.into_iter().map(|file| file.path).collect();
    assert_eq!(paths.len(), 3);
    assert!(paths.contains("Documents/report (3).pdf"));
    assert!(paths.contains("Documents/report (2).pdf"));
    assert!(!paths.contains("Documents/report.pdf"));
}

#[test]
fn build_suffix_is_part_of_the_displayed_agent_version() {
    assert_eq!(agent_version_with_suffix("1.0.0", "r"), "1.0.0-r");
    assert_eq!(agent_version_with_suffix("1.0.0", "s"), "1.0.0-s");
}

#[test]
fn the_displayed_agent_version_carries_the_short_commit() {
    assert_eq!(with_commit("1.2.0-r".into(), "86678f9"), "1.2.0-r 86678f9");
    assert_eq!(with_commit("1.2.0-r".into(), ""), "1.2.0-r");
    let built = env!("TELEFS_BUILD_COMMIT");
    assert!(
        built.len() <= 7 && built.chars().all(|c| c.is_ascii_hexdigit()),
        "{built}"
    );
}

#[test]
fn a_deletion_is_reported_once_with_its_total() {
    let mut pending = 0;
    assert_eq!(finished_deletions(&mut pending, 0), None);
    assert_eq!(finished_deletions(&mut pending, 3), None);
    assert_eq!(finished_deletions(&mut pending, 2), None);
    assert_eq!(finished_deletions(&mut pending, 0), Some(5));
    assert_eq!(finished_deletions(&mut pending, 0), None);
}

#[test]
fn upload_diagnostics_count_only_parts_waiting_to_start() {
    let files = [
        CoreUploadFileProgress {
            node: 1,
            publication_id: [1; 16],
            path: "/private/a".into(),
            name: "a".into(),
            size: 10,
            part_size_bytes: 1,
            total_parts: 10,
            confirmed_parts: 3,
            in_flight_parts: 2,
            started_at_ms: Some(1),
            finished_at_ms: None,
            bytes_sent: 5,
            state: CoreUploadFileState::Sending,
            retries: 0,
            error: None,
            pack: None,
        },
        CoreUploadFileProgress {
            node: 2,
            publication_id: [2; 16],
            path: "/private/b".into(),
            name: "b".into(),
            size: 4,
            part_size_bytes: 1,
            total_parts: 4,
            confirmed_parts: 0,
            in_flight_parts: 0,
            started_at_ms: None,
            finished_at_ms: None,
            bytes_sent: 0,
            state: CoreUploadFileState::Queued,
            retries: 0,
            error: None,
            pack: None,
        },
        CoreUploadFileProgress {
            node: 3,
            publication_id: [3; 16],
            path: "/private/c".into(),
            name: "c".into(),
            size: 5,
            part_size_bytes: 1,
            total_parts: 5,
            confirmed_parts: 5,
            in_flight_parts: 0,
            started_at_ms: None,
            finished_at_ms: Some(2),
            bytes_sent: 5,
            state: CoreUploadFileState::Confirmed,
            retries: 0,
            error: None,
            pack: None,
        },
    ];

    assert_eq!(queued_upload_parts(&files), 9);
}

#[test]
fn upload_diagnostics_rate_uses_confirmed_bytes_over_the_sample_interval() {
    assert_eq!(
        confirmed_upload_mb_s(25_000_000, Duration::from_secs(5)),
        5.0
    );
    assert_eq!(confirmed_upload_mb_s(10, Duration::ZERO), 0.0);
}

#[test]
fn a_qr_sign_in_stopped_on_purpose_shows_no_failure() {
    // Switching to the phone tab cancels the QR run; that is not a failure.
    assert_eq!(qr_failure_notice(&AuthError::Cancelled), None);
}

#[test]
fn a_real_qr_failure_is_still_reported() {
    assert_eq!(
        qr_failure_notice(&AuthError::QrTimeout).as_deref(),
        Some("QR login: the QR code was not scanned in time")
    );
}

/// One drive's budget standing for the drives: it takes the saved size as it is.
impl SizeBuffers for Arc<RamBudget> {
    fn size(&self, settings: WriteSettings) {
        self.set_limit(u64::from(settings.buffer_limit_mb) << 20);
    }
}

#[test]
fn write_mode_requests_that_race_leave_the_saved_preference_and_the_budget_agreeing() {
    let settings = Mutex::new(WriteSettings {
        mode: WriteMode::SaveSsd,
        buffer_limit_mb: 1024,
    });
    let budget = RamBudget::new(1024 << 20);
    let (paused_tx, paused_rx) = std::sync::mpsc::channel();
    let (resume_tx, resume_rx) = std::sync::mpsc::channel::<()>();
    std::thread::scope(|scope| {
        let first = scope.spawn(|| {
            // the first request stops after it saves its preference, before it sizes the budget
            WRITE_MODE_GAP.with(|gap| {
                *gap.borrow_mut() = Some(Box::new(move || {
                    paused_tx.send(()).unwrap();
                    resume_rx.recv().unwrap();
                }));
            });
            store_write_mode(&settings, &budget, WriteMode::SaveSsd, 512);
        });
        paused_rx.recv().unwrap();
        // a second request runs meanwhile: it finishes now, or waits until the first is done
        let second = scope.spawn(|| store_write_mode(&settings, &budget, WriteMode::SaveSsd, 2048));
        let deadline = Instant::now() + Duration::from_secs(2);
        while !second.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        resume_tx.send(()).unwrap();
        first.join().unwrap();
        second.join().unwrap();
    });
    let saved = *lock(&settings);
    assert_eq!(
        budget.limit(),
        u64::from(saved.buffer_limit_mb) << 20,
        "the budget follows the preference that was saved last"
    );
    assert_eq!(saved.buffer_limit_mb, 2048);
}

#[test]
fn imported_names_are_valid_catalog_components_with_their_suffixes() {
    use telefs_core::path::validate_component;
    for title in [
        "a".repeat(300),
        "\u{1f4c1}".repeat(240),
        format!("{}. tail", "b".repeat(214)),
        "CONIN$".into(),
        "com\u{b9}.txt".into(),
    ] {
        let chat = ImportedChatInfo {
            id: i64::MIN,
            title: title.clone(),
            kind: ChatKind::Group,
            options: Default::default(),
        };
        let root = imported_chat_root("Canais", &chat);
        let folder = root.strip_prefix("/Canais/").unwrap();
        validate_component(folder).unwrap_or_else(|error| panic!("{title:?}: {error}"));

        // the same name twice: both get a message id suffix
        let document = |message_id| ChatDocument {
            message_id,
            name: title.clone(),
            size: 1,
            mime_type: None,
            telefs_owned: false,
        };
        let (_, files) = remote_tree_entries(1, &[document(i32::MAX - 1), document(i32::MAX)]);
        for file in files {
            let (_, name) = file.path.split_once('/').unwrap();
            validate_component(name).unwrap_or_else(|error| panic!("{title:?}: {error}"));
        }
    }
}

#[test]
fn logout_reset_does_not_replace_cancelled_auth_after_shutdown_closes_gate() {
    let request_gate = std::sync::Arc::new(RequestGate::new());
    let auth_cancellation = std::sync::Mutex::new(tokio_util::sync::CancellationToken::new());
    let reset = AuthCancellationReset {
        auth_cancellation: &auth_cancellation,
        request_gate: &request_gate,
    };

    request_gate.close();
    lock(&auth_cancellation).cancel();
    drop(reset);

    assert!(
        request_gate.enter().is_none(),
        "shutdown admitted a request after closing the gate"
    );
    assert!(
        lock(&auth_cancellation).is_cancelled(),
        "logout reset replaced shutdown cancellation"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn disabling_sync_stops_active_and_queued_passes_before_they_publish_or_read() {
    use telefs_telegram::storage::StorageConfig;
    use telefs_telegram::testing::FakeTransport;

    let dir = tempfile::tempdir().unwrap();
    let transport = Arc::new(FakeTransport::new());
    let channel = transport
        .seed_channel("volume", "telefs-volume:1:test")
        .channel;
    let storage = TelegramStorage::new(
        transport.clone(),
        channel,
        StorageConfig::default(),
        CancellationToken::new(),
    );
    let volume = Volume::open(
        &dir.path().join("volume"),
        Arc::new(storage.clone()),
        telefs_core::volume::VolumeConfig::default(),
    )
    .unwrap();
    volume.mkdir("/pending").unwrap();

    let sync_file = dir.path().join("sync");
    std::fs::write(&sync_file, "on\nPC-A").unwrap();
    let ctx = SnapCtx {
        id: "d1".into(),
        secrets: Arc::new(telefs_telegram::secrets::MemorySecretStore::new()),
        volume: volume.clone(),
        storage,
        sync_send_gate: SyncSendGate::new(true),
        key: None,
        drive_dir: dir.path().join("drive"),
        tmp: dir.path().join("tmp"),
        ledger: dir.path().join("snapshots.json"),
        cursor_file: dir.path().join("snapshot-state.json"),
        hint_file: dir.path().join("hint.txt"),
        pending_publish_file: dir.path().join("snapshot-publish.pending.json"),
        conflicts: dir.path().join("conflicts"),
        lock: Arc::new(AsyncMutex::new(())),
        routing: Arc::new(Mutex::new(RemoteRouting::default())),
        sync_file: sync_file.clone(),
        cancel: CancellationToken::new(),
    };

    let publishes_before = transport.calls("send_document");
    let (reached, release) = transport.pause_next_call("history_after");
    let first_ctx = ctx.clone();
    let first = tokio::spawn(async move { first_ctx.sync().await });
    reached.notified().await;

    let (started, started_rx) = tokio::sync::oneshot::channel();
    let queued_ctx = ctx.clone();
    let queued = tokio::spawn(async move {
        let _ = started.send(());
        queued_ctx.sync().await
    });
    started_rx.await.unwrap();

    let tmp = sync_file.with_extension("tmp");
    std::fs::write(&tmp, "off\nPC-A").unwrap();
    std::fs::rename(tmp, &sync_file).unwrap();
    release.notify_one();

    first.await.unwrap().unwrap();
    queued.await.unwrap().unwrap();

    assert_eq!(
        transport.calls("history_after"),
        1,
        "the queued pass must recheck sync after acquiring the pass lock"
    );
    assert_eq!(
        transport.calls("send_document"),
        publishes_before,
        "a pass must not publish after sync is turned off"
    );
    assert!(!volume.sync_pending().unwrap().is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn sync_off_while_waiting_for_upload_slot_does_not_start_document_send() {
    use telefs_telegram::testing::FakeTransport;

    let dir = tempfile::tempdir().unwrap();
    let transport = Arc::new(FakeTransport::new());
    let channel = transport
        .seed_channel("volume", "telefs-volume:1:test")
        .channel;
    let storage = TelegramStorage::new(
        transport.clone(),
        channel,
        StorageConfig::default(),
        CancellationToken::new(),
    );
    let volume = Volume::open(
        &dir.path().join("volume"),
        Arc::new(storage.clone()),
        telefs_core::volume::VolumeConfig::default(),
    )
    .unwrap();
    volume.mkdir("/pending").unwrap();

    let sync_file = dir.path().join("sync");
    std::fs::write(&sync_file, "on\nPC-A").unwrap();
    let ctx = SnapCtx {
        id: "d1".into(),
        secrets: Arc::new(telefs_telegram::secrets::MemorySecretStore::new()),
        volume: volume.clone(),
        storage,
        sync_send_gate: SyncSendGate::new(true),
        key: None,
        drive_dir: dir.path().join("drive"),
        tmp: dir.path().join("tmp"),
        ledger: dir.path().join("snapshots.json"),
        cursor_file: dir.path().join("snapshot-state.json"),
        hint_file: dir.path().join("hint.txt"),
        pending_publish_file: dir.path().join("snapshot-publish.pending.json"),
        conflicts: dir.path().join("conflicts"),
        lock: Arc::new(AsyncMutex::new(())),
        routing: Arc::new(Mutex::new(RemoteRouting::default())),
        sync_file: sync_file.clone(),
        cancel: CancellationToken::new(),
    };

    let slots = transport.upload_slots();
    let count = u32::try_from(slots.available_permits()).unwrap();
    assert!(count > 0, "the fake upload pool starts with free slots");
    let occupied = slots.acquire_many_owned(count).await.unwrap();
    let publishes_before = transport.calls("send_document");
    let mut pass = Box::pin(ctx.sync());
    let waiting_for_slot = std::future::poll_fn(|cx| {
        std::task::Poll::Ready(matches!(pass.as_mut().poll(cx), std::task::Poll::Pending))
    })
    .await;

    assert!(
        waiting_for_slot,
        "the sync pass waits for the occupied slot"
    );
    assert!(transport.calls("history_after") > 0);
    assert!(transport.calls("find_document_by_marker") > 0);
    assert_eq!(transport.calls("save_file_part"), 0);

    std::fs::write(&sync_file, "off\nPC-A").unwrap();
    ctx.sync_send_gate.close();
    drop(occupied);
    let _ = pass.await;

    assert_eq!(
        transport.calls("send_document"),
        publishes_before,
        "sync disabled while part preparation waited for a slot"
    );
    assert!(!volume.sync_pending().unwrap().is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn sync_off_while_part_send_is_suspended_does_not_start_document_send() {
    use telefs_telegram::testing::FakeTransport;

    let dir = tempfile::tempdir().unwrap();
    let transport = Arc::new(FakeTransport::new());
    let channel = transport
        .seed_channel("volume", "telefs-volume:1:test")
        .channel;
    let storage = TelegramStorage::new(
        transport.clone(),
        channel,
        StorageConfig::default(),
        CancellationToken::new(),
    );
    let volume = Volume::open(
        &dir.path().join("volume"),
        Arc::new(storage.clone()),
        telefs_core::volume::VolumeConfig::default(),
    )
    .unwrap();
    volume.mkdir("/pending").unwrap();

    let sync_file = dir.path().join("sync");
    std::fs::write(&sync_file, "on\nPC-A").unwrap();
    let ctx = SnapCtx {
        id: "d1".into(),
        secrets: Arc::new(telefs_telegram::secrets::MemorySecretStore::new()),
        volume: volume.clone(),
        storage,
        sync_send_gate: SyncSendGate::new(true),
        key: None,
        drive_dir: dir.path().join("drive"),
        tmp: dir.path().join("tmp"),
        ledger: dir.path().join("snapshots.json"),
        cursor_file: dir.path().join("snapshot-state.json"),
        hint_file: dir.path().join("hint.txt"),
        pending_publish_file: dir.path().join("snapshot-publish.pending.json"),
        conflicts: dir.path().join("conflicts"),
        lock: Arc::new(AsyncMutex::new(())),
        routing: Arc::new(Mutex::new(RemoteRouting::default())),
        sync_file: sync_file.clone(),
        cancel: CancellationToken::new(),
    };

    let publishes_before = transport.calls("send_document");
    let (reached, release) = transport.pause_next_call("save_file_part");
    let pass_ctx = ctx.clone();
    let pass = tokio::spawn(async move { pass_ctx.sync().await });
    reached.notified().await;

    std::fs::write(&sync_file, "off\nPC-A").unwrap();
    ctx.sync_send_gate.close();
    release.notify_one();
    let _ = pass.await.unwrap();

    assert_eq!(
        transport.calls("send_document"),
        publishes_before,
        "sync disabled while a prepared part was suspended"
    );
    assert!(!volume.sync_pending().unwrap().is_empty());
}

struct NoMount;

impl MountHandle for NoMount {
    fn mount_point(&self) -> String {
        "T:".into()
    }

    fn unmount(&mut self, _timeout: Duration) -> bool {
        true
    }

    fn set_capacity(&mut self, _bytes: u64) {}
}

impl<S: telefs_core::storage::RemoteStorage> Mounter<S> for NoMount {
    fn mount(
        &self,
        _volume: Volume<S>,
        _options: &DriveOptions,
    ) -> Result<Box<dyn MountHandle>, String> {
        Ok(Box::new(NoMount))
    }
}

type FakeAgent = Agent<telefs_telegram::testing::FakeTransport, NoMount>;
type FakeDrive = Drive<telefs_telegram::testing::FakeTransport>;

/// One signed-in agent with one unmounted drive, a folder to route and a channel to route it to.
struct Routed {
    dir: tempfile::TempDir,
    agent: Arc<FakeAgent>,
    drive: Arc<FakeDrive>,
    folder: telefs_core::catalog::Node,
    spare: ChannelRef,
    chosen: ChannelRoute,
}

impl Routed {
    async fn new() -> Self {
        use telefs_telegram::testing::FakeTransport;

        let dir = tempfile::tempdir().unwrap();
        let transport = Arc::new(FakeTransport::new());
        transport.set_authorized(true);
        let primary = transport.seed_channel("volume", "telefs-volume:1:test");
        let spare = transport.seed_channel("spare", "").channel;
        let chosen = transport.seed_channel("chosen", "").channel;
        let agent = Agent::new(AgentDeps {
            transport,
            creds: ApiCreds {
                api_id: 12345,
                api_hash: "0123456789abcdef0123456789abcdef".into(),
            },
            secrets: Arc::new(telefs_telegram::secrets::MemorySecretStore::new()),
            mounter: NoMount,
            paths: Paths::new(dir.path().join("agent")),
            timings: Timings::default(),
        })
        .unwrap();
        agent.start().await;
        let rec: DriveRecord = serde_json::from_value(serde_json::json!({
            "id": "d1",
            "name": "d1",
            "channel_id": primary.channel.id,
            "access_hash": primary.channel.access_hash,
            "options": {
                "mount_point": "T:",
                "label": "d1",
                "cache_limit": 1u64 << 30,
                "auto_mount": false,
            },
            "encrypted": false,
        }))
        .unwrap();
        let drive = Arc::new(Drive::new(rec, None));
        lock(&agent.drives).insert("d1".into(), drive.clone());

        let storage = TelegramStorage::new(
            agent.transport.clone(),
            primary.channel,
            StorageConfig::default(),
            CancellationToken::new(),
        );
        let names = Volume::open(
            &dir.path().join("names"),
            Arc::new(storage),
            telefs_core::volume::VolumeConfig::default(),
        )
        .unwrap();
        let folder = names.mkdir("/docs").unwrap();
        let chosen = ChannelRoute {
            dialog_id: agent.transport.dialog_id(chosen),
            channel: chosen,
            node_id: Some(folder.id),
        };
        Self {
            dir,
            agent,
            drive,
            folder,
            spare,
            chosen,
        }
    }

    fn choose(&self) -> impl Future<Output = Result<(), ErrorBody>> + '_ {
        self.agent
            .apply_folder_route(&self.drive, &self.folder, "docs", Some(self.chosen))
    }

    /// The channel an upload into the routed folder goes to.
    async fn upload_channel(&self, storage: &TelegramStorage<impl Transport>) -> ChannelRef {
        use telefs_core::storage::RemoteStorage;

        let folder = format!("node:{}|docs", self.folder.id);
        let sent = storage
            .put_part_to(Some(folder), 1, &b"x"[..])
            .await
            .unwrap();
        telefs_telegram::storage::decode_ref(&sent).unwrap().0
    }
}

/// A route change that only lets the drive read from one more channel, saved and installed
/// like any other.
async fn keep_channel(
    agent: &FakeAgent,
    drive: &Arc<FakeDrive>,
    channel: ChannelRef,
) -> Result<(), ErrorBody> {
    agent.change_routes(drive, |rec| {
        rec.known_channels.push(channel);
        Some(())
    })?;
    apply_routes(drive).await;
    Ok(())
}

/// Run a future up to its next wait.
async fn step<F: Future>(future: &mut std::pin::Pin<Box<F>>) {
    let waiting =
        std::future::poll_fn(|cx| std::task::Poll::Ready(future.as_mut().poll(cx).is_pending()))
            .await;
    assert!(waiting, "the step was expected to wait");
}

#[tokio::test(flavor = "current_thread")]
async fn keeping_a_channel_does_not_reinstall_routes_older_than_a_manual_choice() {
    let fx = Routed::new().await;
    let storage = TelegramStorage::new(
        fx.agent.transport.clone(),
        FakeAgent::channel_of(&lock(&fx.drive.rec)),
        StorageConfig::default(),
        CancellationToken::new(),
    );
    let mut run = fx.drive.run.lock().await;
    run.storage = Some(storage.clone());
    let mut keep = Box::pin(keep_channel(&fx.agent, &fx.drive, fx.spare));
    step(&mut keep).await;
    let mut choice = Box::pin(fx.choose());
    step(&mut choice).await;
    drop(run);

    // only the older step has run by now
    keep.await.unwrap();
    assert_eq!(fx.upload_channel(&storage).await, fx.chosen.channel);
    choice.await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn a_mount_that_waited_uses_the_route_chosen_meanwhile() {
    let fx = Routed::new().await;
    let lifecycle = fx.drive.lifecycle.lock().await;
    let mut mount = Box::pin(fx.agent.do_mount(&fx.drive, false));
    step(&mut mount).await;
    fx.choose().await.unwrap();
    drop(lifecycle);
    mount.await.unwrap();

    let storage = fx.drive.run.lock().await.storage.clone().unwrap();
    assert_eq!(fx.upload_channel(&storage).await, fx.chosen.channel);
}

#[test]
fn a_mount_does_not_overwrite_a_route_chosen_while_it_opened_the_volume() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let fx = Routed::new().await;
        // a catalog already on disk, and a view left to remove once it is open
        let root = fx.dir.path().join("agent").join("drives");
        assert!(fx.agent.paths.drive_dir("d1").starts_with(root));
        let storage = TelegramStorage::new(
            fx.agent.transport.clone(),
            fx.spare,
            StorageConfig::default(),
            CancellationToken::new(),
        );
        drop(
            Volume::open(
                &fx.agent.paths.volume_dir("d1"),
                Arc::new(storage),
                telefs_core::volume::VolumeConfig::default(),
            )
            .unwrap(),
        );
        lock(&fx.drive.rec)
            .pending_remote_view_removals
            .push("/Canais/gone".into());

        // the only blocking thread is taken: opening the volume waits for it
        let (release, held) = std::sync::mpsc::channel::<()>();
        let blocker = tokio::task::spawn_blocking(move || held.recv());
        let mut mount = Box::pin(fx.agent.do_mount(&fx.drive, false));
        step(&mut mount).await;
        let mut choice = Box::pin(fx.choose());
        step(&mut choice).await;
        release.send(()).unwrap();
        blocker.await.unwrap().unwrap();
        // together: the mount reports the drive after the change, which waits its turn first
        let (mounted, chosen) = tokio::join!(mount, choice);
        mounted.unwrap();
        chosen.unwrap();

        let saved = load_drives(&fx.agent.paths.drives_file()).unwrap();
        for record in [lock(&fx.drive.rec).clone(), saved[0].clone()] {
            assert_eq!(
                record
                    .folder_channels
                    .get("docs")
                    .map(|route| route.channel),
                Some(fx.chosen.channel)
            );
            assert!(record.pending_remote_view_removals.is_empty());
        }
    });
}

#[tokio::test(flavor = "current_thread")]
async fn a_failed_route_change_keeps_the_channels_kept_while_it_saved() {
    let fx = Routed::new().await;
    let (agent, drive) = (fx.agent.clone(), fx.drive.clone());
    let (spare, chosen) = (fx.spare, fx.chosen.channel);
    let primary = FakeAgent::channel_of(&lock(&fx.drive.rec));
    let storage = TelegramStorage::new(
        fx.agent.transport.clone(),
        primary,
        StorageConfig::default(),
        CancellationToken::new(),
    );
    fx.drive.run.lock().await.storage = Some(storage.clone());
    FAILING_SAVE.with(|step| {
        *step.borrow_mut() = Some(Box::new(move || {
            // nothing holds the drive, so keeping completes without waiting
            assert!(lock(&drive.rec).folder_channels.is_empty());
            for channel in [spare, chosen] {
                let keep = std::pin::pin!(keep_channel(&agent, &drive, channel));
                let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
                assert!(matches!(keep.poll(&mut cx), std::task::Poll::Ready(Ok(()))));
            }
            err(ErrorCode::Internal, "save failed")
        }));
    });
    assert!(fx.choose().await.is_err());
    // the choice was reported as not made: uploads stay where they went before
    assert_eq!(fx.upload_channel(&storage).await, primary);

    let saved = load_drives(&fx.agent.paths.drives_file()).unwrap();
    for record in [lock(&fx.drive.rec).clone(), saved[0].clone()] {
        assert_eq!(record.known_channels, [spare, chosen]);
        assert!(record.folder_channels.is_empty());
        assert!(record.pending_remote_view_removals.is_empty());
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_failed_catalog_restore_does_not_let_anyone_else_save_its_routes() {
    let fx = Routed::new().await;
    fx.choose().await.unwrap();
    fx.agent.do_mount(&fx.drive, false).await.unwrap();
    let volume = fx.drive.run.lock().await.volume.clone().unwrap();
    volume.mkdir("/kept").unwrap();
    fx.agent.snapshot_now("d1").await.unwrap();
    drop(volume);
    fx.agent
        .handle(RequestBody::Unmount { drive: "d1".into() })
        .await
        .unwrap();
    // since that snapshot the person removed the route
    fx.agent
        .apply_folder_route(&fx.drive, &fx.folder, "docs", None)
        .await
        .unwrap();

    let (agent, drive, spare) = (fx.agent.clone(), fx.drive.clone(), fx.spare);
    FAILING_SAVE.with(|step| {
        *step.borrow_mut() = Some(Box::new(move || {
            assert!(lock(&drive.rec).folder_channels.is_empty());
            // saves at once; installing waits for the restore
            let keep = std::pin::pin!(keep_channel(&agent, &drive, spare));
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(keep.poll(&mut cx).is_pending());
            err(ErrorCode::Internal, "save failed")
        }));
    });
    assert!(fx.agent.restore_catalog("d1").await.is_err());

    let saved = load_drives(&fx.agent.paths.drives_file()).unwrap();
    for record in [lock(&fx.drive.rec).clone(), saved[0].clone()] {
        assert!(record.folder_channels.is_empty());
        assert!(record.known_channels.contains(&spare));
    }
}

/// A drive whose last snapshot routes `docs`, and whose route the person removed since.
async fn routed_since_the_snapshot() -> Routed {
    let fx = Routed::new().await;
    fx.choose().await.unwrap();
    fx.agent.do_mount(&fx.drive, false).await.unwrap();
    let volume = fx.drive.run.lock().await.volume.clone().unwrap();
    volume.mkdir("/kept").unwrap();
    fx.agent.snapshot_now("d1").await.unwrap();
    drop(volume);
    fx.agent
        .handle(RequestBody::Unmount { drive: "d1".into() })
        .await
        .unwrap();
    fx.agent
        .apply_folder_route(&fx.drive, &fx.folder, "docs", None)
        .await
        .unwrap();
    fx
}

#[tokio::test(flavor = "current_thread")]
async fn a_catalog_restore_that_could_not_save_its_routes_is_not_left_to_be_applied() {
    let fx = routed_since_the_snapshot().await;
    FAILING_SAVE.with(|step| {
        *step.borrow_mut() = Some(Box::new(|| err(ErrorCode::Internal, "save failed")));
    });
    assert!(fx.agent.restore_catalog("d1").await.is_err());

    let root = fx.agent.paths.volume_dir("d1");
    assert!(!pending_restore_path(&root).exists());
    assert!(!pending_catalog_path(&root).exists());
    fx.agent.do_mount(&fx.drive, false).await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn a_failed_catalog_install_never_shows_the_routes_of_the_snapshot() {
    let fx = routed_since_the_snapshot().await;
    let root = fx.agent.paths.volume_dir("d1");
    std::fs::create_dir_all(root.join("catalog.db.before-restore").join("in the way")).unwrap();
    let query = query_before_install(&fx, || ());

    assert!(fx.agent.restore_catalog("d1").await.is_err());

    assert_no_routes_seen(&query).await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_failed_catalog_install_keeps_a_route_chosen_while_it_ran() {
    let fx = routed_since_the_snapshot().await;
    let root = fx.agent.paths.volume_dir("d1");
    // the current catalog cannot be set aside, so installing the restored one fails
    std::fs::create_dir_all(root.join("catalog.db.before-restore").join("in the way")).unwrap();

    let other = ChannelRoute {
        dialog_id: fx.agent.transport.dialog_id(fx.spare),
        channel: fx.spare,
        node_id: Some(fx.folder.id),
    };
    let (agent, drive, folder) = (fx.agent.clone(), fx.drive.clone(), fx.folder.clone());
    let choosing_drive = fx.drive.clone();
    let runtime = tokio::runtime::Handle::current();
    let later = Arc::new(Mutex::new(None));
    let choosing = later.clone();
    BEFORE_INSTALL.with(|step| {
        *step.borrow_mut() = Some(Box::new(move || {
            // if a change can be saved now, it is made now; if not, as soon as it can be
            let free = agent.persist.try_lock().is_ok();
            let choice = std::thread::spawn(move || {
                runtime.block_on(agent.apply_folder_route(&drive, &folder, "docs", Some(other)))
            });
            if free {
                // saved at once; installing it in the storage waits for the restore
                while !choice.is_finished()
                    && lock(&choosing_drive.rec)
                        .folder_channels
                        .get("docs")
                        .is_none_or(|route| route.channel != other.channel)
                {
                    std::thread::yield_now();
                }
            }
            *lock(&choosing) = Some(choice);
        }));
    });
    assert!(fx.agent.restore_catalog("d1").await.is_err());
    let choice = lock(&later).take().unwrap();
    tokio::task::spawn_blocking(move || choice.join().unwrap())
        .await
        .unwrap()
        .unwrap();

    let saved = load_drives(&fx.agent.paths.drives_file()).unwrap();
    for record in [lock(&fx.drive.rec).clone(), saved[0].clone()] {
        assert_eq!(
            record
                .folder_channels
                .get("docs")
                .map(|route| route.channel),
            Some(fx.spare)
        );
    }
}

type FolderQuery = std::pin::Pin<Box<dyn Future<Output = Result<ResponseBody, ErrorBody>>>>;

/// Has a folder query start between the provisional routes being saved and the install being
/// tried, then runs `then`. The query waits for the drive; `assert_no_routes_seen` reads it.
fn query_before_install(
    fx: &Routed,
    then: impl FnOnce() + 'static,
) -> std::rc::Rc<std::cell::RefCell<Option<FolderQuery>>> {
    let started = std::rc::Rc::new(std::cell::RefCell::new(None));
    let (slot, agent) = (started.clone(), fx.agent.clone());
    BEFORE_INSTALL.with(|step| {
        *step.borrow_mut() = Some(Box::new(move || {
            let mut query: FolderQuery =
                Box::pin(async move { agent.list_folder_channels("d1").await });
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(query.as_mut().poll(&mut cx).is_pending());
            *slot.borrow_mut() = Some(query);
            then();
        }));
    });
    started
}

async fn assert_no_routes_seen(started: &std::cell::RefCell<Option<FolderQuery>>) {
    let query = started.borrow_mut().take().unwrap();
    let ResponseBody::FolderChannels { mappings, .. } = query.await.unwrap() else {
        panic!("not a folder list");
    };
    assert!(mappings.is_empty(), "{mappings:?}");
}

/// No local catalog, and a backup whose routes the saved record no longer has.
async fn about_to_recover_the_catalog_on_mount() -> Routed {
    let fx = routed_since_the_snapshot().await;
    std::fs::remove_dir_all(fx.agent.paths.volume_dir("d1")).unwrap();
    fx
}

fn assert_routes_of_before_the_recovery(fx: &Routed) {
    let saved = load_drives(&fx.agent.paths.drives_file()).unwrap();
    for record in [lock(&fx.drive.rec).clone(), saved[0].clone()] {
        assert!(record.folder_channels.is_empty());
    }
    assert!(
        !fx.agent
            .paths
            .drive_dir("d1")
            .join("vol/catalog.db")
            .exists()
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_mount_that_cannot_save_the_recovered_cursor_keeps_the_saved_routes() {
    let fx = about_to_recover_the_catalog_on_mount().await;
    let cursor = fx
        .agent
        .paths
        .drive_dir("d1")
        .join(telefs_core::upgrade::BACKUP_CURSOR);
    let _ = std::fs::remove_file(&cursor);
    std::fs::create_dir(&cursor).unwrap();

    assert!(fx.agent.do_mount(&fx.drive, false).await.is_err());

    assert_routes_of_before_the_recovery(&fx);
}

#[tokio::test(flavor = "current_thread")]
async fn a_mount_that_cannot_install_the_recovered_catalog_keeps_the_saved_routes() {
    let fx = about_to_recover_the_catalog_on_mount().await;
    let staged = fx.agent.paths.tmp_dir().join("restore-d1.db");
    let query = query_before_install(&fx, move || std::fs::remove_file(staged).unwrap());

    assert!(fx.agent.do_mount(&fx.drive, false).await.is_err());

    assert_no_routes_seen(&query).await;
    assert_routes_of_before_the_recovery(&fx);
    // nothing is left that stops the next try
    fx.agent.do_mount(&fx.drive, false).await.unwrap();
    let saved = load_drives(&fx.agent.paths.drives_file()).unwrap();
    assert!(saved[0].folder_channels.contains_key("docs"));
}

#[tokio::test(flavor = "current_thread")]
async fn a_drive_still_in_the_folder_of_1_2_is_not_removed() {
    let fx = about_to_recover_the_catalog_on_mount().await;
    let previous = fx.agent.paths.drive_dir("d1").join("vol-v28");
    std::fs::create_dir_all(&previous).unwrap();
    std::fs::write(previous.join("catalog.db"), b"not upgraded").unwrap();

    let error = fx
        .agent
        .handle(RequestBody::RemoveDrive { drive: "d1".into() })
        .await
        .unwrap_err();

    assert!(
        error.message.contains("not upgraded yet"),
        "{}",
        error.message
    );
    assert!(previous.join("catalog.db").exists());
}

#[tokio::test(flavor = "current_thread")]
async fn a_mount_recovers_a_catalog_left_empty_by_a_power_loss() {
    let fx = about_to_recover_the_catalog_on_mount().await;
    let root = fx.agent.paths.volume_dir("d1");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("catalog.db"), b"").unwrap();

    fx.agent.do_mount(&fx.drive, false).await.unwrap();

    let volume = fx.drive.run.lock().await.volume.clone().unwrap();
    assert!(volume.list("/").unwrap().iter().any(|n| n.name == "kept"));
}

#[tokio::test(flavor = "current_thread")]
async fn an_empty_catalog_is_not_a_local_drive_to_mount_before_the_login_is_confirmed() {
    let fx = about_to_recover_the_catalog_on_mount().await;
    // the next start of the app: the stored session is still being checked
    let agent = Agent::new(AgentDeps {
        transport: fx.agent.transport.clone(),
        creds: ApiCreds {
            api_id: 12345,
            api_hash: "0123456789abcdef0123456789abcdef".into(),
        },
        secrets: Arc::new(telefs_telegram::secrets::MemorySecretStore::new()),
        mounter: NoMount,
        paths: Paths::new(fx.dir.path().join("agent")),
        timings: Timings::default(),
    })
    .unwrap();
    let catalog = agent.paths.volume_dir("d1").join("catalog.db");
    std::fs::create_dir_all(catalog.parent().unwrap()).unwrap();
    std::fs::write(&catalog, b"").unwrap();

    let error = agent.do_mount(&fx.drive, true).await.unwrap_err();

    assert_eq!(error.code, ErrorCode::Unauthenticated);
}

#[tokio::test(flavor = "current_thread")]
async fn a_catalog_restore_keeps_a_channel_kept_while_the_snapshot_was_downloading() {
    let fx = routed_since_the_snapshot().await;
    let root = fx.agent.paths.volume_dir("d1");
    let journal = Arc::new(Mutex::new(Vec::new()));
    let (seen, path) = (journal.clone(), pending_restore_path(&root));
    BEFORE_INSTALL.with(|step| {
        *step.borrow_mut() = Some(Box::new(move || {
            *lock(&seen) = std::fs::read(path).unwrap();
        }));
    });

    let (reached, release) = fx.agent.transport.pause_next_call("pinned_messages");
    let mut restore = Box::pin(fx.agent.restore_catalog("d1"));
    tokio::select! {
        _ = &mut restore => panic!("the download was expected to wait"),
        () = reached.notified() => {}
    }
    keep_channel(&fx.agent, &fx.drive, fx.spare).await.unwrap();
    release.notify_one();
    restore.await.unwrap();

    let kept = [fx.chosen.channel, fx.spare];
    // what a restart would apply, had the agent stopped before installing
    let pending: PendingRestore = serde_json::from_slice(&lock(&journal)).unwrap();
    assert_eq!(pending.known_channels, kept);
    let saved = load_drives(&fx.agent.paths.drives_file()).unwrap();
    for record in [lock(&fx.drive.rec).clone(), saved[0].clone()] {
        assert_eq!(record.known_channels, kept);
        // and the routes of the snapshot are back
        assert_eq!(
            record
                .folder_channels
                .get("docs")
                .map(|route| route.channel),
            Some(fx.chosen.channel)
        );
    }
    assert_eq!(lock(&fx.drive.routing).known_channels, kept);
}

#[tokio::test(flavor = "current_thread")]
async fn a_drive_with_local_files_beside_an_empty_catalog_is_not_removed() {
    let fx = about_to_recover_the_catalog_on_mount().await;
    let root = fx.agent.paths.volume_dir("d1");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("catalog.db"), b"").unwrap();
    std::fs::write(root.join("kept-data"), b"only copy").unwrap();

    let error = fx.agent.remove_drive("d1").await.unwrap_err();

    assert!(error.message.contains("incomplete"), "{}", error.message);
    assert!(root.join("kept-data").exists());
}

#[tokio::test(flavor = "current_thread")]
async fn a_drive_that_only_has_an_empty_catalog_can_be_removed() {
    let fx = about_to_recover_the_catalog_on_mount().await;
    let root = fx.agent.paths.volume_dir("d1");
    std::fs::remove_dir_all(&root).ok();
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("catalog.db"), b"").unwrap();

    fx.agent.remove_drive("d1").await.unwrap();

    assert!(!root.exists());
}

#[test]
fn installing_over_an_empty_catalog_keeps_the_earlier_backup() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("catalog.db"), b"").unwrap();
    std::fs::write(root.join("catalog.db.before-restore"), b"the backup").unwrap();
    std::fs::write(root.join("staged"), b"restored").unwrap();

    install_catalog(root, &root.join("staged")).unwrap();

    assert_eq!(std::fs::read(root.join("catalog.db")).unwrap(), b"restored");
    assert_eq!(
        std::fs::read(root.join("catalog.db.before-restore")).unwrap(),
        b"the backup"
    );
}

#[test]
fn an_empty_conflict_copy_is_written_again() {
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("remote-none-abc");
    std::fs::create_dir_all(&copy).unwrap();
    std::fs::write(copy.join("catalog.db"), b"").unwrap();
    let routing = RemoteRouting {
        folder_channels: BTreeMap::new(),
        known_channels: Vec::new(),
    };

    save_conflict_copy(
        dir.path(),
        None,
        None,
        "abc",
        "hash",
        b"catalog",
        0,
        0,
        0,
        routing,
    )
    .unwrap();

    assert_eq!(std::fs::read(copy.join("catalog.db")).unwrap(), b"catalog");
}

/// This PC's record of the routes is older than an encrypted list published since.
#[tokio::test]
async fn an_encrypted_list_published_since_this_pc_last_had_it_is_not_known() {
    use telefs_core::crypto::{KdfParams, MemoryKeyStore, create_key};

    let fx = Routed::new().await;
    let primary = lock(&fx.drive.rec).clone();
    let storage = TelegramStorage::new(
        fx.agent.transport.clone(),
        ChannelRef {
            id: primary.channel_id,
            access_hash: primary.access_hash,
        },
        StorageConfig::default(),
        CancellationToken::new(),
    );
    // this PC has had the drive open
    Volume::open(
        &fx.agent.paths.volume_dir("d1"),
        Arc::new(storage.clone()),
        telefs_core::volume::VolumeConfig::default(),
    )
    .map(drop)
    .unwrap();
    let kdf = KdfParams {
        memory_kib: 8,
        iterations: 1,
        parallelism: 1,
    };
    let key = create_key(&MemoryKeyStore::new(), "password", kdf).unwrap();
    let store = SnapshotStore::new(storage, Some(key));
    store.publish(b"catalog", 0).await.unwrap();
    let (restored, _) = store.latest().await.unwrap().unwrap();
    let cursor = SnapshotCursor {
        head_message_id: Some(restored),
        ..SnapshotCursor::default()
    };
    let file = fx.agent.paths.drive_dir("d1").join(BACKUP_CURSOR);
    save_snapshot_cursor(&file, &cursor).unwrap();
    let answer = || fx.agent.used_by_another("target", fx.spare.id);
    assert_eq!(answer().await.unwrap(), OtherUse::Unused);
    store.publish(b"catalog", 0).await.unwrap();
    assert_eq!(answer().await.unwrap(), OtherUse::Unknown);
}

/// A mounted drive with one backup made, and what its ledger holds after it.
async fn backed_up() -> (Routed, Ledger) {
    let fx = Routed::new().await;
    fx.agent.do_mount(&fx.drive, false).await.unwrap();
    fx.agent.snapshot_now("d1").await.unwrap();
    let ledger = Ledger::load(&fx.agent.ledger_path("d1"));
    assert_eq!(ledger.pending, None);
    (fx, ledger)
}

/// Sync is switched on while the catalog is exported, so that export is not published.
fn turn_sync_on_during_the_export(fx: &Routed) {
    let file = sync_file(&fx.agent.paths.drive_dir("d1"));
    AFTER_EXPORT.with(|step| {
        *step.borrow_mut() = Some(Box::new(move || {
            std::fs::write(file, "on\nthis-pc").unwrap()
        }));
    });
}

/// Regression: a backup given up after its export left the retention floor lowered, which held
/// back the deletion of replaced parts until a later backup.
#[tokio::test(flavor = "current_thread")]
async fn a_backup_postponed_after_the_export_puts_the_ledger_back() {
    let (fx, before) = backed_up().await;
    turn_sync_on_during_the_export(&fx);

    let refused = fx.agent.snapshot_now("d1").await.unwrap_err();

    assert!(
        refused.message.starts_with("backup postponed"),
        "{refused:?}"
    );
    assert_eq!(Ledger::load(&fx.agent.ledger_path("d1")), before);
}

#[tokio::test(flavor = "current_thread")]
async fn a_backup_postponed_after_the_export_keeps_an_older_pending_one() {
    let (fx, mut before) = backed_up().await;
    before.pending = Some(7);
    before.save(&fx.agent.ledger_path("d1")).unwrap();
    turn_sync_on_during_the_export(&fx);

    assert!(fx.agent.snapshot_now("d1").await.is_err());

    assert_eq!(Ledger::load(&fx.agent.ledger_path("d1")), before);
}

#[tokio::test(flavor = "current_thread")]
async fn a_backup_whose_export_fails_puts_the_ledger_back() {
    let (fx, before) = backed_up().await;
    let tmp = fx.agent.paths.tmp_dir();
    std::fs::remove_dir_all(&tmp).unwrap();
    std::fs::write(&tmp, b"in the way").unwrap();

    assert!(fx.agent.snapshot_now("d1").await.is_err());

    assert_eq!(Ledger::load(&fx.agent.ledger_path("d1")), before);
}

#[tokio::test(flavor = "current_thread")]
async fn a_backup_that_cannot_note_its_publication_puts_the_ledger_back() {
    let (fx, before) = backed_up().await;
    let note = fx
        .agent
        .paths
        .drive_dir("d1")
        .join("backup-pending-v30.json.tmp");
    std::fs::create_dir_all(note).unwrap();

    assert!(fx.agent.snapshot_now("d1").await.is_err());

    assert_eq!(Ledger::load(&fx.agent.ledger_path("d1")), before);
}

/// Another PC moved the head while this backup was uploading: nothing of it became the head.
#[tokio::test(flavor = "current_thread")]
async fn a_backup_overtaken_by_another_head_puts_the_ledger_back() {
    let (fx, before) = backed_up().await;
    let primary = FakeAgent::channel_of(&lock(&fx.drive.rec));
    let other = telefs_telegram::snapshot::SnapshotStore::new(
        TelegramStorage::new(
            fx.agent.transport.clone(),
            primary,
            StorageConfig::default(),
            CancellationToken::new(),
        ),
        None,
    );
    let (reached, release) = fx.agent.transport.pause_next_call("save_file_part");
    let mut backup = Box::pin(fx.agent.snapshot_now("d1"));
    tokio::select! {
        _ = &mut backup => panic!("the upload was expected to wait"),
        () = reached.notified() => {}
    }
    other.publish(b"another PC", 1).await.unwrap();
    release.notify_one();

    assert!(backup.await.is_err());

    assert_eq!(Ledger::load(&fx.agent.ledger_path("d1")), before);
}

#[test]
fn an_unreadable_daily_marker_is_not_taken_for_no_history() {
    let dir = tempfile::tempdir().unwrap();
    assert!(read_if_there(&dir.path().join("none")).unwrap().is_none());
    // reading a folder fails with something other than "not found"
    assert!(read_if_there(dir.path()).is_err());
}

/// A mounted drive's context whose sync setting cannot be read: a folder is in the file's place.
async fn unreadable_sync_setting() -> (Routed, SnapCtx<telefs_telegram::testing::FakeTransport>) {
    let (fx, _) = backed_up().await;
    let ctx = fx.agent.snap_ctx(&fx.drive, &*fx.drive.run.lock().await);
    std::fs::create_dir_all(sync_file(&fx.agent.paths.drive_dir("d1"))).unwrap();
    (fx, ctx.unwrap())
}

#[tokio::test(flavor = "current_thread")]
async fn an_unreadable_sync_setting_fails_the_pass_instead_of_reading_as_off() {
    let (_fx, ctx) = unreadable_sync_setting().await;
    // "disabled" would run the deletions that sync holds back
    assert!(ctx.sync().await.is_err());
    assert!(ctx.sync_status("d1", false).is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn an_unreadable_sync_setting_gives_a_backup_no_position() {
    let (_fx, ctx) = unreadable_sync_setting().await;
    assert!(ctx.sync_position_for_snapshot().is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn an_unreadable_sync_setting_takes_no_conflict_copy() {
    let (_fx, ctx) = unreadable_sync_setting().await;
    let other = telefs_telegram::snapshot::SnapshotStore::new(ctx.storage.clone(), None)
        .with_sync_position(Some(0));
    other.publish(b"another PC", 1).await.unwrap();
    let latest = other.latest().await.unwrap();

    assert!(ctx.preserve_if_stale(latest).await.is_err());
}

/// Regression: settings that could not be read were taken for none, so the person's write mode and
/// buffer were replaced by the defaults. A folder in the file's place stands for a file that
/// cannot be read; a damaged one is no better.
#[tokio::test(flavor = "current_thread")]
async fn unreadable_or_damaged_write_settings_stop_the_start() {
    use telefs_telegram::testing::FakeTransport;

    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("agent"));
    let start = || {
        Agent::new(AgentDeps {
            transport: Arc::new(FakeTransport::new()),
            creds: ApiCreds {
                api_id: 12345,
                api_hash: "0123456789abcdef0123456789abcdef".into(),
            },
            secrets: Arc::new(telefs_telegram::secrets::MemorySecretStore::new()),
            mounter: NoMount,
            paths: paths.clone(),
            timings: Timings::default(),
        })
    };
    let file = paths.ui_settings_file();
    std::fs::create_dir_all(&file).unwrap();
    assert!(start().is_err());

    std::fs::remove_dir(&file).unwrap();
    std::fs::write(&file, b"{").unwrap();
    assert!(start().is_err());

    std::fs::remove_file(&file).unwrap();
    assert!(start().is_ok());
}

/// Regression: a ledger that could not be read was taken for unknown, and publishing saved that
/// over the real one. A folder in the file's place stands for a file that cannot be read.
#[test]
fn an_unreadable_ledger_is_not_saved_back_as_unknown() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        Ledger::try_load(&dir.path().join("none")),
        Ok(Ledger::unknown())
    );
    assert!(Ledger::try_load(dir.path()).is_err());
}

#[test]
fn rows_cut_to_fit_one_frame_are_totalled() {
    let row = |node: u64, state, finished_at_ms| UploadFileProgress {
        node,
        publication_id: [1; 16],
        path: "p".repeat(1_000),
        name: "n".into(),
        size: 100,
        part_size_bytes: 25,
        total_parts: 4,
        confirmed_parts: 1,
        in_flight_parts: 0,
        started_at_ms: None,
        finished_at_ms,
        bytes_sent: 25,
        state,
        retries: 1,
        error: None,
    };
    // either half alone is over one frame, so rows of both are cut
    let half = (telefs_ipc::frame::MAX_FRAME / 1_000) as u64;
    let files = (0..half)
        .map(|node| row(node, UploadFileState::Queued, None))
        .chain((half..2 * half).map(|node| row(node, UploadFileState::Confirmed, Some(0))))
        .collect();
    let mut drives = [DriveUploadProgress {
        drive: "d1".into(),
        stats: Default::default(),
        files,
        sample: UploadThroughputSample {
            sampled_at_ms: 0,
            bytes_per_sec: 0,
        },
        confirmed_today: 0,
        telegram_wait_secs: 0,
        omitted: Default::default(),
        transfer_since_ms: None,
        packs: Vec::new(),
    }];

    fit_one_frame(&mut drives, 0);

    let [drive] = &drives;
    assert!(serde_json::to_vec(drive).unwrap().len() < telefs_ipc::frame::MAX_FRAME);
    let mut all = drive.omitted;
    for file in &drive.files {
        all.add(file, 0);
    }
    assert_eq!(all.files, 2 * half);
    assert_eq!(all.active, half);
    assert_eq!(all.finished_files, half);
    assert_eq!(all.total_bytes, 200 * half);
    assert_eq!(all.sent_bytes, 125 * half);
    assert_eq!(all.queued_parts, 3 * half);
    assert_eq!(all.retrying, half);
}

/// Regression: waiting rows were left out of a full frame before finished ones.
#[test]
fn a_full_frame_drops_finished_rows_before_waiting_ones() {
    let row = |node: u64, state| UploadFileProgress {
        node,
        publication_id: [1; 16],
        path: "p".repeat(1_000),
        name: "n".into(),
        size: 100,
        part_size_bytes: 25,
        total_parts: 4,
        confirmed_parts: 0,
        in_flight_parts: 0,
        started_at_ms: None,
        finished_at_ms: None,
        bytes_sent: 0,
        state,
        retries: 0,
        error: None,
    };
    let frame = (telefs_ipc::frame::MAX_FRAME / 1_000) as u64;
    let waiting = frame / 2;
    let files = (0..frame)
        .map(|node| row(node, UploadFileState::Confirmed))
        .chain((frame..frame + waiting).map(|node| row(node, UploadFileState::Queued)))
        .collect();
    let mut drives = [DriveUploadProgress {
        drive: "d1".into(),
        stats: Default::default(),
        files,
        sample: UploadThroughputSample {
            sampled_at_ms: 0,
            bytes_per_sec: 0,
        },
        confirmed_today: 0,
        telegram_wait_secs: 0,
        omitted: Default::default(),
        transfer_since_ms: None,
        packs: Vec::new(),
    }];

    fit_one_frame(&mut drives, 0);

    let kept = drives[0]
        .files
        .iter()
        .filter(|file| file.state == UploadFileState::Queued)
        .count() as u64;
    assert_eq!(kept, waiting);
}

#[test]
fn package_totals_count_against_the_frame() {
    let count = (telefs_ipc::frame::MAX_FRAME / 100) as u64;
    let packs = (0..count)
        .map(|pack| UploadPack {
            pack,
            number: pack + 1,
            of: count,
            files: 1_000,
            paused: u64::from(pack + 1 == count),
            ..UploadPack::default()
        })
        .collect();
    let mut drives = [DriveUploadProgress {
        drive: "d1".into(),
        stats: Default::default(),
        files: Vec::new(),
        sample: UploadThroughputSample {
            sampled_at_ms: 0,
            bytes_per_sec: 0,
        },
        confirmed_today: 0,
        telegram_wait_secs: 0,
        omitted: Default::default(),
        transfer_since_ms: None,
        packs,
    }];

    fit_one_frame(&mut drives, 0);

    let [drive] = &drives;
    assert!(serde_json::to_vec(drive).unwrap().len() < telefs_ipc::frame::MAX_FRAME);
    // what needs the user stays
    assert!(drive.packs.iter().any(|pack| pack.paused > 0));
}

#[test]
fn a_failed_packaged_file_is_marked_as_having_its_own_row() {
    let failed = CoreUploadFileProgress {
        node: 1,
        publication_id: [1; 16],
        path: "/a".into(),
        name: "a".into(),
        size: 10,
        part_size_bytes: 10,
        total_parts: 1,
        confirmed_parts: 0,
        in_flight_parts: 0,
        started_at_ms: None,
        finished_at_ms: None,
        bytes_sent: 0,
        state: CoreUploadFileState::Failed,
        retries: 1,
        error: None,
        pack: Some((1, 1)),
    };

    let (rows, packs) = group_packs(vec![failed], &[], &mut UploadTotals::default(), 0, None);

    assert_eq!(rows.len(), 1);
    assert_eq!((packs[0].files, packs[0].rows), (1, 1));
}

#[test]
fn a_copy_still_being_sent_counts_the_files_it_sent_long_ago() {
    let file = |node: u64, state, finished_at_ms| CoreUploadFileProgress {
        node,
        publication_id: [1; 16],
        path: format!("/{node}"),
        name: node.to_string(),
        size: 10,
        part_size_bytes: 10,
        total_parts: 1,
        confirmed_parts: 0,
        in_flight_parts: 0,
        started_at_ms: None,
        finished_at_ms,
        bytes_sent: 0,
        state,
        retries: 0,
        error: None,
        pack: Some((1, 1)),
    };
    let files = vec![
        file(1, CoreUploadFileState::Confirmed, Some(0)),
        file(2, CoreUploadFileState::Queued, None),
    ];

    let mut totals = UploadTotals::default();
    group_packs(files, &[], &mut totals, 2 * RECENT_FINISHED_MS, None);

    assert_eq!((totals.finished_files, totals.sent_bytes), (1, 10));
    assert_eq!(totals.total_bytes, 20);
}

#[test]
fn a_long_deletion_reports_how_far_it_is_every_half_minute() {
    let (mut pending, mut samples) = (0, 0);
    // a mass deletion: every five-second sample brings more
    let lines: Vec<_> = (0..13)
        .filter_map(|_| {
            assert_eq!(finished_deletions(&mut pending, 100), None);
            deletion_progress(&mut samples, pending, 100)
        })
        .collect();
    assert_eq!(lines, [600, 1_200]);
    assert_eq!(finished_deletions(&mut pending, 0), Some(1_300));
    assert_eq!(deletion_progress(&mut samples, pending, 0), None);
}

#[test]
fn a_transfer_lasts_as_long_as_the_drive_has_unsent_files() {
    let mut transfers = BTreeMap::new();
    let start = 100 * RECENT_FINISHED_MS;
    let since = Some(start - RECENT_FINISHED_MS);
    assert_eq!(transfer_since(&mut transfers, "d1", true, start), since);
    let later = start + 3 * RECENT_FINISHED_MS;
    assert_eq!(transfer_since(&mut transfers, "d1", true, later), since);
    assert_eq!(transfer_since(&mut transfers, "d1", false, later), None);
    assert_eq!(
        transfer_since(&mut transfers, "d1", true, later),
        Some(later - RECENT_FINISHED_MS)
    );
}

/// Regression: while a transfer that began before midnight went on, "confirmed today" also
/// counted what was confirmed the day before.
#[tokio::test(flavor = "current_thread")]
async fn a_transfer_across_midnight_does_not_count_yesterday_as_confirmed_today() {
    let fx = Routed::new().await;
    // the fixture's drive has no write buffer: the file is left on disk for the mount to send
    let seed = Volume::open(
        &fx.agent.paths.volume_dir("d1"),
        Arc::new(telefs_core::storage::MemoryStorage::new()),
        telefs_core::volume::VolumeConfig {
            staging_limit: Some(1 << 20),
            ..Default::default()
        },
    )
    .unwrap();
    let handle = seed.create("/yesterday.txt").unwrap();
    seed.write(handle, 0, b"old").await.unwrap();
    seed.flush(handle).unwrap();
    seed.close(handle).unwrap();
    drop(seed);
    fx.agent.do_mount(&fx.drive, true).await.unwrap();
    let volume = fx.drive.run.lock().await.volume.clone().unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        while !volume
            .upload_progress(0)
            .unwrap()
            .0
            .iter()
            .any(|file| file.state == CoreUploadFileState::Confirmed)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the file is confirmed");

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let midnight_ms = now_ms.div_euclid(86_400_000) * 86_400_000;
    let catalog =
        rusqlite::Connection::open(fx.agent.paths.volume_dir("d1").join("catalog.db")).unwrap();
    catalog
        .execute(
            "UPDATE upload_jobs SET updated_at = ?1",
            [midnight_ms - 1_000],
        )
        .unwrap();
    lock(&fx.agent.transfers).insert("d1".into(), midnight_ms - 10_000);

    let ResponseBody::UploadProgress { drives } =
        fx.agent.upload_progress(Some("d1".into())).await.unwrap()
    else {
        panic!("expected upload progress");
    };

    assert_eq!(drives[0].files.len(), 1, "the transfer keeps its files");
    assert_eq!(drives[0].confirmed_today, 0);
}

#[test]
fn a_mass_delete_is_announced_once_when_it_starts() {
    assert!(!mass_delete_started(0, 99));
    assert!(mass_delete_started(99, 100));
    assert!(mass_delete_started(0, 500));
    assert!(!mass_delete_started(100, 900));
}

/// 55 000 small files still to send, plus paused, sent and large ones.
fn large_backlog(dir: &Path, now_ms: i64) -> Volume<telefs_core::storage::MemoryStorage> {
    let volume = Volume::open(
        &dir.join("volume"),
        Arc::new(telefs_core::storage::MemoryStorage::new()),
        telefs_core::volume::VolumeConfig::default(),
    )
    .unwrap();
    let mut db = rusqlite::Connection::open(dir.join("volume").join("catalog.db")).unwrap();
    let tx = db.transaction().unwrap();
    // (prefix, files, size, final state, paused)
    for (prefix, count, size, state, paused) in [
        ("s", 8_000, 700, "remote_confirmed", 0),
        ("q", 55_000, 900, "queued", 0),
        ("p", 6_000, 500, "queued", 1),
        ("l", 10, 3 << 20, "queued", 0),
        ("f", 3, 800, "failed", 0),
    ] {
        tx.execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?2)
             INSERT INTO nodes(parent, name, name_key, kind, size, mtime, ctime)
             SELECT 1, ?1 || i, upper(?1) || i, 1, ?3, 0, 0 FROM n",
            (prefix, count, size),
        )
        .unwrap();
        tx.execute(
            "INSERT INTO upload_jobs(node, state, updated_at, paused)
             SELECT id, 'staged', ?2 - id % 1000, ?3 FROM nodes WHERE name GLOB ?1 || '[0-9]*'",
            (prefix, now_ms, paused),
        )
        .unwrap();
        tx.execute(
            "UPDATE upload_jobs SET state = ?2
             WHERE node IN (SELECT id FROM nodes WHERE name GLOB ?1 || '[0-9]*')",
            (prefix, state),
        )
        .unwrap();
    }
    tx.commit().unwrap();
    volume
}

/// The owner's copy of 55 000 small files: every refresh read each unsent one as a row.
#[test]
fn a_large_backlog_is_summed_and_the_screen_says_the_same() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let now_ms = 1_800_000_000_000;
    let recent = now_ms - RECENT_FINISHED_MS;
    let volume = large_backlog(dir.path(), now_ms);
    for grouping in [false, true] {
        // `None`: every file read as before, `Some`: what a refresh reads
        let reply = |rows: Option<usize>| {
            let started = Instant::now();
            let small = grouping.then_some(BUNDLE_MAX_FILE);
            let window = match rows {
                Some(rows) => volume
                    .upload_progress_window(0, small, recent, recent, rows)
                    .unwrap(),
                None => {
                    let (files, sent) = match small {
                        Some(max) => volume.upload_progress_grouped(0, max, recent).unwrap(),
                        None => (volume.upload_progress(0).unwrap().0, Vec::new()),
                    };
                    UploadWindow {
                        files,
                        sent,
                        unlisted: Vec::new(),
                    }
                }
            };
            let read = window.files.len();
            assert!(window_has_unsent(&window));
            let (files, packs, omitted) = drive_rows(window, grouping, now_ms, Some(recent));
            let mut drives = [DriveUploadProgress {
                drive: "d1".into(),
                stats: transfer_info(&volume.stats().unwrap()),
                files,
                sample: UploadThroughputSample {
                    sampled_at_ms: now_ms,
                    bytes_per_sec: 0,
                },
                confirmed_today: 0,
                telegram_wait_secs: 0,
                omitted,
                transfer_since_ms: Some(recent),
                packs,
            }];
            fit_one_frame(&mut drives, now_ms);
            let [drive] = drives;
            // not captured by the test harness: the numbers show in the CI log
            let _ = writeln!(
                std::io::stderr(),
                "uploads refresh: grouping={grouping} limit={rows:?} rows_read={read} took={:?}",
                started.elapsed()
            );
            (drive, read)
        };
        let (all, _) = reply(None);
        let (shown, read) = reply(Some(ROWS_LISTED));
        assert!(read <= 3 * ROWS_LISTED + 100, "rows read: {read}");
        assert_eq!(shown.files, all.files);
        assert_eq!(shown.packs, all.packs);
        assert_eq!(shown.omitted, all.omitted);
        for row in &shown.files {
            assert!(serde_json::to_vec(row).unwrap().len() > 200);
        }
    }
}

#[test]
fn a_long_list_of_versions_is_sent_one_page_at_a_time() {
    let count = 20_000_u64;
    let entries: Vec<_> = (0..count)
        .map(|id| telefs_core::volume::VersionEntry {
            id,
            name: format!("picture-{id:05}.jpg"),
            path: format!("/Photos/2026/holiday/picture-{id:05}.jpg"),
            size: 1,
            saved_ms: 1,
            change: None,
        })
        .collect();

    let ResponseBody::Versions {
        entries: first,
        total,
    } = super::versions::page(entries.clone(), count)
    else {
        panic!("not a version list");
    };
    assert_eq!((first.len(), total), (VERSIONS_PAGE, count));
    assert_eq!(first[0].id, 0, "in the engine's order, newest first");
    let sent = serde_json::to_vec(&ResponseBody::Versions {
        entries: first,
        total,
    })
    .unwrap();
    assert!(sent.len() < telefs_ipc::frame::MAX_FRAME, "{}", sent.len());

    let last = super::versions::page(entries[entries.len() - 1..].to_vec(), count);
    assert!(matches!(last, ResponseBody::Versions { entries, .. } if entries.len() == 1));
}

#[test]
fn a_page_of_versions_with_older_ones_never_reads_as_the_last() {
    let shown = super::versions::shown_total;
    assert_eq!(shown(300, 0, 100, true), 300);
    // so many newer ones went since the first page that the count no longer reaches past this one
    assert_eq!(shown(150, 100, 100, true), 201);
    assert_eq!(shown(150, 100, 50, false), 150);
}

#[test]
fn saving_from_the_window_keeps_a_rule_it_cannot_show() {
    // set elsewhere: .tmp left out, .temp kept
    let mut rules = telefs_core::volume::VersionRules {
        ignored: ["log", "tmp", "iso"].map(String::from).into(),
        ..Default::default()
    };
    let before = rules.ignored.clone();
    // the window shows that as "temporary files not included" and the person changes only the days
    let shown = VersionSettings {
        days: 7,
        ..VersionSettings::default()
    };
    super::versions::apply(&mut rules, shown);
    assert_eq!((rules.days, &rules.ignored), (7, &before));

    // a switch the person does move still takes both
    let include = VersionSettings {
        include_temp: true,
        ..shown
    };
    super::versions::apply(&mut rules, include);
    assert_eq!(rules.ignored, ["log", "iso"].map(String::from).into());
}
