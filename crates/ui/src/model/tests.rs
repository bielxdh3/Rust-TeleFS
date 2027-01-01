use super::*;
use crate::backend::FakeBackend;
use crate::forms::{GB, MountTarget};
use telefs_ipc::protocol::{
    AvailableUpdate, CacheInfo, ChatDocumentInfo, ChatImportOptions, ChatInfo, ChatKind,
    DEFAULT_SNAPSHOT_INTERVAL_SECS, DriveOptions, DriveTransfers, ErrorBody, FolderChannelInfo,
    FolderSyncState, ImportedChatInfo, RecoveryChange, RecoveryInfo, UpdateInfo, WriteMode,
};
use telefs_ipc::protocol::{CacheRetention, RetentionUnit};

const UNIX0: i64 = 1_800_000_000;

struct Rig {
    c: Controller<FakeBackend>,
    t0: Instant,
    /// Requests before this index were already looked at (`take_sent`/`mark`); replies may
    /// still target them.
    seen: usize,
}

fn env() -> Environment {
    Environment {
        winfsp: WinFsp::Installed {
            dir: r"C:\Program Files (x86)\WinFsp".into(),
        },
        free_letters: vec!['E', 'T', 'X'],
        autostart: false,
        system_lang: crate::i18n::Lang::EnUs,
        can_start_agent: true,
        // 32 GiB allows the 4 GiB maximum on any machine, so the tests do not depend on the host
        pc_memory_bytes: Some(32 << 30),
    }
}

fn drive(id: &str, state: DriveState) -> DriveInfo {
    DriveInfo {
        id: id.into(),
        name: format!("Drive {id}"),
        state,
        options: DriveOptions {
            mount_point: "X:".into(),
            label: "TeleFS".into(),
            cache_limit: 10 * GB,
            read_cache: true,
            cache_unlimited: false,
            cache_retention: Default::default(),
            cache_dir: None,
            auto_mount: true,
            size_bytes: telefs_ipc::protocol::DEFAULT_DRIVE_SIZE_BYTES,
            preview_limit: telefs_ipc::protocol::DEFAULT_PREVIEW_BYTES,
            write_buffer_mb: None,
            remember_password: false,
        },
        encrypted: false,
        snapshot_interval_secs: DEFAULT_SNAPSHOT_INTERVAL_SECS,
        snapshot_daily_at: None,
        last_snapshot_at_ms: None,
        mounted_at: (state == DriveState::Mounted).then(|| "X:".into()),
        last_error: None,
        partly_unmounted: false,
        lost: Default::default(),
        sync_setting_damaged: false,
        password_hint: None,
        password_removed: false,
    }
}

fn status(auth: AuthInfo) -> StatusInfo {
    StatusInfo {
        protocol: 1,
        agent_version: "0.1.0".into(),
        uptime_secs: 42,
        auth,
        drives: 0,
        mounted: 0,
    }
}

fn server(code: ErrorCode, msg: &str) -> Result<ResponseBody, ReplyError> {
    Err(ReplyError::Server(ErrorBody::new(code, msg)))
}

impl Rig {
    fn new() -> Self {
        let t0 = Instant::now();
        let m = Model::new(UiPrefs::default(), env(), t0, UNIX0);
        Self {
            c: Controller::new(m, FakeBackend::default()),
            t0,
            seen: 0,
        }
    }

    /// Connected, status answered, with these drives.
    fn online(auth: AuthInfo, drives: Vec<DriveInfo>) -> Self {
        let mut r = Self::new();
        r.incoming(Incoming::Connected);
        r.reply(
            |b| *b == RequestBody::Status,
            Ok(ResponseBody::Status(status(auth))),
        );
        r.reply(
            |b| *b == RequestBody::ListDrives,
            Ok(ResponseBody::Drives { drives }),
        );
        r.reply(
            |b| matches!(b, RequestBody::Transfers { .. }),
            Ok(ResponseBody::Transfers { transfers: vec![] }),
        );
        r.mark();
        r
    }

    fn logged_in(drives: Vec<DriveInfo>) -> Self {
        Self::online(AuthInfo::LoggedIn, drives)
    }

    fn m(&self) -> &Model {
        &self.c.model
    }

    fn sent(&self) -> Vec<RequestBody> {
        self.c.backend.bodies()[self.seen..].to_vec()
    }

    fn take_sent(&mut self) -> Vec<RequestBody> {
        let s = self.sent();
        self.mark();
        s
    }

    /// Forget what was sent so far (replies to it still work).
    fn mark(&mut self) {
        self.seen = self.c.backend.sent.len();
    }

    fn incoming(&mut self, msg: Incoming) {
        self.c.backend.inbox.push(msg);
        self.c.pump();
    }

    fn event(&mut self, e: Event) {
        self.incoming(Incoming::Event(e));
    }

    #[track_caller]
    fn reply(
        &mut self,
        pred: impl Fn(&RequestBody) -> bool,
        result: Result<ResponseBody, ReplyError>,
    ) {
        let tag = self
            .c
            .backend
            .tag_of(pred)
            .unwrap_or_else(|| panic!("no such request in {:?}", self.sent()));
        self.incoming(Incoming::Reply { tag, result });
    }

    fn act(&mut self, a: Action) {
        self.c.act(a);
    }

    fn advance(&mut self, secs: f64) {
        let d = Duration::from_secs_f64(secs);
        let now = self.m().now + d;
        let unix = UNIX0 + (now - self.t0).as_secs() as i64;
        self.c.model.tick(now, unix);
        self.c.pump();
    }

    fn effects(&mut self) -> Vec<Effect> {
        self.c.model.take_effects()
    }

    fn toast_texts(&self) -> Vec<(ToastKind, String)> {
        self.m()
            .toasts
            .iter()
            .map(|t| (t.kind, t.text.clone()))
            .collect()
    }
}

// --- connection -------------------------------------------------------------------------------

#[test]
fn connecting_then_online_loads_status_drives_and_transfers() {
    let mut r = Rig::new();
    assert_eq!(r.m().screen(), Screen::Connecting);
    r.incoming(Incoming::Connected);
    assert_eq!(r.m().connection, Connection::Online);
    assert_eq!(r.m().screen(), Screen::Loading);
    assert_eq!(
        r.sent(),
        vec![
            RequestBody::Status,
            RequestBody::ListDrives,
            RequestBody::Transfers { drive: None }
        ]
    );
    r.reply(
        |b| *b == RequestBody::Status,
        Ok(ResponseBody::Status(status(AuthInfo::LoggedIn))),
    );
    assert_eq!(r.m().screen(), Screen::Main);
    assert_eq!(r.m().agent.as_ref().unwrap().agent_version, "0.1.0");
    r.reply(
        |b| *b == RequestBody::ListDrives,
        Ok(ResponseBody::Drives {
            drives: vec![drive("d1", DriveState::Stopped)],
        }),
    );
    assert_eq!(r.m().drives.len(), 1);
    r.reply(
        |b| matches!(b, RequestBody::Transfers { .. }),
        Ok(ResponseBody::Transfers {
            transfers: vec![DriveTransfers {
                drive: "d1".into(),
                stats: TransferInfo {
                    queued: 3,
                    ..TransferInfo::default()
                },
            }],
        }),
    );
    assert_eq!(r.m().transfers["d1"].queued, 3);
}

#[test]
fn losing_the_agent_keeps_mutations_pending_and_starts_the_agent_once() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Stopped)]);
    r.act(Action::Mount("d1".into()));
    assert!(r.m().is_busy(&Busy::Drive("d1".into())));
    r.incoming(Incoming::Disconnected {
        reason: "pipe closed".into(),
    });
    assert_eq!(r.m().screen(), Screen::Offline);
    assert!(
        r.m().is_busy(&Busy::Drive("d1".into())),
        "the operation may still finish on the agent"
    );
    assert_eq!(r.effects(), vec![Effect::StartAgent]);
    // the backend keeps retrying and reporting; the agent is not started again and again
    r.incoming(Incoming::Disconnected {
        reason: "not found".into(),
    });
    assert!(r.effects().is_empty());
    // A late reply reconciles the operation's result.
    r.reply(
        |b| matches!(b, RequestBody::Mount { .. }),
        Ok(ResponseBody::Drive(drive("d1", DriveState::Mounted))),
    );
    assert_eq!(r.m().drives[0].state, DriveState::Mounted);
    assert!(!r.m().is_busy(&Busy::Drive("d1".into())));
    // once back online, a later loss may start it again
    r.incoming(Incoming::Connected);
    r.incoming(Incoming::Disconnected { reason: "x".into() });
    assert_eq!(r.effects(), vec![Effect::StartAgent]);
}

#[test]
fn a_late_mount_reply_after_reconnect_updates_the_drive() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Stopped)]);
    r.act(Action::Mount("d1".into()));
    r.incoming(Incoming::Disconnected {
        reason: "event pipe closed".into(),
    });
    r.incoming(Incoming::Connected);
    assert!(r.m().is_busy(&Busy::Drive("d1".into())));

    r.reply(
        |body| matches!(body, RequestBody::Mount { drive } if drive == "d1"),
        Ok(ResponseBody::Drive(drive("d1", DriveState::Mounted))),
    );

    assert_eq!(r.m().drive("d1").unwrap().state, DriveState::Mounted);
}

#[test]
fn a_pending_restore_survives_disconnect_and_reconnect_until_replied_to() {
    let mut r = Rig::logged_in(vec![drive("d2", DriveState::Stopped)]);
    r.act(Action::AskRestore("d2".into()));
    r.act(Action::ConfirmRestore);
    let busy = Busy::Restore("d2".into());
    assert!(r.m().is_busy(&busy));

    r.incoming(Incoming::Disconnected {
        reason: "event pipe closed".into(),
    });
    assert!(matches!(
        &r.m().dialog,
        Some(Dialog::Restore { drive, .. }) if drive == "d2"
    ));
    assert!(r.m().is_busy(&busy));
    assert!(r.m().restore_uncertain.contains("d2"));

    r.incoming(Incoming::Connected);
    assert!(matches!(
        &r.m().dialog,
        Some(Dialog::Restore { drive, .. }) if drive == "d2"
    ));
    assert!(r.m().is_busy(&busy));
    assert!(r.m().restore_uncertain.contains("d2"));

    r.reply(
        |body| matches!(body, RequestBody::RestoreCatalog { drive } if drive == "d2"),
        Ok(ResponseBody::Ack),
    );
    assert_eq!(r.m().dialog, None);
    assert!(!r.m().is_busy(&busy));
    assert!(!r.m().restore_uncertain.contains("d2"));
    assert_eq!(r.toast_texts().last().unwrap().0, ToastKind::Success);
}

#[test]
fn the_agent_is_not_started_when_the_preference_is_off_or_it_is_missing() {
    let mut r = Rig::new();
    r.c.model.prefs.start_agent = false;
    r.incoming(Incoming::Disconnected { reason: "x".into() });
    assert!(r.effects().is_empty());
    let mut r = Rig::new();
    r.c.model.env.can_start_agent = false;
    r.incoming(Incoming::Disconnected { reason: "x".into() });
    assert!(r.effects().is_empty());
    // the button on the offline screen still asks for it explicitly
    r.act(Action::StartAgent);
    assert_eq!(r.effects(), vec![Effect::StartAgent]);
}

#[test]
fn periodic_refresh_is_slow_and_never_stacks() {
    let mut r = Rig::logged_in(vec![]);
    r.advance(5.0);
    assert!(r.sent().is_empty());
    r.advance(REFRESH_EVERY.as_secs_f64());
    assert_eq!(
        r.take_sent(),
        vec![
            RequestBody::ListDrives,
            RequestBody::Transfers { drive: None }
        ]
    );
    // the previous refresh never came back: do not pile up another one
    r.advance(REFRESH_EVERY.as_secs_f64());
    assert!(r.sent().is_empty());
}

#[test]
fn folder_sync_status_is_polled_while_its_page_is_open() {
    let mapping = |count, sync_state| FolderChannelInfo {
        folder: "/Archive".into(),
        chat_id: -1001,
        channel_id: 42,
        remote_file_count: count,
        sync_state,
    };
    let list = RequestBody::ListFolderChannels { drive: "d1".into() };
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.c.model
        .folder_channels
        .insert("d1".into(), vec![mapping(0, FolderSyncState::Syncing)]);
    r.advance(6.0);
    assert!(!r.sent().contains(&list), "not while the page is closed");

    r.act(Action::Navigate(Page::Backup));
    r.take_sent();
    r.advance(6.0);
    assert_eq!(r.take_sent(), vec![list.clone()]);
    // the previous poll never came back: do not pile up another one
    r.advance(6.0);
    assert!(r.sent().is_empty());

    r.reply(
        |body| *body == list,
        Ok(ResponseBody::FolderChannels {
            drive: "d1".into(),
            mappings: vec![mapping(3, FolderSyncState::Synced)],
        }),
    );
    assert_eq!(r.m().folder_channels["d1"][0].remote_file_count, 3);
    r.advance(6.0);
    assert_eq!(
        r.take_sent(),
        vec![list],
        "counts keep changing after a sync"
    );
}

// --- login ------------------------------------------------------------------------------------

#[test]
fn logged_out_shows_the_qr_step_and_starts_qr_once() {
    let mut r = Rig::online(AuthInfo::LoggedOut, vec![]);
    assert_eq!(r.m().screen(), Screen::Login(LoginStep::Qr));
    // `online` cleared the sent list after the status reply: the QR request came with it
    let mut r2 = Rig::new();
    r2.incoming(Incoming::Connected);
    r2.reply(
        |b| *b == RequestBody::Status,
        Ok(ResponseBody::Status(status(AuthInfo::LoggedOut))),
    );
    assert_eq!(
        r2.c.backend
            .bodies()
            .iter()
            .filter(|b| **b == RequestBody::AuthStartQr)
            .count(),
        1
    );
    r2.event(Event::Auth(AuthInfo::LoggedOut));
    r2.reply(
        |b| *b == RequestBody::Status,
        Ok(ResponseBody::Status(status(AuthInfo::LoggedOut))),
    );
    assert_eq!(
        r2.c.backend
            .bodies()
            .iter()
            .filter(|b| **b == RequestBody::AuthStartQr)
            .count(),
        1,
        "no duplicate QR attempt"
    );
    let _ = r.take_sent();
}

#[test]
fn qr_code_counts_down_and_offers_a_refresh_when_stale() {
    let mut r = Rig::online(AuthInfo::LoggedOut, vec![]);
    r.event(Event::Auth(AuthInfo::QrPending {
        url: Secret::new("tg://login?token=abc"),
        expires: UNIX0 + 25,
    }));
    assert_eq!(r.m().qr(), Some(("tg://login?token=abc", 25)));
    assert!(!r.m().qr_stale());
    r.advance(10.0);
    assert_eq!(r.m().qr().unwrap().1, 15);
    r.advance(15.0 + QR_GRACE_SECS as f64 + 1.0);
    assert_eq!(r.m().qr().unwrap().1, 0);
    assert!(r.m().qr_stale());
    r.mark();
    r.act(Action::RefreshQr);
    assert_eq!(r.sent(), vec![RequestBody::AuthStartQr]);
    // a renewed token from the agent replaces the old one
    r.event(Event::Auth(AuthInfo::QrPending {
        url: Secret::new("tg://login?token=new"),
        expires: r.m().unix_now + 30,
    }));
    assert_eq!(r.m().qr(), Some(("tg://login?token=new", 30)));
    assert!(!r.m().qr_stale());
}

#[test]
fn switching_methods_restarts_qr_when_coming_back() {
    let mut r = Rig::online(AuthInfo::LoggedOut, vec![]);
    r.act(Action::SetLoginMethod(LoginMethod::Phone));
    assert_eq!(r.m().screen(), Screen::Login(LoginStep::Phone));
    assert!(r.sent().is_empty());
    r.act(Action::SetLoginMethod(LoginMethod::Qr));
    assert_eq!(r.m().screen(), Screen::Login(LoginStep::Qr));
    assert_eq!(r.sent(), vec![RequestBody::AuthStartQr]);
}

#[test]
fn phone_login_walks_code_and_password_and_wipes_secrets() {
    let mut r = Rig::online(AuthInfo::LoggedOut, vec![]);
    r.act(Action::SetLoginMethod(LoginMethod::Phone));
    r.c.model.login.phone = SecretText("(11) 98765-4321".into());
    r.act(Action::SubmitPhone);
    assert_eq!(
        r.sent(),
        vec![RequestBody::AuthRequestCode {
            phone: Secret::new("+5511987654321")
        }]
    );
    assert!(r.m().is_busy(&Busy::Login));
    r.act(Action::SubmitPhone);
    assert_eq!(r.sent().len(), 1, "a second click while busy sends nothing");
    r.reply(
        |b| matches!(b, RequestBody::AuthRequestCode { .. }),
        Ok(ResponseBody::Auth(AuthInfo::CodeSent)),
    );
    assert!(!r.m().is_busy(&Busy::Login));
    assert_eq!(r.m().screen(), Screen::Login(LoginStep::Code));
    assert_eq!(
        r.m().login.code_sent_to.as_ref().map(|s| s.0.as_str()),
        Some("+5511987654321")
    );

    r.c.model.login.code = SecretText(" 12 345".into());
    r.act(Action::SubmitCode);
    assert_eq!(
        r.sent().last(),
        Some(&RequestBody::AuthSubmitCode {
            code: Secret::new("12345")
        })
    );
    assert!(r.m().login.code.is_empty(), "the code is wiped once sent");
    r.reply(
        |b| matches!(b, RequestBody::AuthSubmitCode { .. }),
        Ok(ResponseBody::Auth(AuthInfo::PasswordRequired {
            hint: Some("pet".into()),
        })),
    );
    assert_eq!(
        r.m().screen(),
        Screen::Login(LoginStep::Password {
            hint: Some("pet".into())
        })
    );
    r.c.model.login.password = SecretText("hunter2".into());
    r.act(Action::SubmitPassword);
    assert_eq!(
        r.sent().last(),
        Some(&RequestBody::AuthSubmitPassword {
            password: Secret::new("hunter2")
        })
    );
    assert!(r.m().login.password.is_empty());
    r.reply(
        |b| matches!(b, RequestBody::AuthSubmitPassword { .. }),
        Ok(ResponseBody::Auth(AuthInfo::LoggedIn)),
    );
    assert_eq!(r.m().screen(), Screen::Main);
    assert!(
        r.m().login.phone.is_empty(),
        "nothing of the login stays around"
    );
}

#[test]
fn a_bad_phone_number_is_explained_without_a_request() {
    let mut r = Rig::online(AuthInfo::LoggedOut, vec![]);
    r.act(Action::SetLoginMethod(LoginMethod::Phone));
    r.c.model.login.phone = SecretText("98765".into());
    r.act(Action::SubmitPhone);
    assert!(r.sent().is_empty());
    assert!(r.m().login.error.as_deref().unwrap().contains("short"));
    r.c.model.login.code = SecretText(String::new());
    r.act(Action::SubmitCode);
    assert!(r.sent().is_empty(), "no empty code is sent either");
}

#[test]
fn login_errors_show_inline_and_keep_the_step() {
    let mut r = Rig::online(AuthInfo::CodeSent, vec![]);
    assert_eq!(r.m().screen(), Screen::Login(LoginStep::Code));
    r.c.model.login.code = SecretText("11111".into());
    r.act(Action::SubmitCode);
    r.reply(
        |b| matches!(b, RequestBody::AuthSubmitCode { .. }),
        server(ErrorCode::BadRequest, "PHONE_CODE_INVALID"),
    );
    assert_eq!(r.m().screen(), Screen::Login(LoginStep::Code));
    assert!(r.m().login.error.is_some());
    assert!(!r.m().is_busy(&Busy::Login));
    // starting over goes back to the method choice
    r.act(Action::RestartLogin);
    assert_eq!(r.m().login.error, None);
    assert_eq!(r.m().screen(), Screen::Login(LoginStep::Qr));
}

// --- drives -----------------------------------------------------------------------------------

#[test]
fn drive_events_insert_update_and_lists_replace() {
    let mut r = Rig::logged_in(vec![]);
    r.event(Event::Drive(drive("d1", DriveState::Stopped)));
    r.event(Event::Drive(drive("d2", DriveState::Stopped)));
    r.event(Event::Drive(drive("d1", DriveState::Mounted)));
    assert_eq!(r.m().drives.len(), 2);
    assert_eq!(r.m().drive("d1").unwrap().state, DriveState::Mounted);
    r.event(Event::Transfers(DriveTransfers {
        drive: "d2".into(),
        stats: TransferInfo {
            uploading: 2,
            pending_bytes: 5,
            ..TransferInfo::default()
        },
    }));
    r.event(Event::Transfers(DriveTransfers {
        drive: "d1".into(),
        stats: TransferInfo {
            uploading: 1,
            pending_bytes: 7,
            ..TransferInfo::default()
        },
    }));
    let t = r.m().total_transfers();
    assert_eq!((t.uploading, t.pending_bytes), (3, 12));
}

#[test]
fn mount_disables_the_card_and_reports_errors_on_it() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Stopped)]);
    r.act(Action::Mount("d1".into()));
    assert_eq!(
        r.take_sent(),
        vec![RequestBody::Mount { drive: "d1".into() }]
    );
    r.act(Action::Mount("d1".into()));
    assert!(r.sent().is_empty(), "busy: ignored");
    r.reply(
        |b| matches!(b, RequestBody::Mount { .. }),
        server(ErrorCode::Internal, "mount failed: WinFsp is not installed"),
    );
    assert!(!r.m().is_busy(&Busy::Drive("d1".into())));
    assert_eq!(
        r.m().card_errors.get("d1").map(String::as_str),
        Some("mount failed: WinFsp is not installed")
    );
    let toasts = r.toast_texts();
    assert_eq!(toasts.len(), 1);
    assert_eq!(toasts[0].0, ToastKind::Error);
    // success clears the card error and updates the drive
    r.act(Action::Mount("d1".into()));
    r.reply(
        |b| matches!(b, RequestBody::Mount { .. }),
        Ok(ResponseBody::Drive(drive("d1", DriveState::Mounted))),
    );
    assert!(r.m().card_errors.is_empty());
    assert_eq!(r.m().drives[0].state, DriveState::Mounted);
    // unmount
    r.act(Action::Unmount("d1".into()));
    r.reply(
        |b| matches!(b, RequestBody::Unmount { .. }),
        Ok(ResponseBody::Drive(drive("d1", DriveState::Stopped))),
    );
    assert_eq!(r.m().drives[0].state, DriveState::Stopped);
}

#[test]
fn drive_error_details_inside_toasts_follow_the_selected_language() {
    crate::i18n::set_lang(crate::i18n::Lang::PtBr);
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Stopped)]);
    r.act(Action::Mount("d1".into()));
    r.reply(
        |body| matches!(body, RequestBody::Mount { .. }),
        server(ErrorCode::NotFound, "no such drive"),
    );
    let toast = r.toast_texts()[0].1.clone();
    assert!(toast.contains("Esse drive não existe"), "{toast}");
    assert!(!toast.contains("no such drive"), "{toast}");
    crate::i18n::set_lang(crate::i18n::Lang::EnUs);
}

#[test]
fn a_drive_saved_by_a_newer_version_is_named_in_the_selected_language() {
    crate::i18n::set_lang(crate::i18n::Lang::PtBr);
    let said = super::localized_message(
        "Another drive on this PC, Fotos, was saved by a newer version of TeleFS, so it cannot be \
         checked. Nothing was deleted; update TeleFS on this PC and try again.",
    );
    crate::i18n::set_lang(crate::i18n::Lang::EnUs);
    assert_eq!(
        said,
        "Outro drive deste PC, Fotos, foi salvo por uma versão mais nova do TeleFS e não pode \
         ser verificado. Nada foi apagado; atualize o TeleFS neste PC e tente de novo."
    );
}

#[test]
fn toasts_last_three_and_a_half_or_seven_seconds() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Stopped)]);
    r.act(Action::Mount("d1".into()));
    r.reply(
        |b| matches!(b, RequestBody::Mount { .. }),
        Ok(ResponseBody::Drive(drive("d1", DriveState::Mounted))),
    );
    r.act(Action::Unmount("d1".into()));
    r.reply(
        |b| matches!(b, RequestBody::Unmount { .. }),
        server(ErrorCode::Internal, "busy"),
    );
    let kinds: Vec<_> = r.toast_texts().into_iter().map(|t| t.0).collect();
    assert_eq!(kinds, vec![ToastKind::Success, ToastKind::Error]);
    r.advance(3.6);
    let kinds: Vec<_> = r.toast_texts().into_iter().map(|t| t.0).collect();
    assert_eq!(kinds, vec![ToastKind::Error]);
    r.advance(3.5);
    assert!(r.m().toasts.is_empty());
    // dismissing by hand
    r.act(Action::Mount("d1".into()));
    r.reply(
        |b| matches!(b, RequestBody::Mount { .. }),
        server(ErrorCode::Internal, "x"),
    );
    let id = r.m().toasts[0].id;
    r.act(Action::DismissToast(id));
    assert!(r.m().toasts.is_empty());
}

#[test]
fn removing_needs_a_stopped_drive_and_a_confirmation() {
    let mut r = Rig::logged_in(vec![
        drive("d1", DriveState::Mounted),
        drive("d2", DriveState::Stopped),
    ]);
    r.act(Action::AskRemove("d1".into()));
    assert_eq!(r.m().dialog, None);
    assert_eq!(r.toast_texts()[0].0, ToastKind::Error);
    r.act(Action::AskRemove("d2".into()));
    assert_eq!(
        r.m().dialog,
        Some(Dialog::RemoveDrive {
            drive: "d2".into(),
            name: "Drive d2".into()
        })
    );
    assert!(
        r.sent().is_empty(),
        "nothing happens before the confirmation"
    );
    r.act(Action::ConfirmRemove);
    assert_eq!(
        r.sent(),
        vec![RequestBody::RemoveDrive { drive: "d2".into() }]
    );
    r.reply(
        |b| matches!(b, RequestBody::RemoveDrive { .. }),
        Ok(ResponseBody::Ack),
    );
    assert_eq!(r.m().dialog, None);
    assert!(r.m().drive("d2").is_none());
}

#[test]
fn the_new_drive_dialog_validates_then_sends() {
    let mut r = Rig::logged_in(vec![]);
    r.act(Action::OpenAddDrive);
    let Some(Dialog::AddDrive(form)) = &r.m().dialog else {
        panic!("{:?}", r.m().dialog)
    };
    assert_eq!(form.target, MountTarget::Letter('T'));
    r.act(Action::SubmitAddDrive);
    assert!(r.sent().is_empty());
    let Some(Dialog::AddDrive(form)) = &mut r.c.model.dialog else {
        panic!()
    };
    assert!(form.error.as_deref().unwrap().contains("name"));
    form.name = "Photos".into();
    form.target = MountTarget::Folder(r"D:\TeleFS\Photos".into());
    r.act(Action::SubmitAddDrive);
    let sent = r.take_sent();
    assert!(
        matches!(&sent[..], [RequestBody::AddDrive(a)] if a.name == "Photos" && a.options.mount_point == r"D:\TeleFS\Photos"),
        "{sent:?}"
    );
    assert!(r.m().is_busy(&Busy::AddDrive));
    r.reply(
        |b| matches!(b, RequestBody::AddDrive(_)),
        Ok(ResponseBody::Drive(drive("photos", DriveState::Stopped))),
    );
    assert_eq!(r.m().dialog, None);
    assert_eq!(r.m().drives.len(), 1);
    assert_eq!(r.toast_texts()[0].0, ToastKind::Success);
}

#[test]
fn a_picked_nonempty_folder_is_created_only_when_add_drive_is_submitted() {
    let temp = tempfile::tempdir().unwrap();
    let picked = temp.path().join("selected");
    std::fs::create_dir(&picked).unwrap();
    std::fs::write(picked.join("existing.txt"), b"keep").unwrap();
    let candidate = picked.join("Photos");

    let mut r = Rig::logged_in(vec![]);
    r.act(Action::OpenAddDrive);
    let Some(Dialog::AddDrive(form)) = &mut r.c.model.dialog else {
        panic!("the add-drive dialog should be open");
    };
    form.name = "Photos".into();

    r.act(Action::MountFolderPicked(
        picked.to_string_lossy().into_owned(),
    ));
    assert!(
        !candidate.exists(),
        "choosing a non-empty parent must only compute the candidate path"
    );

    r.act(Action::MountFolderPicked(
        picked.to_string_lossy().into_owned(),
    ));
    assert!(
        !picked.join("Photos-2").exists(),
        "picking again must not leave a suffixed empty folder"
    );
    let Some(Dialog::AddDrive(form)) = &r.m().dialog else {
        panic!("the add-drive dialog should remain open");
    };
    assert_eq!(
        form.target,
        MountTarget::Folder(candidate.to_string_lossy().into_owned())
    );

    r.act(Action::SubmitAddDrive);
    assert!(
        candidate.is_dir(),
        "submission must prepare the mount folder"
    );
    let sent = r.take_sent();
    assert!(
        matches!(&sent[..], [RequestBody::AddDrive(request)] if request.options.mount_point == candidate.to_string_lossy()),
        "the created folder must be the submitted mount point: {sent:?}"
    );
}

#[test]
fn a_failed_new_drive_keeps_the_dialog_with_the_reason() {
    let mut r = Rig::logged_in(vec![]);
    r.act(Action::OpenAddDrive);
    let Some(Dialog::AddDrive(form)) = &mut r.c.model.dialog else {
        panic!()
    };
    form.name = "Photos".into();
    r.act(Action::SubmitAddDrive);
    r.reply(
        |b| matches!(b, RequestBody::AddDrive(_)),
        server(ErrorCode::Conflict, "T: is already used by another drive"),
    );
    let Some(Dialog::AddDrive(form)) = &r.m().dialog else {
        panic!()
    };
    assert_eq!(
        form.error.as_deref(),
        Some("T: is already used by another drive")
    );
}

#[test]
fn drive_settings_change_the_cache_limit() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Stopped)]);
    r.act(Action::OpenDriveSettings("d1".into()));
    let Some(Dialog::DriveSettings {
        cache_gb,
        read_cache,
        cache_dir,
        ..
    }) = &mut r.c.model.dialog
    else {
        panic!()
    };
    assert_eq!(*cache_gb, 10);
    *cache_gb = 25;
    *read_cache = false;
    *cache_dir = r"D:\TeleFS\cache".into();
    let weeks = CacheRetention {
        amount: 2,
        unit: RetentionUnit::Weeks,
    };
    if let Some(Dialog::DriveSettings {
        unlimited,
        retention,
        ..
    }) = &mut r.c.model.dialog
    {
        assert!(!*unlimited);
        assert_eq!(*retention, CacheRetention::default());
        *unlimited = true;
        *retention = weeks;
    }
    r.act(Action::SubmitDriveSettings);
    assert_eq!(
        r.sent(),
        vec![RequestBody::SetStorageOptions {
            drive: "d1".into(),
            cache_limit: 25 * GB,
            read_cache: false,
            cache_unlimited: true,
            cache_retention: weeks,
            cache_dir: Some(r"D:\TeleFS\cache".into()),
            size_bytes: Some(100 << 40),
            preview_limit: Some(0),
        }]
    );
    r.reply(
        |b| matches!(b, RequestBody::SetStorageOptions { .. }),
        Ok(ResponseBody::Ack),
    );
    assert_eq!(r.m().dialog, None);
    assert_eq!(r.m().drives[0].options.cache_limit, 25 * GB);
    assert!(r.m().drives[0].options.cache_unlimited);
    assert_eq!(r.m().drives[0].options.cache_retention, weeks);
    assert!(!r.m().drives[0].options.read_cache);
    assert_eq!(
        r.m().drives[0].options.cache_dir.as_deref(),
        Some(r"D:\TeleFS\cache")
    );
    // out of range is refused locally
    r.act(Action::OpenDriveSettings("d1".into()));
    let Some(Dialog::DriveSettings { cache_gb, .. }) = &mut r.c.model.dialog else {
        panic!()
    };
    *cache_gb = 0;
    r.mark();
    r.act(Action::SubmitDriveSettings);
    assert!(r.sent().is_empty());
    assert!(matches!(
        &r.m().dialog,
        Some(Dialog::DriveSettings { error: Some(_), .. })
    ));
    let _ = CacheInfo {
        cache_limit: 0,
        cache_used: 0,
        dirty_bytes: 0,
    };
}

#[test]
fn a_code_can_be_asked_for_another_way_after_the_wait() {
    use telefs_ipc::protocol::{CodeDelivery, CodeVia};
    let delivery = |via, next, wait_secs| {
        Ok(ResponseBody::CodeDelivery {
            delivery: Some(CodeDelivery {
                via,
                next,
                wait_secs,
            }),
        })
    };
    let mut r = Rig::online(AuthInfo::CodeSent, vec![]);
    r.reply(
        |b| *b == RequestBody::AuthCodeInfo,
        delivery(CodeVia::App, Some(CodeVia::Sms), 60),
    );
    r.mark();
    r.act(Action::ResendCode);
    assert!(r.sent().is_empty(), "Telegram's wait is not over");
    r.advance(61.0);
    r.mark();
    r.act(Action::ResendCode);
    assert_eq!(r.sent(), vec![RequestBody::AuthResendCode]);
    r.reply(
        |b| *b == RequestBody::AuthResendCode,
        delivery(CodeVia::Sms, None, 0),
    );
    assert_eq!(
        r.m().login.code_delivery.map(|(d, _)| d.via),
        Some(CodeVia::Sms)
    );
    r.mark();
    r.act(Action::ResendCode);
    assert!(r.sent().is_empty(), "there is no other way left");
}

#[test]
fn a_required_login_email_is_asked_for_and_confirmed() {
    use telefs_ipc::protocol::{CodeDelivery, CodeVia};
    let delivery = |via| {
        Ok(ResponseBody::CodeDelivery {
            delivery: Some(CodeDelivery {
                via,
                next: None,
                wait_secs: 0,
            }),
        })
    };
    let mut r = Rig::online(AuthInfo::CodeSent, vec![]);
    r.reply(
        |b| *b == RequestBody::AuthCodeInfo,
        delivery(CodeVia::EmailSetup),
    );
    r.c.model.login.email = SecretText("not an address".into());
    r.mark();
    r.act(Action::SubmitLoginEmail);
    assert!(r.sent().is_empty());
    assert!(r.m().login.error.is_some());

    r.c.model.login.email = SecretText(" a@b.example ".into());
    r.act(Action::SubmitLoginEmail);
    assert_eq!(
        r.sent(),
        vec![RequestBody::AuthLoginEmail {
            email: Secret::new("a@b.example")
        }]
    );
    r.reply(
        |b| matches!(b, RequestBody::AuthLoginEmail { .. }),
        delivery(CodeVia::EmailSetupSent),
    );
    r.c.model.login.code = SecretText("123456".into());
    r.mark();
    r.act(Action::SubmitCode);
    assert_eq!(
        r.sent(),
        vec![RequestBody::AuthConfirmLoginEmail {
            code: Secret::new("123456")
        }]
    );
}

#[test]
fn drive_settings_rename_the_drive() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Stopped)]);
    let renames = |r: &Rig| -> Vec<RequestBody> {
        r.sent()
            .into_iter()
            .filter(|b| matches!(b, RequestBody::RenameDrive { .. }))
            .collect()
    };
    let type_name = |r: &mut Rig, typed: &str| {
        r.act(Action::OpenDriveSettings("d1".into()));
        let Some(Dialog::DriveSettings { name, .. }) = &mut r.c.model.dialog else {
            panic!()
        };
        *name = typed.into();
        r.mark();
        r.act(Action::SubmitDriveSettings);
    };

    let saved = |r: &mut Rig| {
        r.reply(
            |b| matches!(b, RequestBody::SetStorageOptions { .. }),
            Ok(ResponseBody::Ack),
        );
    };

    type_name(&mut r, "Drive d1");
    assert!(renames(&r).is_empty(), "an unchanged name is not sent");
    saved(&mut r);

    type_name(&mut r, "   ");
    assert!(r.sent().is_empty(), "a drive keeps a name");
    assert!(matches!(
        &r.m().dialog,
        Some(Dialog::DriveSettings { error: Some(_), .. })
    ));

    type_name(&mut r, "  Work ");
    assert_eq!(
        renames(&r),
        vec![RequestBody::RenameDrive {
            drive: "d1".into(),
            name: "Work".into(),
        }]
    );
    // the rename is answered before the other settings, which were copied before it
    let mut renamed = drive("d1", DriveState::Stopped);
    renamed.name = "Work".into();
    renamed.options.label = "Work".into();
    r.reply(
        |b| matches!(b, RequestBody::RenameDrive { .. }),
        Ok(ResponseBody::Drive(renamed)),
    );
    saved(&mut r);
    assert_eq!(r.m().drives[0].name, "Work");
    assert_eq!(r.m().drives[0].options.label, "Work");
}

#[test]
fn drive_settings_change_the_size_windows_shows() {
    use crate::forms::{DriveSize, SizeUnit};
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Stopped)]);
    r.act(Action::OpenDriveSettings("d1".into()));
    let Some(Dialog::DriveSettings { size, .. }) = &mut r.c.model.dialog else {
        panic!()
    };
    assert_eq!(*size, DriveSize::from_bytes(100 << 40));
    *size = DriveSize {
        value: 3,
        unit: SizeUnit::Pb,
    };
    r.act(Action::SubmitDriveSettings);
    r.reply(
        |b| {
            matches!(b, RequestBody::SetStorageOptions { size_bytes: Some(s), .. } if *s == 3 << 50)
        },
        Ok(ResponseBody::Ack),
    );
    assert_eq!(r.m().drives[0].options.size_bytes, 3 << 50);
    r.act(Action::OpenDriveSettings("d1".into()));
    let Some(Dialog::DriveSettings { size, .. }) = &mut r.c.model.dialog else {
        panic!()
    };
    size.value = 9;
    r.mark();
    r.act(Action::SubmitDriveSettings);
    assert!(r.sent().is_empty(), "out of range is refused locally");
}

#[test]
fn drive_settings_turn_the_thumbnail_cache_off() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Stopped)]);
    r.act(Action::OpenDriveSettings("d1".into()));
    let Some(Dialog::DriveSettings { preview_gb, .. }) = &mut r.c.model.dialog else {
        panic!()
    };
    assert_eq!(*preview_gb, 0);
    *preview_gb = 0;
    r.act(Action::SubmitDriveSettings);
    r.reply(
        |b| {
            matches!(
                b,
                RequestBody::SetStorageOptions {
                    preview_limit: Some(0),
                    ..
                }
            )
        },
        Ok(ResponseBody::Ack),
    );
    assert_eq!(r.m().drives[0].options.preview_limit, 0);
}

#[test]
fn a_relative_cache_folder_is_rejected_before_sending() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Stopped)]);
    r.act(Action::OpenDriveSettings("d1".into()));
    let Some(Dialog::DriveSettings { cache_dir, .. }) = &mut r.c.model.dialog else {
        panic!()
    };
    *cache_dir = "relative\\cache".into();
    r.mark();
    r.act(Action::SubmitDriveSettings);
    assert!(r.sent().is_empty());
    assert!(matches!(
        &r.m().dialog,
        Some(Dialog::DriveSettings { error: Some(_), .. })
    ));
}

#[test]
fn turning_encryption_on_needs_matching_passwords_and_an_acknowledgement() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Stopped)]);
    r.act(Action::AskEnableEncryption("d1".into()));
    let set = |r: &mut Rig, p: &str, c: &str, u: bool| {
        let Some(Dialog::EnableEncryption {
            password,
            confirm,
            understood,
            ..
        }) = &mut r.c.model.dialog
        else {
            panic!()
        };
        *password = SecretText(p.into());
        *confirm = SecretText(c.into());
        *understood = u;
    };
    set(&mut r, "correct horse", "correct horsE", true);
    r.act(Action::SubmitEnableEncryption);
    assert!(r.sent().is_empty());
    set(&mut r, "correct horse", "correct horse", false);
    r.act(Action::SubmitEnableEncryption);
    assert!(r.sent().is_empty(), "the 'I understand' box is required");
    assert!(matches!(
        &r.m().dialog,
        Some(Dialog::EnableEncryption { error: Some(e), .. }) if e.contains("forget")
    ));
    set(&mut r, "correct horse", "correct horse", true);
    r.act(Action::SubmitEnableEncryption);
    assert_eq!(
        r.sent(),
        vec![RequestBody::SetEncryption {
            drive: "d1".into(),
            enabled: true,
            password: Secret::new("correct horse"),
            hint: None,
        }]
    );
    let mut enc = drive("d1", DriveState::Stopped);
    enc.encrypted = true;
    r.reply(
        |b| matches!(b, RequestBody::SetEncryption { .. }),
        Ok(ResponseBody::Drive(enc)),
    );
    assert_eq!(r.m().dialog, None);
    assert!(r.m().drives[0].encrypted);
}

#[test]
fn encryption_can_be_changed_while_the_drive_is_mounted() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.act(Action::AskEnableEncryption("d1".into()));
    assert!(r.m().dialog.is_some());
    assert!(r.toast_texts().is_empty());
}

#[test]
fn turning_encryption_off_only_affects_new_uploads_and_asks_first() {
    let mut d = drive("d1", DriveState::Stopped);
    d.encrypted = true;
    let mut r = Rig::logged_in(vec![d]);
    r.act(Action::AskDisableEncryption("d1".into()));
    assert_eq!(
        r.m().dialog,
        Some(Dialog::DisableEncryption { drive: "d1".into() })
    );
    r.act(Action::ConfirmDisableEncryption);
    assert_eq!(
        r.sent(),
        vec![RequestBody::SetEncryption {
            drive: "d1".into(),
            enabled: false,
            password: Secret::new(""),
            hint: None,
        }]
    );
}

#[test]
fn changing_the_password_checks_both_new_fields_and_the_old_one() {
    let mut d = drive("d1", DriveState::Stopped);
    d.encrypted = true;
    let mut r = Rig::logged_in(vec![d]);
    r.act(Action::AskChangePassword("d1".into()));
    let set = |r: &mut Rig, o: &str, n: &str, c: &str| {
        let Some(Dialog::ChangePassword {
            old, new, confirm, ..
        }) = &mut r.c.model.dialog
        else {
            panic!()
        };
        *old = SecretText(o.into());
        *new = SecretText(n.into());
        *confirm = SecretText(c.into());
    };
    set(&mut r, "", "new password", "new password");
    r.act(Action::SubmitChangePassword);
    assert!(r.sent().is_empty());
    set(&mut r, "old password", "new password", "other");
    r.act(Action::SubmitChangePassword);
    assert!(r.sent().is_empty());
    set(&mut r, "old password", "new password", "new password");
    r.act(Action::SubmitChangePassword);
    assert_eq!(
        r.sent(),
        vec![RequestBody::ChangePassword {
            drive: "d1".into(),
            old: Secret::new("old password"),
            new: Secret::new("new password"),
            hint: None,
        }]
    );
    r.reply(
        |b| matches!(b, RequestBody::ChangePassword { .. }),
        server(ErrorCode::Locked, "wrong password"),
    );
    match &r.m().dialog {
        Some(Dialog::ChangePassword {
            old,
            error: Some(e),
            ..
        }) => {
            assert!(e.contains("current password"), "{e}");
            assert!(old.is_empty(), "a refused password is wiped");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn unlocking_a_locked_drive() {
    let mut d = drive("d1", DriveState::Locked);
    d.encrypted = true;
    let mut r = Rig::logged_in(vec![d]);
    r.act(Action::AskUnlock("d1".into()));
    let Some(Dialog::Unlock { password, .. }) = &mut r.c.model.dialog else {
        panic!()
    };
    *password = SecretText("wrong".into());
    r.act(Action::SubmitUnlock);
    r.reply(
        |b| matches!(b, RequestBody::UnlockDrive { .. }),
        server(ErrorCode::Locked, "bad password"),
    );
    let Some(Dialog::Unlock {
        password, error, ..
    }) = &mut r.c.model.dialog
    else {
        panic!()
    };
    assert!(error.is_some());
    assert!(password.is_empty());
    *password = SecretText("right".into());
    r.act(Action::SubmitUnlock);
    let mut unlocked = drive("d1", DriveState::Stopped);
    unlocked.encrypted = true;
    r.reply(
        |b| matches!(b, RequestBody::UnlockDrive { .. }),
        Ok(ResponseBody::Drive(unlocked)),
    );
    assert_eq!(r.m().dialog, None);
    assert_eq!(r.m().drives[0].state, DriveState::Stopped);
}

#[test]
fn opening_a_drive_needs_it_mounted() {
    let mut r = Rig::logged_in(vec![
        drive("d1", DriveState::Mounted),
        drive("d2", DriveState::Stopped),
    ]);
    r.act(Action::OpenDrive("d1".into()));
    assert_eq!(r.effects(), vec![Effect::OpenPath(r"X:\".into())]);
    r.act(Action::OpenDrive("d2".into()));
    assert!(r.effects().is_empty());
    assert_eq!(r.toast_texts()[0].0, ToastKind::Error);
}

#[test]
fn tray_open_drive_command_opens_the_mounted_root_without_showing_the_window() {
    let mut mounted = drive("d1", DriveState::Mounted);
    mounted.mounted_at = Some("T:".into());
    let mut r = Rig::logged_in(vec![mounted]);

    r.act(Action::Tray(TrayCommand::OpenDrive("d1".into())));

    let effects = r.effects();
    assert_eq!(effects, vec![Effect::OpenPath("T:\\".into())]);
    assert!(!effects.contains(&Effect::ShowWindow));
}

#[test]
fn unauthenticated_errors_refresh_the_login_state() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Stopped)]);
    r.act(Action::Mount("d1".into()));
    r.reply(
        |b| matches!(b, RequestBody::Mount { .. }),
        server(ErrorCode::Unauthenticated, "log in to Telegram first"),
    );
    assert!(r.sent().contains(&RequestBody::AuthStatus));
    r.reply(
        |b| *b == RequestBody::AuthStatus,
        Ok(ResponseBody::Auth(AuthInfo::LoggedOut)),
    );
    assert_eq!(r.m().screen(), Screen::Login(LoginStep::Qr));
}

#[test]
fn notices_are_shown_and_stick_to_their_drive() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.event(Event::Notice {
        drive: Some("d1".into()),
        message: "upload of a.txt failed, retrying".into(),
    });
    assert_eq!(
        r.m().card_errors.get("d1").map(String::as_str),
        Some("upload of a.txt failed, retrying")
    );
    r.event(Event::Notice {
        drive: None,
        message: "QR login: timed out".into(),
    });
    assert_eq!(r.toast_texts().len(), 2);
}

/// The agent repeats a failure that lasts; the toast is not repeated while its box is up.
#[test]
fn a_repeated_drive_notice_is_not_toasted_again() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    let notice = || Event::Notice {
        drive: Some("d1".into()),
        message: "Could not refresh imported chat Fotos".into(),
    };
    r.event(notice());
    r.event(notice());
    assert_eq!(r.toast_texts().len(), 1);
}

/// Regression: the box of a failed refresh stayed after a later one worked, and had no way out.
#[test]
fn a_drive_error_box_goes_away_when_it_is_over_or_closed() {
    for lang in [crate::i18n::Lang::EnUs, crate::i18n::Lang::PtBr] {
        crate::i18n::set_lang(lang);
        let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
        let message = "Could not refresh imported chat Fotos";
        let notice = || Event::Notice {
            drive: Some("d1".into()),
            message: message.into(),
        };
        let cleared = || Event::NoticeCleared {
            drive: "d1".into(),
            message: message.into(),
        };

        r.event(notice());
        r.event(cleared());
        assert_eq!(r.m().card_errors.get("d1"), None);

        // another problem reported meanwhile is not cleared with it
        r.event(notice());
        r.event(Event::Notice {
            drive: Some("d1".into()),
            message: "upload of a.txt failed, retrying".into(),
        });
        r.event(cleared());
        assert!(r.m().card_errors.contains_key("d1"));

        r.act(Action::DismissCardError("d1".into()));
        assert_eq!(r.m().card_errors.get("d1"), None);
    }
    crate::i18n::set_lang(crate::i18n::Lang::EnUs);
}

/// The error box is not a dialog: closing the window works while it is shown.
#[test]
fn closing_the_window_works_while_a_drive_shows_an_error() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.c.model.prefs.tray_hint_shown = true;
    r.event(Event::Notice {
        drive: Some("d1".into()),
        message: "Could not refresh imported chat Fotos".into(),
    });
    r.take_sent();
    r.effects();
    r.act(Action::CloseRequested);
    assert_eq!(r.effects(), vec![Effect::HideWindow]);
}

/// Regression: the card went on saying the backup was postponed after the retry published it.
#[test]
fn a_published_backup_clears_only_the_backup_notice_of_the_card() {
    for lang in [crate::i18n::Lang::EnUs, crate::i18n::Lang::PtBr] {
        crate::i18n::set_lang(lang);
        for message in [
            "backup postponed until this PC's changes are uploaded and sent to the other PCs; check Uploads for paused or failed files",
            "snapshot failed: disk full",
        ] {
            let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
            let notice = |message: &str| Event::Notice {
                drive: Some("d1".into()),
                message: message.into(),
            };
            let published = || Event::BackupPublished { drive: "d1".into() };

            r.event(notice(message));
            assert!(r.m().card_errors.contains_key("d1"), "{message}");
            r.event(published());
            assert_eq!(r.m().card_errors.get("d1"), None, "{message}");

            r.event(notice(message));
            r.event(notice("upload of a.txt failed, retrying"));
            r.event(published());
            assert!(r.m().card_errors.contains_key("d1"), "{message}");
        }
    }
    crate::i18n::set_lang(crate::i18n::Lang::EnUs);
}

/// The same for a backup asked for in this window and refused.
#[test]
fn a_published_backup_clears_a_refused_backup_request() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.act(Action::SnapshotNow("d1".into()));
    r.reply(
        |b| matches!(b, RequestBody::SnapshotNow { .. }),
        server(
            ErrorCode::Conflict,
            "backup postponed until this PC's changes are uploaded and sent to the other PCs; check Uploads for paused or failed files",
        ),
    );
    assert!(r.m().card_errors.contains_key("d1"));
    r.event(Event::BackupPublished { drive: "d1".into() });
    assert_eq!(r.m().card_errors.get("d1"), None);
}

#[test]
fn agent_notice_templates_are_localized_before_they_reach_toasts() {
    crate::i18n::set_lang(crate::i18n::Lang::PtBr);
    let notices = [
        ("snapshot failed: disk full", "Falha no backup: disk full"),
        ("QR login: timed out", "Falha no login por QR: timed out"),
        (
            "remote snapshot head 7 changed; the local catalog was kept as a conflict copy at D:\\TeleFS\\drive",
            "O cabeçalho remoto do instantâneo 7 mudou; o catálogo local foi preservado como cópia de conflito em D:\\TeleFS\\drive",
        ),
        (
            "3 events were dropped because this client was too slow",
            "3 eventos foram descartados porque este cliente estava lento",
        ),
    ];

    for (message, expected) in notices {
        let mut r = Rig::logged_in(vec![]);
        r.event(Event::Notice {
            drive: None,
            message: message.into(),
        });
        assert_eq!(r.toast_texts()[0].1, expected, "{message}");
    }
    crate::i18n::set_lang(crate::i18n::Lang::EnUs);
}

#[test]
fn agent_messages_that_carry_a_value_are_translated() {
    crate::i18n::set_lang(crate::i18n::Lang::PtBr);
    for (message, expected) in [
        (
            "mount failed: the mount folder D:\\a is not empty; choose an empty folder",
            "Falha ao montar: a pasta de montagem D:\\a não está vazia; escolha uma pasta vazia",
        ),
        (
            "mount failed: the mount point D:\\a is a file, not a folder",
            "Falha ao montar: o ponto de montagem D:\\a é um arquivo, não uma pasta",
        ),
        (
            "mount failed: the mount point D:\\a is a link to another place; choose an empty folder",
            "Falha ao montar: o ponto de montagem D:\\a é um atalho para outro lugar; escolha uma pasta vazia",
        ),
        (
            "mount failed: cannot inspect the mount folder D:\\a: denied",
            "Falha ao montar: não foi possível examinar a pasta de montagem D:\\a: denied",
        ),
        (
            "catalog restore needs recovery before mounting: disk full",
            "A restauração do catálogo precisa ser recuperada antes de montar: disk full",
        ),
        (
            "could not install the remote catalog: disk full",
            "Não foi possível instalar o catálogo remoto: disk full",
        ),
        (
            "could not install the restored catalog (the current one is kept): disk full",
            "Não foi possível instalar o catálogo restaurado (o atual foi mantido): disk full",
        ),
        (
            "Could not refresh imported chat Fotos",
            "Não foi possível atualizar a conversa importada Fotos",
        ),
        (
            "a drive is still unmounting; retry shutdown after it finishes",
            "Um drive ainda está sendo desmontado; tente encerrar novamente depois que terminar",
        ),
        (
            "a drive is still unmounting; retry sign-out after it finishes",
            "Um drive ainda está sendo desmontado; tente sair da conta de novo quando terminar",
        ),
        (
            "could not delete the local files of the removed drive: denied",
            "Não foi possível apagar os arquivos locais do drive removido: denied",
        ),
        (
            "Watched folder: could not send a.jpg: denied",
            "Pasta vigiada: could not send a.jpg: denied",
        ),
    ] {
        assert_eq!(super::localized_message(message), expected, "{message}");
    }
    crate::i18n::set_lang(crate::i18n::Lang::EnUs);
}

// --- transfers and backup ---------------------------------------------------------------------

#[test]
fn unverified_files_are_listed_and_resolved_one_by_one() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.act(Action::LoadUnverified("d1".into()));
    assert_eq!(
        r.take_sent(),
        vec![RequestBody::ListUnverified { drive: "d1".into() }]
    );
    r.reply(
        |b| matches!(b, RequestBody::ListUnverified { .. }),
        Ok(ResponseBody::Unverified {
            paths: vec!["/a.txt".into(), "/b.txt".into()],
        }),
    );
    assert_eq!(r.m().unverified["d1"].len(), 2);
    r.act(Action::ResolveUnverified {
        drive: "d1".into(),
        path: "/a.txt".into(),
        keep: true,
    });
    assert_eq!(
        r.sent(),
        vec![RequestBody::ResolveUnverified {
            drive: "d1".into(),
            path: "/a.txt".into(),
            keep: true
        }]
    );
    r.reply(
        |b| matches!(b, RequestBody::ResolveUnverified { .. }),
        Ok(ResponseBody::Ack),
    );
    assert_eq!(r.m().unverified["d1"], vec!["/b.txt".to_string()]);
}

#[test]
fn snapshot_now_and_restore_with_confirmation() {
    let mut r = Rig::logged_in(vec![
        drive("d1", DriveState::Mounted),
        drive("d2", DriveState::Stopped),
    ]);
    r.act(Action::SnapshotNow("d1".into()));
    assert!(r.m().is_busy(&Busy::Snapshot("d1".into())));
    r.reply(
        |b| matches!(b, RequestBody::SnapshotNow { .. }),
        Ok(ResponseBody::Snapshot(SnapshotInfo {
            message_id: 77,
            size: 2048,
            published_at_ms: 1_700_000_000_000,
        })),
    );
    assert_eq!(r.m().snapshots["d1"].message_id, 77);
    assert_eq!(
        r.m().drive("d1").unwrap().last_snapshot_at_ms,
        Some(1_700_000_000_000)
    );
    assert!(!r.m().is_busy(&Busy::Snapshot("d1".into())));
    // A mounted drive is unmounted first, then the separate restore confirmation is shown.
    r.mark();
    r.act(Action::AskRestore("d1".into()));
    assert!(matches!(
        r.m().dialog,
        Some(Dialog::UnmountBeforeRestore { ref drive, .. }) if drive == "d1"
    ));
    r.act(Action::ConfirmUnmountForRestore);
    assert_eq!(
        r.take_sent(),
        vec![RequestBody::Unmount { drive: "d1".into() }]
    );
    let mut stopped_d1 = drive("d1", DriveState::Stopped);
    stopped_d1.last_snapshot_at_ms = Some(1_700_000_000_000);
    r.reply(
        |b| matches!(b, RequestBody::Unmount { drive } if drive == "d1"),
        Ok(ResponseBody::Drive(stopped_d1)),
    );
    assert!(matches!(
        r.m().dialog,
        Some(Dialog::Restore { ref drive, .. }) if drive == "d1"
    ));
    r.act(Action::CloseDialog);
    r.act(Action::AskRestore("d2".into()));
    assert!(matches!(r.m().dialog, Some(Dialog::Restore { .. })));
    r.mark();
    r.act(Action::ConfirmRestore);
    assert_eq!(
        r.sent(),
        vec![RequestBody::RestoreCatalog { drive: "d2".into() }]
    );
    r.reply(
        |b| matches!(b, RequestBody::RestoreCatalog { .. }),
        Ok(ResponseBody::Ack),
    );
    assert_eq!(r.m().dialog, None);
    assert_eq!(r.toast_texts().last().unwrap().0, ToastKind::Success);
    assert!(
        r.toast_texts()
            .last()
            .unwrap()
            .1
            .contains("was restored from its latest backup")
    );
}

#[test]
fn update_checks_are_manual_and_only_a_prepared_release_opens() {
    let mut r = Rig::logged_in(vec![]);
    r.act(Action::Navigate(Page::Settings));
    assert!(
        r.take_sent().is_empty(),
        "opening Settings must not check online"
    );

    r.act(Action::CheckForUpdates);
    assert_eq!(r.take_sent(), vec![RequestBody::CheckForUpdates]);
    r.reply(
        |body| *body == RequestBody::CheckForUpdates,
        Ok(ResponseBody::UpdateCheck(UpdateInfo {
            current_version: "1.0.1".into(),
            available: Some(AvailableUpdate {
                version: "1.0.2".into(),
                release_notes: "Small fixes".into(),
            }),
        })),
    );
    assert_eq!(
        r.m().update_info,
        Some(UpdateInfo {
            current_version: "1.0.1".into(),
            available: Some(AvailableUpdate {
                version: "1.0.2".into(),
                release_notes: "Small fixes".into(),
            }),
        })
    );

    r.act(Action::PrepareUpdate("1.0.2".into()));
    assert_eq!(
        r.take_sent(),
        vec![RequestBody::PrepareUpdate {
            version: "1.0.2".into(),
        }]
    );
    r.reply(
        |body| matches!(body, RequestBody::PrepareUpdate { .. }),
        Ok(ResponseBody::UpdatePrepared {
            version: "1.0.2".into(),
            installer_path: r"D:\Temp\verified-setup.exe".into(),
        }),
    );
    assert_eq!(
        r.effects(),
        vec![Effect::OpenPath(r"D:\Temp\verified-setup.exe".into())]
    );
}

#[test]
fn a_prepared_installer_for_a_different_release_is_not_opened() {
    let mut r = Rig::logged_in(vec![]);
    r.act(Action::CheckForUpdates);
    r.take_sent();
    r.reply(
        |body| *body == RequestBody::CheckForUpdates,
        Ok(ResponseBody::UpdateCheck(UpdateInfo {
            current_version: "1.0.1".into(),
            available: Some(AvailableUpdate {
                version: "1.0.2".into(),
                release_notes: String::new(),
            }),
        })),
    );
    r.act(Action::PrepareUpdate("1.0.2".into()));
    r.take_sent();
    r.reply(
        |body| matches!(body, RequestBody::PrepareUpdate { .. }),
        Ok(ResponseBody::UpdatePrepared {
            version: "1.0.3".into(),
            installer_path: r"D:\Temp\wrong-version.exe".into(),
        }),
    );

    assert!(r.effects().is_empty());
    assert_eq!(
        r.m().update_error.as_deref(),
        Some("The prepared installer did not match the checked release.")
    );
}

#[test]
fn opening_sync_page_loads_chat_choices_and_folder_routes() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Stopped)]);
    r.mark();

    r.act(Action::Navigate(Page::Backup));

    assert_eq!(
        r.take_sent(),
        vec![
            RequestBody::ListAvailableChats,
            RequestBody::ListImportedChats,
            RequestBody::ListFolderChannels { drive: "d1".into() },
        ]
    );
    r.reply(
        |body| *body == RequestBody::ListAvailableChats,
        Ok(ResponseBody::AvailableChats {
            chats: vec![ChatInfo {
                id: -1001,
                title: "Archive channel".into(),
                kind: ChatKind::Channel,
            }],
        }),
    );
    assert_eq!(r.m().available_chats[0].title, "Archive channel");
    r.reply(
        |body| *body == RequestBody::ListImportedChats,
        Ok(ResponseBody::ImportedChats {
            drives: vec![ImportedChatInfo {
                id: -1002,
                title: "Reference group".into(),
                kind: ChatKind::Group,
                options: Default::default(),
            }],
        }),
    );
    assert_eq!(r.m().imported_chats[0].title, "Reference group");
    r.reply(
        |body| matches!(body, RequestBody::ListFolderChannels { drive } if drive == "d1"),
        Ok(ResponseBody::FolderChannels {
            drive: "d1".into(),
            mappings: vec![FolderChannelInfo {
                folder: "/Archive".into(),
                chat_id: -1001,
                channel_id: 42,
                remote_file_count: 0,
                sync_state: FolderSyncState::Syncing,
            }],
        }),
    );
    assert_eq!(r.m().folder_channels["d1"][0].channel_id, 42);
}

#[test]
fn failed_conversation_list_stays_visible_until_retry_succeeds() {
    let mut r = Rig::logged_in(vec![]);
    r.mark();

    r.act(Action::Navigate(Page::Backup));
    r.reply(
        |body| *body == RequestBody::ListAvailableChats,
        Err(ReplyError::Transport("connection timed out".into())),
    );
    assert_eq!(
        r.m().available_chats_error.as_deref(),
        Some("connection timed out")
    );
    assert!(r.m().available_chats.is_empty());

    r.act(Action::RefreshSyncData);
    assert!(r.sent().contains(&RequestBody::ListAvailableChats));
    r.reply(
        |body| *body == RequestBody::ListAvailableChats,
        Ok(ResponseBody::AvailableChats {
            chats: vec![ChatInfo {
                id: -1001,
                title: "Archive channel".into(),
                kind: ChatKind::Channel,
            }],
        }),
    );
    assert_eq!(r.m().available_chats.len(), 1);
    assert_eq!(r.m().available_chats_error, None);
}

#[test]
fn conversation_filter_selects_multiple_chats_and_imports_each_once() {
    let mut r = Rig::logged_in(vec![]);
    r.c.model.available_chats = vec![
        ChatInfo {
            id: -1001,
            title: "Archive channel".into(),
            kind: ChatKind::Channel,
        },
        ChatInfo {
            id: -1003,
            title: "Project group".into(),
            kind: ChatKind::Group,
        },
        ChatInfo {
            id: -1005,
            title: "Saved messages".into(),
            kind: ChatKind::SavedMessages,
        },
    ];
    r.c.model.imported_chats = vec![ImportedChatInfo {
        id: -1005,
        title: "Saved messages".into(),
        kind: ChatKind::SavedMessages,
        options: Default::default(),
    }];
    r.mark();

    r.act(Action::SetConversationFilter("project".into()));
    assert_eq!(
        r.m()
            .filtered_available_chats()
            .iter()
            .map(|chat| chat.id)
            .collect::<Vec<_>>(),
        vec![-1003]
    );
    r.act(Action::SelectAllFilteredChats);
    assert_eq!(r.m().selected_import_chats, BTreeSet::from([-1003]));
    r.act(Action::SetImportChatSelected {
        chat_id: -1003,
        selected: false,
    });
    assert!(r.m().selected_import_chats.is_empty());

    r.act(Action::SetConversationFilter(String::new()));
    r.act(Action::SelectAllFilteredChats);
    r.act(Action::ClearSelectedChats);
    assert!(r.m().selected_import_chats.is_empty());
    r.act(Action::SelectAllFilteredChats);
    assert_eq!(r.m().selected_import_chats, BTreeSet::from([-1003, -1001]));

    r.act(Action::ImportSelectedChats);
    assert_eq!(
        r.take_sent(),
        vec![
            RequestBody::ImportChat {
                chat_id: -1003,
                options: Default::default()
            },
            RequestBody::ImportChat {
                chat_id: -1001,
                options: Default::default()
            },
        ]
    );
    assert!(r.m().is_busy(&Busy::ChatImport(-1003)));
    assert!(r.m().is_busy(&Busy::ChatImport(-1001)));

    r.act(Action::ImportSelectedChats);
    assert!(r.sent().is_empty(), "in-flight imports are not duplicated");

    r.reply(
        |body| matches!(body, RequestBody::ImportChat { chat_id: -1003, .. }),
        Ok(ResponseBody::ImportedChat(ImportedChatInfo {
            id: -1003,
            title: "Project group".into(),
            kind: ChatKind::Group,
            options: Default::default(),
        })),
    );
    assert!(!r.m().selected_import_chats.contains(&-1003));
    assert!(r.m().selected_import_chats.contains(&-1001));
    r.reply(
        |body| matches!(body, RequestBody::ImportChat { chat_id: -1001, .. }),
        Ok(ResponseBody::ImportedChat(ImportedChatInfo {
            id: -1001,
            title: "Archive channel".into(),
            kind: ChatKind::Channel,
            options: Default::default(),
        })),
    );
    assert!(r.m().selected_import_chats.is_empty());
    assert_eq!(r.m().imported_chats.len(), 3);
}

#[test]
fn snapshot_interval_change_updates_the_drive_after_the_agent_acknowledges_it() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Stopped)]);
    r.mark();

    r.act(Action::SetSnapshotInterval {
        drive: "d1".into(),
        interval_secs: 7_333,
        daily_at: None,
    });

    assert_eq!(
        r.take_sent(),
        vec![RequestBody::SetSnapshotInterval {
            drive: "d1".into(),
            interval_secs: 7_333,
            daily_at: None,
        }]
    );
    assert!(r.m().is_busy(&Busy::SnapshotInterval("d1".into())));
    let mut updated = drive("d1", DriveState::Stopped);
    updated.snapshot_interval_secs = 7_333;
    r.reply(
        |body| matches!(body, RequestBody::SetSnapshotInterval { .. }),
        Ok(ResponseBody::Drive(updated)),
    );
    assert_eq!(r.m().drive("d1").unwrap().snapshot_interval_secs, 7_333);
    assert!(!r.m().is_busy(&Busy::SnapshotInterval("d1".into())));
}

#[test]
fn selected_chat_import_and_document_listing_use_agent_replies() {
    let mut r = Rig::logged_in(vec![]);
    r.mark();

    r.act(Action::ImportChat(-1001));

    assert_eq!(
        r.take_sent(),
        vec![RequestBody::ImportChat {
            chat_id: -1001,
            options: Default::default()
        }]
    );
    assert!(r.m().is_busy(&Busy::ChatImport(-1001)));
    r.reply(
        |body| matches!(body, RequestBody::ImportChat { chat_id: -1001, .. }),
        Ok(ResponseBody::ImportedChat(ImportedChatInfo {
            id: -1001,
            title: "Archive channel".into(),
            kind: ChatKind::Channel,
            options: Default::default(),
        })),
    );
    assert_eq!(r.m().imported_chats[0].id, -1001);
    assert!(!r.m().is_busy(&Busy::ChatImport(-1001)));

    r.act(Action::LoadChatDocuments(-1001));
    assert_eq!(
        r.take_sent(),
        vec![RequestBody::ListImportedChatDocuments { chat_id: -1001 }]
    );
    r.reply(
        |body| {
            matches!(
                body,
                RequestBody::ListImportedChatDocuments { chat_id: -1001 }
            )
        },
        Ok(ResponseBody::ChatDocuments {
            documents: vec![ChatDocumentInfo {
                message_id: 9,
                name: "notes.txt".into(),
                size: 12,
            }],
            truncated: false,
        }),
    );
    assert_eq!(r.m().chat_documents[&-1001][0].name, "notes.txt");
}

fn rig_with_imported_chat() -> Rig {
    let mut r = Rig::logged_in(vec![]);
    r.c.model.imported_chats = vec![ImportedChatInfo {
        id: -1001,
        title: "Archive channel".into(),
        kind: ChatKind::Channel,
        options: Default::default(),
    }];
    r
}

#[test]
fn removing_an_import_clears_its_local_listing_after_the_agent_confirms() {
    let mut r = rig_with_imported_chat();
    r.c.model.chat_documents.insert(
        -1001,
        vec![ChatDocumentInfo {
            message_id: 4,
            name: "notes.txt".into(),
            size: 12,
        }],
    );
    r.c.model.chat_documents_truncated.insert(-1001);
    r.c.model
        .chat_documents_error
        .insert(-1001, "offline".into());

    r.act(Action::RemoveImportedChat(-1001));
    assert!(r.m().is_busy(&Busy::ChatRemoval(-1001)));
    r.reply(
        |body| matches!(body, RequestBody::RemoveImportedChat { chat_id: -1001 }),
        Ok(ResponseBody::Ack),
    );

    assert!(!r.m().is_busy(&Busy::ChatRemoval(-1001)));
    assert!(r.m().imported_chats.is_empty());
    assert!(!r.m().chat_documents.contains_key(&-1001));
    assert!(!r.m().chat_documents_truncated.contains(&-1001));
    assert!(!r.m().chat_documents_error.contains_key(&-1001));
}

fn listing(body: &RequestBody) -> bool {
    matches!(
        body,
        RequestBody::ListImportedChatDocuments { chat_id: -1001 }
    )
}

#[test]
fn a_failed_file_listing_stays_visible_under_the_chat_until_the_next_try() {
    let mut r = rig_with_imported_chat();
    r.act(Action::LoadChatDocuments(-1001));
    r.reply(
        listing,
        server(
            ErrorCode::Internal,
            "Telegram is limiting requests right now. Try again in a few minutes.",
        ),
    );

    assert!(!r.m().is_busy(&Busy::ChatDocuments(-1001)));
    assert_eq!(
        r.m().chat_documents_error.get(&-1001).map(String::as_str),
        Some("Telegram is limiting requests right now. Try again in a few minutes.")
    );

    // Trying again clears the old message, and a good answer replaces the list.
    r.act(Action::LoadChatDocuments(-1001));
    assert!(r.m().chat_documents_error.is_empty());
    r.reply(
        listing,
        Ok(ResponseBody::ChatDocuments {
            documents: vec![],
            truncated: false,
        }),
    );
    assert!(r.m().chat_documents_error.is_empty());
    assert!(r.m().chat_documents[&-1001].is_empty());
}

#[test]
fn a_file_listing_the_agent_never_answered_is_reported_under_the_chat() {
    let mut r = rig_with_imported_chat();
    r.act(Action::LoadChatDocuments(-1001));
    r.reply(
        listing,
        Err(ReplyError::Transport("The agent request timed out.".into())),
    );

    assert_eq!(
        r.m().chat_documents_error.get(&-1001).map(String::as_str),
        Some("The agent request timed out.")
    );
}

#[test]
fn an_unexpected_answer_to_a_file_listing_is_reported_not_swallowed() {
    let mut r = rig_with_imported_chat();
    r.act(Action::LoadChatDocuments(-1001));
    r.reply(listing, Ok(ResponseBody::Ack));

    assert!(!r.m().is_busy(&Busy::ChatDocuments(-1001)));
    assert!(r.m().chat_documents_error.contains_key(&-1001));
    assert!(!r.m().chat_documents.contains_key(&-1001));
}

#[test]
fn a_cut_short_listing_is_marked_until_a_complete_one_replaces_it() {
    let mut r = rig_with_imported_chat();
    r.act(Action::LoadChatDocuments(-1001));
    r.reply(
        listing,
        Ok(ResponseBody::ChatDocuments {
            documents: vec![],
            truncated: true,
        }),
    );
    assert!(r.m().chat_documents_truncated.contains(&-1001));

    r.act(Action::LoadChatDocuments(-1001));
    r.reply(
        listing,
        Ok(ResponseBody::ChatDocuments {
            documents: vec![],
            truncated: false,
        }),
    );
    assert!(r.m().chat_documents_truncated.is_empty());
}

#[test]
fn a_listing_that_finishes_after_signing_out_leaves_nothing_behind() {
    let mut r = rig_with_imported_chat();
    r.act(Action::LoadChatDocuments(-1001));
    assert!(r.m().is_busy(&Busy::ChatDocuments(-1001)));

    r.act(Action::AskLogout);
    r.act(Action::ConfirmLogout);
    r.reply(
        |body| *body == RequestBody::AuthLogout,
        Ok(ResponseBody::Auth(AuthInfo::LoggedOut)),
    );
    assert!(!r.m().is_busy(&Busy::ChatDocuments(-1001)));

    r.reply(
        listing,
        Ok(ResponseBody::ChatDocuments {
            documents: vec![ChatDocumentInfo {
                message_id: 9,
                name: "late.txt".into(),
                size: 1,
            }],
            truncated: true,
        }),
    );
    assert!(r.m().chat_documents.is_empty());
    assert!(r.m().chat_documents_truncated.is_empty());
    assert!(r.m().chat_documents_error.is_empty());
}

#[test]
fn folder_channel_selection_sends_the_mapping_and_shows_the_saved_reply() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Stopped)]);
    r.mark();

    r.act(Action::SetFolderChannel {
        drive: "d1".into(),
        folder: "/Archive".into(),
        chat_id: Some(-1001),
    });

    assert_eq!(
        r.take_sent(),
        vec![RequestBody::SetFolderChannel {
            drive: "d1".into(),
            folder: "/Archive".into(),
            chat_id: Some(-1001),
        }]
    );
    assert!(r.m().is_busy(&Busy::FolderRoute("d1".into())));
    r.reply(
        |body| matches!(body, RequestBody::SetFolderChannel { .. }),
        Ok(ResponseBody::FolderChannels {
            drive: "d1".into(),
            mappings: vec![FolderChannelInfo {
                folder: "/Archive".into(),
                chat_id: -1001,
                channel_id: 42,
                remote_file_count: 0,
                sync_state: FolderSyncState::Syncing,
            }],
        }),
    );
    assert_eq!(r.m().folder_channels["d1"][0].chat_id, -1001);
    assert!(!r.m().is_busy(&Busy::FolderRoute("d1".into())));
}

#[test]
fn editing_a_folder_route_preselects_its_saved_channel() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Stopped)]);
    r.c.model.folder_channels.insert(
        "d1".into(),
        vec![FolderChannelInfo {
            folder: "/Archive".into(),
            chat_id: -1001,
            channel_id: 42,
            remote_file_count: 0,
            sync_state: FolderSyncState::Syncing,
        }],
    );

    r.act(Action::OpenFolderMapping {
        drive: "d1".into(),
        folder: Some("/Archive".into()),
    });

    assert_eq!(
        r.m().dialog,
        Some(Dialog::FolderMapping {
            drive: "d1".into(),
            folder: "/Archive".into(),
            chat_id: Some(-1001),
            error: None,
        })
    );
}

// --- settings, account, agent -----------------------------------------------------------------

#[test]
fn preferences_are_saved_and_autostart_goes_to_the_platform() {
    let mut r = Rig::logged_in(vec![]);
    r.act(Action::SetTheme(ThemeChoice::Dark));
    assert_eq!(r.m().prefs.theme, ThemeChoice::Dark);
    assert!(matches!(&r.effects()[..], [Effect::SaveSettings(p)] if p.theme == ThemeChoice::Dark));
    r.act(Action::SetZoom(7.0));
    assert_eq!(r.m().prefs.zoom, 2.0, "zoom is clamped");
    assert!(r.effects().is_empty(), "zoom saves after the drag settles");
    r.advance(0.31);
    assert!(matches!(
        r.effects().as_slice(),
        [Effect::SaveSettings(prefs)] if prefs.zoom == 2.0
    ));
    r.act(Action::SetAutostart(true));
    assert!(matches!(
        &r.effects()[..],
        [Effect::SaveSettings(p), Effect::SetAutostart(true)] if p.start_with_windows
    ));
    assert_eq!(
        serde_json::to_value(&r.m().prefs).unwrap()["start_with_windows"],
        true
    );
    r.act(Action::GetWinFsp);
    assert_eq!(r.effects(), vec![Effect::OpenUrl(WINFSP_URL.into())]);
    r.act(Action::CheckWinFsp);
    assert_eq!(r.effects(), vec![Effect::CheckEnvironment]);
}

#[test]
fn failed_write_mode_request_keeps_the_applied_choice_and_allows_retry() {
    let mut r = Rig::logged_in(vec![]);
    let previous_mode = r.m().prefs.write_mode;
    let previous_buffer_limit = r.m().prefs.write_buffer_mb;

    r.act(Action::SetWriteMode(WriteMode::SaferPowerLoss));
    r.reply(
        |body| matches!(body, RequestBody::SetWriteMode { .. }),
        server(ErrorCode::Internal, "write mode unavailable"),
    );

    assert_eq!(r.m().prefs.write_mode, previous_mode);
    assert_eq!(r.m().prefs.write_buffer_mb, previous_buffer_limit);
    assert!(
        r.effects().is_empty(),
        "do not save a mode the agent rejected"
    );
    assert!(!r.m().is_busy(&Busy::WriteMode));

    r.mark();
    r.act(Action::SetWriteMode(WriteMode::SaferPowerLoss));
    assert_eq!(
        r.sent(),
        vec![RequestBody::SetWriteMode {
            mode: WriteMode::SaferPowerLoss,
            buffer_limit_mb: previous_buffer_limit,
            upload_part_size_mb: None,
        }]
    );
    r.reply(
        |body| matches!(body, RequestBody::SetWriteMode { .. }),
        Ok(ResponseBody::Ack),
    );
    assert_eq!(r.m().prefs.write_mode, WriteMode::SaferPowerLoss);
    assert!(matches!(
        r.effects().as_slice(),
        [Effect::SaveSettings(prefs)] if prefs.write_mode == WriteMode::SaferPowerLoss
    ));
}

#[test]
fn write_mode_and_ram_limit_are_persisted_and_sent_to_the_agent() {
    // The default is the RAM buffer, so the change under test goes to the disk mode.
    let mut r = Rig::logged_in(vec![]);
    r.act(Action::SetWriteMode(WriteMode::SaferPowerLoss));

    assert_eq!(r.m().prefs.write_mode, WriteMode::SaveSsd);
    assert_eq!(
        r.sent(),
        vec![RequestBody::SetWriteMode {
            mode: WriteMode::SaferPowerLoss,
            buffer_limit_mb: telefs_ipc::protocol::DEFAULT_WRITE_BUFFER_MB,
            upload_part_size_mb: None,
        }]
    );
    assert!(r.effects().is_empty());

    r.reply(
        |body| matches!(body, RequestBody::SetWriteMode { .. }),
        Ok(ResponseBody::Ack),
    );
    assert_eq!(r.m().prefs.write_mode, WriteMode::SaferPowerLoss);
    assert!(matches!(
        r.effects().as_slice(),
        [Effect::SaveSettings(prefs)] if prefs.write_mode == WriteMode::SaferPowerLoss
    ));

    r.mark();
    r.act(Action::SetWriteBufferMb(9999));
    assert_eq!(
        r.m().prefs.write_buffer_mb,
        telefs_ipc::protocol::DEFAULT_WRITE_BUFFER_MB
    );
    assert!(r.effects().is_empty());
    assert_eq!(
        r.sent(),
        vec![RequestBody::SetWriteMode {
            mode: WriteMode::SaferPowerLoss,
            buffer_limit_mb: 9999,
            upload_part_size_mb: None,
        }]
    );
    r.reply(
        |body| matches!(body, RequestBody::SetWriteMode { .. }),
        Ok(ResponseBody::Ack),
    );
    assert_eq!(r.m().prefs.write_buffer_mb, 9999);
    assert!(matches!(
        r.effects().as_slice(),
        [Effect::SaveSettings(prefs)] if prefs.write_buffer_mb == 9999
    ));
}

#[test]
fn installer_shutdown_closes_the_window_without_stopping_the_agent() {
    let mut r = Rig::logged_in(vec![]);
    r.c.model.dialog = Some(Dialog::Logout);
    r.c.model.quit_for_update();

    assert!(r.m().quitting);
    assert!(r.m().dialog.is_none());
    assert_eq!(r.effects(), vec![Effect::Quit]);
}

#[test]
fn zoom_persistence_waits_for_the_slider_to_settle() {
    let mut r = Rig::logged_in(vec![]);
    r.act(Action::SetZoom(1.1));
    assert!(
        r.effects().is_empty(),
        "drag updates must not sync the settings file"
    );

    r.advance(0.2);
    r.act(Action::SetZoom(1.3));
    assert!(r.effects().is_empty());
    r.advance(0.2);
    assert!(r.effects().is_empty(), "the debounce resets while dragging");
    r.advance(0.11);
    assert!(matches!(
        r.effects().as_slice(),
        [Effect::SaveSettings(prefs)] if prefs.zoom == 1.3
    ));
}

#[test]
fn platform_failures_become_error_toasts() {
    let mut r = Rig::logged_in(vec![]);
    r.c.model
        .effect_failed("start with Windows", "access denied");
    let t = r.toast_texts();
    assert_eq!(t[0].0, ToastKind::Error);
    assert!(t[0].1.contains("access denied"));
}

#[test]
fn logging_out_asks_first() {
    let mut r = Rig::logged_in(vec![]);
    r.act(Action::AskLogout);
    assert_eq!(r.m().dialog, Some(Dialog::Logout));
    assert!(r.sent().is_empty());
    r.act(Action::ConfirmLogout);
    assert_eq!(r.sent(), vec![RequestBody::AuthLogout]);
    r.reply(
        |b| *b == RequestBody::AuthLogout,
        Ok(ResponseBody::Auth(AuthInfo::LoggedOut)),
    );
    assert_eq!(r.m().dialog, None);
    assert!(matches!(r.m().screen(), Screen::Login(_)));
}

#[test]
fn logging_out_clears_account_scoped_chat_and_route_state() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Stopped)]);
    r.c.model.available_chats = vec![ChatInfo {
        id: -1001,
        title: "Old account source".into(),
        kind: ChatKind::Channel,
    }];
    r.c.model.imported_chats = vec![ImportedChatInfo {
        id: -1001,
        title: "Old account source".into(),
        kind: ChatKind::Channel,
        options: Default::default(),
    }];
    r.c.model.chat_documents.insert(-1001, vec![]);
    r.c.model
        .chat_documents_error
        .insert(-1001, "old failure".into());
    r.c.model.folder_channels.insert(
        "d1".into(),
        vec![FolderChannelInfo {
            folder: "/Archive".into(),
            chat_id: -1001,
            channel_id: 42,
            remote_file_count: 0,
            sync_state: FolderSyncState::Syncing,
        }],
    );
    r.c.model.conversation_filter = "old account".into();
    r.c.model.selected_import_chats.insert(-1001);

    r.act(Action::AskLogout);
    r.act(Action::ConfirmLogout);
    r.reply(
        |body| *body == RequestBody::AuthLogout,
        Ok(ResponseBody::Auth(AuthInfo::LoggedOut)),
    );

    assert!(r.m().available_chats.is_empty());
    assert!(r.m().imported_chats.is_empty());
    assert!(r.m().chat_documents.is_empty());
    assert!(r.m().chat_documents_error.is_empty());
    assert!(r.m().folder_channels.is_empty());
    assert!(r.m().conversation_filter.is_empty());
    assert!(r.m().selected_import_chats.is_empty());
}

#[test]
fn stopping_the_agent_warns_about_unfinished_uploads() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.event(Event::Transfers(DriveTransfers {
        drive: "d1".into(),
        stats: TransferInfo {
            queued: 2,
            uploading: 1,
            staged: 1,
            pending_bytes: 9_000,
            ..TransferInfo::default()
        },
    }));
    r.act(Action::AskStopAgent);
    assert_eq!(
        r.m().dialog,
        Some(Dialog::StopAgent {
            pending_files: 4,
            pending_bytes: 9_000
        })
    );
    r.act(Action::ConfirmStopAgent);
    assert_eq!(r.sent(), vec![RequestBody::Shutdown]);
    assert!(!r.m().quitting);
    r.reply(|body| *body == RequestBody::Shutdown, Ok(ResponseBody::Ack));
    assert!(r.m().quitting);
    assert_eq!(r.effects(), vec![Effect::Quit]);
}

#[test]
fn quitting_from_the_tray_confirms_pending_work_and_waits_for_agent_shutdown() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.event(Event::Transfers(DriveTransfers {
        drive: "d1".into(),
        stats: TransferInfo {
            uploading: 1,
            queued: 2,
            pending_bytes: 9_000,
            ..TransferInfo::default()
        },
    }));
    r.mark();

    r.act(Action::Tray(TrayCommand::Quit));

    assert_eq!(
        r.m().dialog,
        Some(Dialog::StopAgent {
            pending_files: 3,
            pending_bytes: 9_000,
        })
    );
    assert!(r.sent().is_empty(), "shutdown waits for user confirmation");

    r.act(Action::ConfirmStopAgent);
    assert_eq!(r.sent(), vec![RequestBody::Shutdown]);
    assert!(!r.m().quitting, "keep the UI open until the agent replies");

    r.reply(|body| *body == RequestBody::Shutdown, Ok(ResponseBody::Ack));
    assert!(r.m().quitting);
    assert_eq!(r.effects(), vec![Effect::Quit]);
}

#[test]
fn diagnostics_fetch_and_copy_the_log() {
    let mut r = Rig::logged_in(vec![]);
    r.act(Action::LoadLogs);
    assert_eq!(
        r.sent(),
        vec![RequestBody::Diagnostics {
            max_lines: LOG_LINES,
            cleared: Vec::new(),
        }]
    );
    r.reply(
        |b| matches!(b, RequestBody::Diagnostics { .. }),
        Ok(ResponseBody::Logs {
            lines: vec!["one".into(), "two".into()],
        }),
    );
    assert_eq!(r.m().logs, vec!["one".to_string(), "two".to_string()]);
    r.act(Action::CopyLogs);
    assert_eq!(r.effects(), vec![Effect::CopyText("one\ntwo".into())]);
}

/// Clearing only forgets what was shown: nothing is asked of the agent, which alone touches the
/// log files, and the choice outlives the window.
#[test]
fn cleared_log_lines_stay_out_of_the_view_and_the_copy() {
    let old = "2000-01-01T00:00:00.000000Z  INFO old".to_owned();
    let new = "2999-01-01T00:00:00.000000Z  INFO new".to_owned();
    let file = vec![
        old.clone(),
        "  trace of old".into(),
        new.clone(),
        "  trace of new".into(),
    ];
    let load = |r: &mut Rig, lines: &[String]| {
        r.act(Action::LoadLogs);
        r.reply(
            |b| matches!(b, RequestBody::Diagnostics { .. }),
            Ok(ResponseBody::Logs {
                lines: lines.to_vec(),
            }),
        );
    };
    let mut r = Rig::logged_in(vec![]);
    load(&mut r, &file[..2]);
    r.mark();
    r.effects();

    r.act(Action::ClearLogs);
    assert!(r.m().logs.is_empty());
    assert!(r.sent().is_empty(), "the files are left alone");
    let effects = r.effects();
    let [Effect::SaveSettings(saved)] = &effects[..] else {
        panic!("only the choice is saved: {effects:?}");
    };

    load(&mut r, &file);
    assert_eq!(r.m().logs, file[2..]);
    r.act(Action::CopyLogs);
    assert_eq!(r.effects(), vec![Effect::CopyText(file[2..].join("\n"))]);

    // the window is closed and opened again
    let mut again = Rig::logged_in(vec![]);
    again.c.model.prefs = saved.clone();
    load(&mut again, &file);
    assert_eq!(again.m().logs, file[2..]);
}

#[test]
fn closing_the_window_hides_it_and_explains_that_once() {
    let mut r = Rig::logged_in(vec![]);
    r.act(Action::CloseRequested);
    assert_eq!(r.m().dialog, Some(Dialog::CloseHint));
    assert!(r.effects().is_empty());
    r.act(Action::ConfirmCloseHint);
    assert!(r.m().prefs.tray_hint_shown);
    let fx = r.effects();
    assert!(fx.contains(&Effect::HideWindow), "{fx:?}");
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::SaveSettings(p) if p.tray_hint_shown))
    );
    r.act(Action::CloseRequested);
    assert_eq!(r.effects(), vec![Effect::HideWindow]);
    // without the tray preference, closing asks for a graceful agent shutdown
    r.c.model.prefs.close_to_tray = false;
    r.act(Action::CloseRequested);
    assert!(r.effects().is_empty());
    assert_eq!(
        r.m().dialog,
        Some(Dialog::StopAgent {
            pending_files: 0,
            pending_bytes: 0,
        })
    );
}

#[test]
fn closing_without_tray_quits_even_if_the_agent_is_offline() {
    let mut r = Rig::logged_in(vec![]);
    r.incoming(Incoming::Disconnected {
        reason: "agent unavailable".into(),
    });
    let _ = r.effects();
    r.c.model.prefs.close_to_tray = false;

    r.act(Action::CloseRequested);

    assert!(
        r.m().quitting,
        "the window must not wait for a shutdown reply"
    );
    assert_eq!(r.effects(), vec![Effect::Quit]);
    assert!(r.m().dialog.is_none());
}

#[test]
fn tray_menu_follows_the_drive_states() {
    let mut locked = drive("d3", DriveState::Locked);
    locked.encrypted = true;
    let mut r = Rig::logged_in(vec![
        drive("d1", DriveState::Mounted),
        drive("d2", DriveState::Stopped),
        locked,
    ]);
    let menu: Vec<_> = r.m().tray_menu().into_iter().map(|e| e.command).collect();
    assert_eq!(
        menu,
        vec![
            TrayCommand::Show,
            TrayCommand::OpenDrive("d1".into()),
            TrayCommand::Unmount("d1".into()),
            TrayCommand::Mount("d2".into()),
            TrayCommand::Unlock("d3".into()),
            TrayCommand::Quit,
        ]
    );
    assert_eq!(r.m().tray_menu()[1].label, "Open X: (Drive d1)");
    r.act(Action::Tray(TrayCommand::Mount("d2".into())));
    assert_eq!(r.sent(), vec![RequestBody::Mount { drive: "d2".into() }]);
    r.act(Action::Tray(TrayCommand::Unlock("d3".into())));
    assert_eq!(r.effects(), vec![Effect::ShowWindow]);
    assert!(matches!(r.m().dialog, Some(Dialog::Unlock { .. })));
    r.act(Action::Tray(TrayCommand::Quit));
    assert!(r.effects().is_empty());
    assert!(matches!(r.m().dialog, Some(Dialog::StopAgent { .. })));
    // offline: only open and quit
    r.incoming(Incoming::Disconnected { reason: "x".into() });
    let menu: Vec<_> = r.m().tray_menu().into_iter().map(|e| e.command).collect();
    assert_eq!(menu, vec![TrayCommand::Show, TrayCommand::Quit]);
}

#[test]
fn the_ram_buffer_is_capped_by_the_memory_of_the_pc_the_model_runs_on() {
    // All of 16 GiB is 16384 MB. The expected value comes from the environment the model is given,
    // so it holds on any machine that runs the test.
    let mut r = Rig::logged_in(vec![]);
    r.c.model.set_environment(Environment {
        pc_memory_bytes: Some(16 << 30),
        ..env()
    });
    r.act(Action::SetWriteBufferMb(
        telefs_ipc::protocol::MAX_WRITE_BUFFER_MB,
    ));
    assert_eq!(
        r.sent(),
        vec![RequestBody::SetWriteMode {
            mode: WriteMode::SaveSsd,
            buffer_limit_mb: 16384,
            upload_part_size_mb: None,
        }]
    );
}

#[test]
fn winfsp_missing_is_reported() {
    let mut r = Rig::logged_in(vec![]);
    assert!(!r.m().winfsp_missing());
    r.c.model.set_environment(Environment {
        winfsp: WinFsp::Missing,
        ..env()
    });
    assert!(r.m().winfsp_missing());
}

#[test]
fn secrets_never_show_in_debug_output() {
    let mut r = Rig::online(AuthInfo::LoggedOut, vec![drive("d1", DriveState::Stopped)]);
    r.c.model.login.phone = SecretText("+5511987654321".into());
    r.c.model.login.password = SecretText("hunter2".into());
    r.c.model.dialog = Some(Dialog::Unlock {
        drive: "d1".into(),
        password: SecretText("pw-secret".into()),
        error: None,
    });
    r.event(Event::Auth(AuthInfo::QrPending {
        url: Secret::new("tg://login?token=SECRET"),
        expires: UNIX0 + 30,
    }));
    let s = format!("{:?}", r.m());
    for secret in ["5511987654321", "hunter2", "pw-secret", "SECRET"] {
        assert!(!s.contains(secret), "{secret} leaked");
    }
}

#[test]
fn navigation_changes_the_page() {
    let mut r = Rig::logged_in(vec![]);
    r.act(Action::Navigate(Page::Settings));
    assert_eq!(r.m().page, Page::Settings);
}

#[test]
fn navigation_has_one_uploads_page_and_no_separate_transfers_page() {
    let titles: Vec<_> = Page::ALL.iter().map(|page| page.title()).collect();
    assert_eq!(
        titles,
        [
            "Drives",
            "Uploads",
            "Sync & backup",
            "Settings",
            "Diagnostics"
        ]
    );
}

// --- first run, language, start with Windows ----------------------------------------------------

fn first_run_rig() -> Rig {
    let mut r = Rig::logged_in(vec![]);
    r.c.model.prefs = UiPrefs::first_run();
    r
}

#[test]
fn a_first_run_shows_the_welcome_screen_before_anything_else() {
    let r = first_run_rig();
    assert_eq!(r.m().screen(), Screen::Welcome);
    let r = Rig::logged_in(vec![]);
    assert_ne!(r.m().screen(), Screen::Welcome, "later runs skip it");
}

#[test]
fn the_language_follows_windows_until_the_person_chooses() {
    let mut r = first_run_rig();
    assert_eq!(r.m().lang(), crate::i18n::Lang::EnUs);
    r.c.model.env.system_lang = crate::i18n::Lang::PtBr;
    assert_eq!(
        r.m().lang(),
        crate::i18n::Lang::PtBr,
        "Windows in Portuguese"
    );
    r.act(Action::SetLanguage(crate::i18n::Lang::EnUs));
    assert_eq!(r.m().lang(), crate::i18n::Lang::EnUs);
    assert!(matches!(
        &r.effects()[..],
        [Effect::SaveSettings(p)] if p.lang == Some(crate::i18n::Lang::EnUs)
    ));
    assert_eq!(
        serde_json::to_value(&r.m().prefs).unwrap()["language"],
        "en-US"
    );
}

#[test]
fn finishing_setup_starts_with_windows_by_default() {
    let mut r = first_run_rig();
    r.act(Action::FinishSetup);
    assert!(r.m().prefs.setup_done);
    assert_ne!(r.m().screen(), Screen::Welcome);
    let effects = r.effects();
    assert!(matches!(&effects[0], Effect::SaveSettings(p) if p.setup_done));
    assert_eq!(effects[1], Effect::EnableAutostartByDefault);
}

#[test]
fn declining_is_saved_first_and_blocks_the_default() {
    let mut r = first_run_rig();
    r.act(Action::DeclineAutostart);
    assert!(!r.m().prefs.start_with_windows);
    let effects = r.effects();
    assert!(matches!(&effects[0], Effect::SaveSettings(p) if !p.start_with_windows));
    assert_eq!(effects[1], Effect::DisableAutostart);
    r.act(Action::FinishSetup);
    assert_eq!(
        r.effects()
            .iter()
            .filter(|e| **e == Effect::EnableAutostartByDefault)
            .count(),
        0,
        "an opt-out is never switched back on by finishing setup"
    );
}

#[test]
fn the_settings_switch_off_is_the_same_opt_out_and_on_is_an_explicit_yes() {
    let mut r = Rig::logged_in(vec![]);
    r.act(Action::SetAutostart(false));
    assert!(!r.m().prefs.start_with_windows);
    assert!(r.effects().contains(&Effect::DisableAutostart));
    r.act(Action::SetAutostart(true));
    assert!(
        r.m().prefs.start_with_windows,
        "an explicit yes clears the opt-out"
    );
}

#[test]
fn turning_it_off_reports_what_windows_says_afterwards() {
    let mut r = Rig::logged_in(vec![]);
    r.c.model.autostart_off_checked(false);
    assert_eq!(r.toast_texts()[0].0, ToastKind::Success);
    r.c.model.autostart_off_checked(true);
    assert!(r.toast_texts().iter().any(|(k, _)| *k == ToastKind::Error));
}

/// Regression (real PC): Diagnostics said "0 of 1 drives" while the drive was mounted, because
/// the counts came from the status asked once at connection time. They come from the live
/// drive list now.
#[test]
fn drive_counts_follow_the_live_drive_list_not_the_old_status() {
    let r = Rig::online(
        AuthInfo::LoggedIn,
        vec![
            drive("a", DriveState::Mounted),
            drive("b", DriveState::Stopped),
        ],
    );
    // the status answered at connection time still says 0 of 0
    assert_eq!(r.m().agent.as_ref().unwrap().mounted, 0);
    assert_eq!(r.m().drive_counts(), (1, 2));
}

#[test]
fn clearing_the_cache_needs_a_mounted_drive_and_a_confirmation() {
    let mut r = Rig::logged_in(vec![
        drive("d1", DriveState::Mounted),
        drive("d2", DriveState::Stopped),
    ]);
    r.act(Action::AskClearCache("d2".into()));
    assert_eq!(r.m().dialog, None);
    assert_eq!(r.toast_texts()[0].0, ToastKind::Error);
    r.act(Action::AskClearCache("d1".into()));
    assert_eq!(
        r.m().dialog,
        Some(Dialog::ClearCache {
            drive: "d1".into(),
            name: "Drive d1".into()
        })
    );
    assert!(
        r.sent().is_empty(),
        "nothing happens before the confirmation"
    );
    r.act(Action::ConfirmClearCache);
    assert_eq!(
        r.sent(),
        vec![RequestBody::ClearCache { drive: "d1".into() }]
    );
    r.reply(
        |b| matches!(b, RequestBody::ClearCache { .. }),
        Ok(ResponseBody::CacheCleared { freed_bytes: 1536 }),
    );
    assert_eq!(r.m().dialog, None);
    assert!(r.m().drive("d1").is_some());
    let toasts = r.toast_texts();
    let last = toasts.last().unwrap();
    assert_eq!(last.0, ToastKind::Success);
    assert_eq!(last.1, "Freed 1.5 KB");
}

#[test]
fn a_failed_cache_clear_keeps_the_confirmation_out_of_the_way_and_says_why() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.act(Action::AskClearCache("d1".into()));
    r.act(Action::ConfirmClearCache);
    r.reply(
        |b| matches!(b, RequestBody::ClearCache { .. }),
        server(
            ErrorCode::Conflict,
            "mount the drive first to clear its cache",
        ),
    );
    assert!(r.toast_texts().iter().any(|t| t.0 == ToastKind::Error));
    assert!(!r.m().is_busy(&Busy::Drive("d1".into())));
}

#[test]
fn the_freed_space_toast_follows_the_selected_language() {
    crate::i18n::set_lang(crate::i18n::Lang::PtBr);
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.act(Action::AskClearCache("d1".into()));
    r.act(Action::ConfirmClearCache);
    r.reply(
        |b| matches!(b, RequestBody::ClearCache { .. }),
        Ok(ResponseBody::CacheCleared { freed_bytes: 1536 }),
    );
    let text = r.toast_texts().last().unwrap().1.clone();
    crate::i18n::set_lang(crate::i18n::Lang::EnUs);
    assert_eq!(text, "Liberado 1,5 KB");
}

fn synced(on: bool) -> Event {
    Event::Sync(telefs_ipc::protocol::SyncStatus {
        drive: "d1".into(),
        on,
        remote_check_succeeded: true,
        pending: 0,
        waiting: 0,
        conflicts: 0,
        devices: Vec::new(),
    })
}

#[test]
fn turning_sync_on_does_not_count_the_check_made_while_it_was_off() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.event(synced(false));
    r.act(Action::SetDriveSync {
        drive: "d1".into(),
        enabled: true,
    });
    r.reply(
        |b| matches!(b, RequestBody::SetDriveSync { .. }),
        Ok(ResponseBody::Ack),
    );
    assert!(r.m().sync["d1"].on);
    assert!(r.m().sync_unchecked.contains("d1"));
    r.event(synced(true));
    assert!(!r.m().sync_unchecked.contains("d1"));
}

#[test]
fn a_drive_that_stops_being_mounted_forgets_where_its_sync_stood() {
    let mounted = || Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);

    let mut r = mounted();
    r.event(synced(true));
    r.event(Event::Drive(drive("d1", DriveState::Stopped)));
    assert!(r.m().sync.is_empty(), "unmount");

    let mut r = mounted();
    r.event(synced(true));
    r.incoming(Incoming::Disconnected {
        reason: "pipe closed".into(),
    });
    assert!(r.m().sync.is_empty(), "agent gone");

    let mut r = mounted();
    r.event(synced(true));
    r.event(Event::Auth(AuthInfo::LoggedOut));
    assert!(r.m().sync.is_empty(), "sign out");

    let mut r = mounted();
    r.event(synced(true));
    r.c.model.refresh();
    r.c.pump();
    r.reply(
        |b| *b == RequestBody::ListDrives,
        Ok(ResponseBody::Drives {
            drives: vec![drive("d1", DriveState::Stopped)],
        }),
    );
    assert!(r.m().sync.is_empty(), "drive list");
}

#[test]
fn the_unmounted_for_restore_toast_is_translated() {
    crate::i18n::set_lang(crate::i18n::Lang::PtBr);
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.act(Action::AskRestore("d1".into()));
    r.act(Action::ConfirmUnmountForRestore);
    r.reply(
        |b| matches!(b, RequestBody::Unmount { .. }),
        Ok(ResponseBody::Drive(drive("d1", DriveState::Stopped))),
    );
    let text = r.toast_texts().last().unwrap().1.clone();
    crate::i18n::set_lang(crate::i18n::Lang::EnUs);
    assert_eq!(
        text,
        "Drive d1 está desmontado. Confira os detalhes da restauração para continuar."
    );
}

/// Nothing sends transfer or drive events for a partly unmounted drive, while its uploads go on.
#[test]
fn a_partly_unmounted_drive_is_asked_about_every_second() {
    for (partly, asked) in [(true, true), (false, false)] {
        let mut d = drive("d1", DriveState::Mounted);
        d.partly_unmounted = partly;
        let mut r = Rig::logged_in(vec![d]);
        r.take_sent();
        r.advance(1.0);
        let sent = r.take_sent();
        assert_eq!(
            sent.iter()
                .any(|b| matches!(b, RequestBody::Transfers { drive: None })),
            asked,
            "{sent:?}"
        );
        assert_eq!(
            sent.iter().any(|b| matches!(b, RequestBody::ListDrives)),
            asked,
            "{sent:?}"
        );
    }
}

#[test]
fn the_tray_offers_to_unmount_a_partly_unmounted_drive_again() {
    let mut partly = drive("d1", DriveState::Error);
    partly.partly_unmounted = true;
    let r = Rig::logged_in(vec![partly]);
    let menu = r.m().tray_menu();
    assert!(
        menu.iter()
            .any(|e| e.command == TrayCommand::Unmount("d1".into())),
        "{menu:?}"
    );
    assert!(
        !menu
            .iter()
            .any(|e| e.command == TrayCommand::Mount("d1".into())),
        "{menu:?}"
    );
}

/// The agent still calls it mounted while the letter is there, but nothing syncs any more.
#[test]
fn a_partly_unmounted_drive_is_not_shown_as_mounted_or_up_to_date() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.event(Event::Sync(telefs_ipc::protocol::SyncStatus {
        drive: "d1".into(),
        on: true,
        remote_check_succeeded: true,
        pending: 0,
        waiting: 0,
        conflicts: 0,
        devices: Vec::new(),
    }));
    assert!(r.m().sync.contains_key("d1"));
    let mut partly = drive("d1", DriveState::Mounted);
    partly.partly_unmounted = true;
    r.event(Event::Drive(partly));
    assert_eq!(r.m().drive("d1").unwrap().state, DriveState::Error);
    assert_eq!(r.m().drive_counts(), (0, 1));
    assert!(!r.m().sync.contains_key("d1"));
}

#[test]
fn turning_off_a_damaged_sync_setting_updates_the_drive() {
    let off = RequestBody::SetDriveSync {
        drive: "d1".into(),
        enabled: false,
    };
    let mut damaged = drive("d1", DriveState::Stopped);
    damaged.sync_setting_damaged = true;
    let mut r = Rig::logged_in(vec![damaged]);
    r.act(Action::SetDriveSync {
        drive: "d1".into(),
        enabled: false,
    });
    r.reply(
        |body| *body == off,
        Ok(ResponseBody::Drive(drive("d1", DriveState::Stopped))),
    );
    assert!(!r.m().drives[0].sync_setting_damaged);
}

#[test]
fn drive_settings_set_the_drives_own_ram_buffer_above_4_gib() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Stopped)]);
    r.act(Action::OpenDriveSettings("d1".into()));
    let Some(Dialog::DriveSettings {
        write_buffer_mb, ..
    }) = &mut r.c.model.dialog
    else {
        panic!()
    };
    assert_eq!(*write_buffer_mb, None);
    *write_buffer_mb = Some(8192);
    r.act(Action::SubmitDriveSettings);
    assert!(r.sent().contains(&RequestBody::SetDriveWriteBuffer {
        drive: "d1".into(),
        write_buffer_mb: Some(8192),
    }));
    r.reply(
        |b| matches!(b, RequestBody::SetDriveWriteBuffer { .. }),
        Ok(ResponseBody::Ack),
    );
    r.reply(
        |b| matches!(b, RequestBody::SetStorageOptions { .. }),
        Ok(ResponseBody::Ack),
    );
    assert_eq!(r.m().drives[0].options.write_buffer_mb, Some(8192));
}

#[test]
fn the_recycle_bin_lists_restores_and_empties_only_after_asking() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.act(Action::OpenTrash("d1".into()));
    assert_eq!(
        r.take_sent(),
        vec![RequestBody::ListTrash { drive: "d1".into() }]
    );
    let item = |id: u64| telefs_ipc::protocol::TrashItem {
        id,
        path: format!("/{id}.txt"),
        size: 1,
        deleted_ms: 0,
    };
    r.reply(
        |b| matches!(b, RequestBody::ListTrash { .. }),
        Ok(ResponseBody::Trash {
            entries: vec![item(7), item(8)],
        }),
    );
    assert_eq!(r.m().trash["d1"].len(), 2);
    r.act(Action::RestoreTrash {
        drive: "d1".into(),
        id: 7,
    });
    assert_eq!(
        r.take_sent(),
        vec![RequestBody::RestoreTrash {
            drive: "d1".into(),
            id: 7
        }]
    );
    r.reply(
        |b| matches!(b, RequestBody::RestoreTrash { .. }),
        Ok(ResponseBody::Ack),
    );
    assert_eq!(r.m().trash["d1"], vec![item(8)]);
    // nothing is deleted before the person confirms
    r.take_sent();
    r.act(Action::AskEmptyTrash);
    assert_eq!(r.take_sent(), vec![]);
    r.act(Action::ConfirmEmptyTrash);
    assert_eq!(
        r.take_sent(),
        vec![RequestBody::EmptyTrash { drive: "d1".into() }]
    );
    r.reply(
        |b| matches!(b, RequestBody::EmptyTrash { .. }),
        Ok(ResponseBody::Ack),
    );
    assert!(r.m().trash["d1"].is_empty());
}

#[test]
fn a_recycle_bin_that_cannot_be_listed_does_not_stay_loading() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.act(Action::OpenTrash("d1".into()));
    r.reply(
        |b| matches!(b, RequestBody::ListTrash { .. }),
        server(ErrorCode::Internal, "disk error"),
    );
    assert_eq!(r.m().dialog, None, "the listing failed");

    r.act(Action::OpenTrash("d1".into()));
    r.incoming(Incoming::Disconnected {
        reason: "gone".into(),
    });
    assert_eq!(r.m().dialog, None, "the listing was lost with the agent");
}

fn version(id: u64) -> telefs_ipc::protocol::VersionItem {
    telefs_ipc::protocol::VersionItem {
        id,
        path: format!("/{id}.txt"),
        size: 1,
        saved_ms: 0,
        change: None,
    }
}

fn versions_view(r: &Rig) -> &VersionsView {
    match &r.m().dialog {
        Some(Dialog::Versions(view)) => view,
        other => panic!("{other:?}"),
    }
}

/// The versions window of `d1`, with its settings and `ids` listed.
fn open_versions(ids: &[u64], total: u64) -> Rig {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.act(Action::OpenVersions("d1".into()));
    assert_eq!(
        r.take_sent(),
        vec![
            RequestBody::GetVersionSettings { drive: "d1".into() },
            RequestBody::ListVersions {
                drive: "d1".into(),
                offset: 0
            },
        ]
    );
    r.reply(
        |b| matches!(b, RequestBody::GetVersionSettings { .. }),
        Ok(ResponseBody::VersionSettings(Default::default())),
    );
    r.reply(
        |b| matches!(b, RequestBody::ListVersions { .. }),
        Ok(ResponseBody::Versions {
            entries: ids.iter().copied().map(version).collect(),
            total,
        }),
    );
    r
}

#[test]
fn version_settings_are_sent_only_when_saved() {
    let mut r = open_versions(&[], 0);
    let on = telefs_ipc::protocol::VersionSettings {
        on: true,
        ..Default::default()
    };
    r.act(Action::SaveVersionSettings);
    assert_eq!(r.take_sent(), vec![], "nothing was changed");
    if let Some(Dialog::Versions(view)) = &mut r.c.model.dialog {
        view.draft = on;
    }
    r.act(Action::SaveVersionSettings);
    assert_eq!(
        r.take_sent(),
        vec![RequestBody::SetVersionSettings {
            drive: "d1".into(),
            settings: on
        }]
    );
    r.reply(
        |b| matches!(b, RequestBody::SetVersionSettings { .. }),
        Ok(ResponseBody::Ack),
    );
    assert_eq!(versions_view(&r).saved, Some(on));
}

#[test]
fn a_version_is_restored_or_deleted_only_after_asking() {
    for restore in [true, false] {
        let mut r = open_versions(&[7, 8], 2);
        r.act(Action::AskVersion { id: 7, restore });
        assert_eq!(r.take_sent(), vec![]);
        r.act(Action::CancelVersionAsk);
        r.act(Action::ConfirmVersion);
        assert_eq!(r.take_sent(), vec![], "the question was withdrawn");
        r.act(Action::AskVersion { id: 7, restore });
        r.act(Action::ConfirmVersion);
        let drive = "d1".to_owned();
        let asked = if restore {
            RequestBody::RestoreVersion { drive, id: 7 }
        } else {
            RequestBody::DeleteVersion { drive, id: 7 }
        };
        assert_eq!(r.take_sent(), vec![asked.clone()]);
        r.reply(|b| *b == asked, Ok(ResponseBody::Ack));
        // the list on the drive changed, so it is read again
        assert_eq!(
            r.take_sent(),
            vec![RequestBody::ListVersions {
                drive: "d1".into(),
                offset: 0
            }]
        );
    }
}

#[test]
fn versions_are_read_a_page_at_a_time() {
    let mut r = open_versions(&[1], VERSIONS_PAGE as u64 + 1);
    let next = VERSIONS_PAGE as u64;
    r.act(Action::VersionsPage(next));
    assert_eq!(
        r.take_sent(),
        vec![RequestBody::ListVersions {
            drive: "d1".into(),
            offset: next
        }]
    );
    // the only version of that page was deleted meanwhile
    r.reply(
        |b| matches!(b, RequestBody::ListVersions { offset, .. } if *offset > 0),
        Ok(ResponseBody::Versions {
            entries: vec![],
            total: next,
        }),
    );
    assert_eq!(
        r.take_sent(),
        vec![RequestBody::ListVersions {
            drive: "d1".into(),
            offset: 0
        }]
    );
}

#[test]
fn an_older_agent_is_told_apart_from_a_failure() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.act(Action::OpenVersions("d1".into()));
    let old = || {
        server(
            ErrorCode::BadRequest,
            "bad request: unknown variant `list_versions`",
        )
    };
    r.reply(
        |b| matches!(b, RequestBody::GetVersionSettings { .. }),
        old(),
    );
    r.reply(|b| matches!(b, RequestBody::ListVersions { .. }), old());
    assert!(versions_view(&r).unsupported);
    assert!(r.toast_texts().is_empty());
    r.act(Action::CloseDialog);
    assert_eq!(r.m().dialog, None);
}

#[test]
fn versions_that_cannot_be_read_do_not_stay_loading() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.act(Action::OpenVersions("d1".into()));
    r.incoming(Incoming::Disconnected {
        reason: "gone".into(),
    });
    assert_eq!(r.m().dialog, None);
}

#[test]
fn a_restore_or_delete_that_failed_reads_the_list_again() {
    for restore in [true, false] {
        let mut r = open_versions(&[7], 1);
        r.act(Action::AskVersion { id: 7, restore });
        r.act(Action::ConfirmVersion);
        r.take_sent();
        // gone meanwhile: the limits, or another PC
        r.reply(
            |b| {
                matches!(
                    b,
                    RequestBody::RestoreVersion { .. } | RequestBody::DeleteVersion { .. }
                )
            },
            server(ErrorCode::NotFound, "not found"),
        );
        assert_eq!(
            r.take_sent(),
            vec![RequestBody::ListVersions {
                drive: "d1".into(),
                offset: 0
            }]
        );
    }
}

#[test]
fn a_list_that_shrank_goes_straight_to_its_last_page() {
    let page = VERSIONS_PAGE as u64;
    let mut r = open_versions(&[1], page * 9);
    r.act(Action::VersionsPage(page * 8));
    r.take_sent();
    r.reply(
        |b| matches!(b, RequestBody::ListVersions { .. }),
        Ok(ResponseBody::Versions {
            entries: vec![],
            total: page + 5,
        }),
    );
    assert_eq!(
        r.take_sent(),
        vec![RequestBody::ListVersions {
            drive: "d1".into(),
            offset: page
        }]
    );
}

#[test]
fn the_versions_window_closes_when_its_drive_is_unmounted() {
    let mut r = open_versions(&[1], 1);
    r.incoming(Incoming::Event(Event::Drive(drive(
        "d1",
        DriveState::Stopped,
    ))));
    assert_eq!(r.m().dialog, None);
}

#[test]
fn the_versions_folder_switch_is_saved_on_this_pc() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    assert!(r.m().versions_folder, "shown by default");
    r.act(Action::SetVersionsFolder(false));
    assert!(!r.m().versions_folder);
    assert!(r.effects().contains(&Effect::SaveVersionsFolder(false)));
}

#[test]
fn the_size_difference_is_chosen_for_each_drive() {
    let mut r = open_versions(&[], 0);
    assert!(!r.m().prefs.versions_show_change.contains("d1"));
    r.act(Action::SetShowVersionChange(true));
    assert!(r.m().prefs.versions_show_change.contains("d1"));
    r.act(Action::SetShowVersionChange(false));
    assert!(r.m().prefs.versions_show_change.is_empty());
}

#[test]
fn the_new_login_errors_are_said_in_words() {
    for (name, words) in [
        (
            "CODE_INVALID",
            "That code is not right. Use the latest code Telegram sent.",
        ),
        ("EMAIL_INVALID", "Enter a valid e-mail address."),
        (
            "EMAIL_NOT_ALLOWED",
            "Telegram does not accept this e-mail address. Use another one.",
        ),
        (
            "EMAIL_VERIFY_EXPIRED",
            "That code expired. Start over to get a new one.",
        ),
        (
            "SEND_CODE_UNAVAILABLE",
            "Telegram has no other way to send the code. Start over to try again.",
        ),
    ] {
        let mut r = Rig::online(AuthInfo::CodeSent, vec![]);
        r.c.model.login.code = SecretText("123456".into());
        r.act(Action::SubmitCode);
        r.reply(
            |b| matches!(b, RequestBody::AuthSubmitCode { .. }),
            server(ErrorCode::BadRequest, &format!("rpc error 400 {name}")),
        );
        assert_eq!(r.m().login.error.as_deref(), Some(words), "{name}");
    }
}

#[test]
fn the_problems_of_a_watched_folder_are_translated() {
    crate::i18n::set_lang(crate::i18n::Lang::PtBr);
    for (message, expected) in [
        (
            "Watched folder: backup before a move failed: disk full",
            "Pasta vigiada: falha no backup antes de mover: disk full",
        ),
        (
            "Watched folder: could not make /Backup/a: denied",
            "Pasta vigiada: não foi possível criar /Backup/a: denied",
        ),
    ] {
        assert_eq!(super::localized_message(message), expected, "{message}");
    }
    crate::i18n::set_lang(crate::i18n::Lang::EnUs);
}

#[test]
fn the_accent_colour_is_chosen_and_saved() {
    use crate::settings::AccentChoice;
    let mut r = Rig::logged_in(Vec::new());
    assert_eq!(r.m().prefs.accent, AccentChoice::Blue);
    r.act(Action::SetAccent(AccentChoice::Purple));
    assert_eq!(r.m().prefs.accent, AccentChoice::Purple);
    assert!(
        matches!(&r.effects()[..], [Effect::SaveSettings(p)] if p.accent == AccentChoice::Purple)
    );
}

#[test]
fn the_import_choice_goes_with_the_request() {
    let choice = |period, date: &str| ImportChoice {
        photos: false,
        period,
        date: date.into(),
        ..ImportChoice::default()
    };
    let since = |period, date: &str, lang| {
        choice(period, date)
            .options(100_000_000, lang)
            .map(|options| options.since)
    };
    assert_eq!(since(ImportPeriod::All, "", Lang::EnUs), Some(None));
    assert_eq!(
        since(ImportPeriod::LastMonth, "", Lang::EnUs),
        Some(Some(100_000_000 - 30 * 86_400))
    );
    assert_eq!(
        since(ImportPeriod::LastYear, "", Lang::EnUs),
        Some(Some(100_000_000 - 365 * 86_400))
    );
    assert_eq!(
        since(ImportPeriod::FromDate, "2024-03-01", Lang::EnUs),
        Some(Some(1_709_251_200))
    );
    assert_eq!(
        since(ImportPeriod::FromDate, "01/03/2024", Lang::PtBr),
        Some(Some(1_709_251_200))
    );
    assert_eq!(
        since(ImportPeriod::FromDate, "31/02/2024", Lang::PtBr),
        None
    );
    assert_eq!(since(ImportPeriod::FromDate, "", Lang::EnUs), None);
    let nothing = ImportChoice {
        photos: false,
        videos: false,
        other: false,
        ..ImportChoice::default()
    };
    assert_eq!(nothing.options(0, Lang::EnUs), None);

    let mut r = Rig::logged_in(vec![]);
    r.mark();
    r.act(Action::SetImportChoice(nothing));
    r.act(Action::ImportChat(-1001));
    assert!(r.sent().is_empty(), "at least one kind is required");
    r.act(Action::SetImportChoice(choice(ImportPeriod::All, "")));
    r.act(Action::ImportChat(-1001));
    assert_eq!(
        r.take_sent(),
        vec![RequestBody::ImportChat {
            chat_id: -1001,
            options: ChatImportOptions {
                photos: false,
                ..ChatImportOptions::default()
            },
        }]
    );
}

#[test]
fn a_newly_failed_upload_notifies_once_unless_switched_off() {
    let failed = |drive: &str, failed: u64| {
        Event::Transfers(DriveTransfers {
            drive: drive.into(),
            stats: TransferInfo {
                failed,
                ..TransferInfo::default()
            },
        })
    };
    let notices = |r: &mut Rig| {
        r.effects()
            .into_iter()
            .filter(|e| matches!(e, Effect::NotifyUploadFailed(_)))
            .collect::<Vec<_>>()
    };
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    // what had failed before this window opened is not news
    r.event(failed("d1", 1));
    assert_eq!(notices(&mut r), vec![]);
    r.event(failed("d1", 3));
    assert_eq!(notices(&mut r), vec![Effect::NotifyUploadFailed(2)]);
    r.event(failed("d1", 3));
    assert_eq!(notices(&mut r), vec![]);

    r.act(Action::SetNotifyUploadFailures(false));
    assert!(!r.m().prefs.notify_upload_failures);
    r.event(failed("d1", 4));
    assert_eq!(notices(&mut r), vec![]);
}

#[test]
fn keep_offline_takes_an_explorer_path() {
    assert_eq!(
        drive_path(r#""T:\Trip\a.bin""#).as_deref(),
        Some("/Trip/a.bin")
    );
    assert_eq!(drive_path("Trip").as_deref(), Some("/Trip"));
    assert_eq!(drive_path("  "), None);
}

#[test]
fn keep_offline_keeps_the_typed_path_until_it_is_accepted() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.act(Action::ShowKeepOffline("d1".into()));
    r.reply(
        |b| matches!(b, RequestBody::ListKeepOffline { .. }),
        Ok(ResponseBody::KeepOffline {
            paths: vec![],
            short_bytes: 0,
            compress: false,
        }),
    );
    let typed = |r: &Rig| match &r.m().dialog {
        Some(Dialog::KeepOffline { path, .. }) => path.clone(),
        other => panic!("{other:?}"),
    };
    let add = |r: &mut Rig| {
        if let Some(Dialog::KeepOffline { path, .. }) = &mut r.c.model.dialog {
            *path = "Trpi".into();
        }
        r.mark();
        r.act(Action::SetKeepOffline {
            path: "Trpi".into(),
            keep: true,
        });
    };
    add(&mut r);
    assert_eq!(typed(&r), "Trpi");
    r.reply(
        |b| matches!(b, RequestBody::SetKeepOffline { .. }),
        server(ErrorCode::NotFound, "not found"),
    );
    assert_eq!(typed(&r), "Trpi");

    add(&mut r);
    r.reply(
        |b| matches!(b, RequestBody::SetKeepOffline { .. }),
        Ok(ResponseBody::KeepOffline {
            paths: vec!["/Trpi".into()],
            short_bytes: 0,
            compress: false,
        }),
    );
    assert_eq!(typed(&r), "");
}

#[test]
fn cancel_all_asks_first_and_then_sends_one_request() {
    let mut r = Rig::logged_in(vec![]);
    r.mark();
    r.act(Action::AskCancelAll {
        drive: None,
        files: 30_000,
    });
    assert!(r.sent().is_empty(), "nothing before the confirmation");
    r.act(Action::ConfirmCancelAll);
    assert_eq!(
        r.take_sent(),
        vec![RequestBody::CancelAllUploads { drive: None }]
    );
}

#[test]
fn opening_a_package_asks_for_its_page_and_closing_forgets_it() {
    let mut r = Rig::logged_in(vec![]);
    r.mark();
    r.act(Action::OpenPack {
        drive: "d1".into(),
        pack: 2,
        offset: 100,
    });
    assert_eq!(
        r.take_sent(),
        vec![RequestBody::UploadPackFiles {
            drive: "d1".into(),
            pack: 2,
            offset: 100,
        }]
    );
    r.act(Action::ClosePack);
    assert!(r.m().uploads.open_pack.is_none());
}

#[test]
fn errors_from_the_drive_engine_are_explained_in_both_languages() {
    use crate::i18n::{Lang, set_lang};
    let cases = [
        (
            "cache is full of unconfirmed data",
            "The cache is full of files that are not uploaded yet. Let uploads finish, then try again.",
            "O cache está cheio de arquivos que ainda não foram enviados. Espere os envios terminarem e tente de novo.",
        ),
        (
            "i/o error: There is not enough space on the disk. (os error 112)",
            "This PC's disk is full. Free some space and try again.",
            "O disco deste PC está cheio. Libere espaço e tente de novo.",
        ),
        (
            "i/o error: Access is denied. (os error 5)",
            "TeleFS could not read or write a file on this PC: Access is denied. (os error 5)",
            "O TeleFS não conseguiu ler ou gravar um arquivo neste PC: Access is denied. (os error 5)",
        ),
        (
            "database error: database is locked",
            "TeleFS could not read or save the drive's file list: database is locked",
            "O TeleFS não conseguiu ler ou salvar a lista de arquivos do drive: database is locked",
        ),
        (
            "transient storage error: connection reset",
            "Could not reach Telegram. Check the connection and try again.",
            "Não foi possível falar com o Telegram. Verifique a conexão e tente de novo.",
        ),
        (
            "permanent storage error: FILE_PART_INVALID",
            "Telegram refused the operation: FILE_PART_INVALID",
            "O Telegram recusou a operação: FILE_PART_INVALID",
        ),
        (
            "snapshot failed: cache is full of unconfirmed data",
            "Backup failed: The cache is full of files that are not uploaded yet. Let uploads finish, then try again.",
            "Falha no backup: O cache está cheio de arquivos que ainda não foram enviados. Espere os envios terminarem e tente de novo.",
        ),
    ];
    for (raw, en, pt) in cases {
        set_lang(Lang::EnUs);
        assert_eq!(super::localized_message(raw), en);
        set_lang(Lang::PtBr);
        assert_eq!(super::localized_message(raw), pt);
    }
    set_lang(Lang::EnUs);
}

#[test]
fn back_and_forward_walk_the_visited_screens() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.act(Action::GoBack);
    assert_eq!(r.m().page, Page::Drives);
    r.act(Action::Navigate(Page::Settings));
    r.act(Action::Navigate(Page::Settings));
    r.act(Action::OpenUploads("d1".into()));
    r.act(Action::GoBack);
    assert_eq!(r.m().page, Page::Settings);
    r.act(Action::GoBack);
    assert_eq!(r.m().page, Page::Drives);
    r.act(Action::GoForward);
    r.act(Action::GoForward);
    assert_eq!(r.m().page, Page::Uploads);
    r.act(Action::GoForward);
    assert_eq!(r.m().page, Page::Uploads);
    // a new visit drops what was ahead
    r.act(Action::GoBack);
    r.act(Action::Navigate(Page::About));
    r.act(Action::GoForward);
    assert_eq!(r.m().page, Page::About);
    r.act(Action::GoBack);
    assert_eq!(r.m().page, Page::Settings);
}

/// Owner, 27/12: the watched folder is chosen on the PC, copy or move.
#[test]
fn a_watched_folder_is_shown_and_saved() {
    use telefs_ipc::protocol::WatchFolder;
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.act(Action::ShowWatchFolder("d1".into()));
    r.reply(
        |b| matches!(b, RequestBody::GetWatchFolder { .. }),
        Ok(ResponseBody::WatchFolder {
            folder: Some(WatchFolder {
                path: r"C:\Photos".into(),
                remove_originals: false,
            }),
        }),
    );
    match &mut r.c.model.dialog {
        Some(Dialog::WatchFolder {
            path,
            remove,
            watching,
            ..
        }) => {
            assert_eq!(
                (path.as_str(), *remove, *watching),
                (r"C:\Photos", false, true)
            );
            *remove = true;
        }
        other => panic!("{other:?}"),
    }
    r.mark();
    r.act(Action::SubmitWatchFolder);
    assert!(matches!(
        r.take_sent().as_slice(),
        [RequestBody::SetWatchFolder { folder: Some(f), .. }]
            if f.remove_originals && f.path == r"C:\Photos"
    ));
    r.act(Action::StopWatchFolder);
    assert!(matches!(
        r.take_sent().as_slice(),
        [RequestBody::SetWatchFolder { folder: None, .. }]
    ));
}

#[test]
fn local_failures_are_not_blamed_on_telegram() {
    use crate::i18n::{Lang, set_lang};
    let cases = [
        (
            "transient storage error: i/o error: There is not enough space on the disk. (os error 112)",
            "This PC's disk is full. Free some space and try again.",
            "O disco deste PC está cheio. Libere espaço e tente de novo.",
        ),
        (
            "transient storage error: database error: database is locked",
            "TeleFS could not read or save the drive's file list: database is locked",
            "O TeleFS não conseguiu ler ou salvar a lista de arquivos do drive: database is locked",
        ),
        (
            "permanent storage error: integrity check failed: part 0 is missing",
            "The copy of this file on this PC is damaged: part 0 is missing",
            "A cópia deste arquivo neste PC está danificada: part 0 is missing",
        ),
    ];
    for (raw, en, pt) in cases {
        set_lang(Lang::EnUs);
        assert_eq!(super::localized_message(raw), en);
        set_lang(Lang::PtBr);
        assert_eq!(super::localized_message(raw), pt);
    }
}

#[test]
fn a_flood_wait_says_how_long_instead_of_blaming_the_connection() {
    use crate::i18n::{Lang, set_lang};
    let raw = "transient storage error: flood wait of 125 s: rpc error 420 FLOOD_WAIT (125)";
    set_lang(Lang::EnUs);
    assert_eq!(
        super::localized_message(raw),
        "Telegram asked to wait 2 min 5 s before trying again."
    );
    set_lang(Lang::PtBr);
    assert_eq!(
        super::localized_message(raw),
        "O Telegram pediu para esperar 2 min 5 s antes de tentar de novo."
    );
}

/// A signed-in window whose X quits, with a stop the agent has been asked for.
fn stop_asked_from_the_window() -> Rig {
    let mut r = Rig::logged_in(vec![]);
    r.c.model.prefs.close_to_tray = false;
    r.act(Action::CloseRequested);
    r.act(Action::ConfirmStopAgent);
    let _ = r.effects();
    r
}

#[track_caller]
fn assert_window_closed(r: &mut Rig) {
    assert!(r.m().quitting);
    assert_eq!(r.effects(), vec![Effect::Quit]);
    assert!(r.m().dialog.is_none());
}

#[test]
fn a_second_x_closes_at_once_while_the_agent_has_not_answered_the_stop() {
    let mut r = stop_asked_from_the_window();
    r.act(Action::CloseRequested);
    assert_window_closed(&mut r);
}

#[test]
fn x_closes_after_the_agent_failed_to_stop() {
    let mut r = stop_asked_from_the_window();
    r.reply(
        |body| *body == RequestBody::Shutdown,
        Err(ReplyError::Transport("request timed out".into())),
    );
    let _ = r.effects();
    r.act(Action::CloseRequested);
    assert_window_closed(&mut r);
}

#[test]
fn a_second_x_closes_instead_of_asking_about_the_agent_again() {
    let mut r = Rig::logged_in(vec![]);
    r.c.model.prefs.close_to_tray = false;
    r.act(Action::CloseRequested);
    r.act(Action::CloseRequested);
    assert_window_closed(&mut r);
    assert!(!r.sent().contains(&RequestBody::Shutdown), "not confirmed");
}

#[test]
fn a_second_x_hides_the_window_instead_of_repeating_the_tray_hint() {
    let mut r = Rig::logged_in(vec![]);
    r.act(Action::CloseRequested);
    r.act(Action::CloseRequested);
    assert!(r.effects().contains(&Effect::HideWindow));
    assert!(r.m().dialog.is_none());
}

#[test]
fn tray_quit_shows_the_window_with_its_confirmation() {
    let mut r = Rig::logged_in(vec![]);
    r.c.model.set_window_visible(false);

    r.act(Action::Tray(TrayCommand::Quit));

    assert!(matches!(r.m().dialog, Some(Dialog::StopAgent { .. })));
    assert!(r.m().window_visible);
    assert!(r.effects().contains(&Effect::ShowWindow));
}

/// Restoring from a full listing brings the next file into view.
#[test]
fn restoring_from_a_full_recycle_bin_lists_it_again() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.act(Action::OpenTrash("d1".into()));
    let entries = (0..telefs_ipc::protocol::MAX_TRASH_LISTED as u64)
        .map(|id| telefs_ipc::protocol::TrashItem {
            id,
            path: format!("/{id}.txt"),
            size: 1,
            deleted_ms: 0,
        })
        .collect();
    r.reply(
        |b| matches!(b, RequestBody::ListTrash { .. }),
        Ok(ResponseBody::Trash { entries }),
    );
    r.act(Action::RestoreTrash {
        drive: "d1".into(),
        id: 7,
    });
    r.take_sent();

    r.reply(
        |b| matches!(b, RequestBody::RestoreTrash { .. }),
        Ok(ResponseBody::Ack),
    );

    assert_eq!(
        r.take_sent(),
        vec![RequestBody::ListTrash { drive: "d1".into() }]
    );
}

fn load_logs(r: &mut Rig, lines: &[&str]) {
    r.act(Action::LoadLogs);
    r.reply(
        |b| matches!(b, RequestBody::Diagnostics { .. }),
        Ok(ResponseBody::Logs {
            lines: lines.iter().map(|line| (*line).to_owned()).collect(),
        }),
    );
}

/// Ask for the log and answer with what the agent would read from `dir`.
fn load_from_files(r: &mut Rig, dir: &std::path::Path) {
    r.mark();
    r.act(Action::LoadLogs);
    let request = r
        .sent()
        .into_iter()
        .find(|b| matches!(b, RequestBody::Diagnostics { .. }))
        .expect("the log is asked for");
    let lines = telefs_agent::logging::diagnostics(dir, &request);
    r.reply(
        |b| matches!(b, RequestBody::Diagnostics { .. }),
        Ok(ResponseBody::Logs { lines }),
    );
}

#[test]
fn clearing_keeps_every_line_that_was_never_on_screen() {
    let line = |day: &str, n: usize| {
        format!(
            "{day}T10:{:02}:{:02}.000000Z  INFO line {n}",
            n / 60,
            n % 60
        )
    };
    let dir = tempfile::tempdir().unwrap();
    let write = |day: &str, lines: &[String]| {
        let text = lines.join("\n") + "\n";
        std::fs::write(dir.path().join(format!("agent.log.{day}")), text).unwrap();
    };
    let mut yesterday: Vec<String> = (0..100).map(|n| line("2026-12-30", n)).collect();
    yesterday.insert(51, "  a line without a time".into());
    let mut today: Vec<String> = (0..250).map(|n| line("2026-12-31", n)).collect();
    write("2026-12-30", &yesterday);
    write("2026-12-31", &today);

    let mut r = Rig::logged_in(vec![]);
    load_from_files(&mut r, dir.path());
    assert_eq!(r.m().logs, today[50..]);
    r.act(Action::ClearLogs);
    load_from_files(&mut r, dir.path());
    let unseen = [&yesterday[..], &today[..50]].concat();
    assert_eq!(r.m().logs, unseen);

    // a new line, then the next day's file
    today.push(line("2026-12-31", 250));
    write("2026-12-31", &today);
    let tomorrow = [line("2027-01-01", 0)];
    write("2027-01-01", &tomorrow);
    load_from_files(&mut r, dir.path());
    let fresh = [&unseen[..], &today[250..], &tomorrow[..]].concat();
    assert_eq!(r.m().logs, fresh);

    r.act(Action::ClearLogs);
    load_from_files(&mut r, dir.path());
    assert!(r.m().logs.is_empty(), "{:?}", r.m().logs);
}

#[test]
fn clearing_removes_only_what_was_shown() {
    let shown = "2000-01-01T00:00:00.000000Z  INFO shown";
    // logged before the click, but never on screen
    let unseen = "2000-01-01T00:00:01.000000Z  INFO unseen";
    let mut r = Rig::logged_in(vec![]);
    load_logs(&mut r, &[shown]);
    r.act(Action::ClearLogs);
    load_logs(&mut r, &[shown, unseen]);
    assert_eq!(r.m().logs, vec![unseen.to_string()]);
}

#[test]
fn the_open_log_updates_by_itself() {
    let mut r = Rig::logged_in(vec![]);
    r.c.model.page = Page::About;
    r.mark();
    r.advance(10.0);
    assert!(
        r.sent()
            .iter()
            .any(|b| matches!(b, RequestBody::Diagnostics { .. })),
        "{:?}",
        r.sent()
    );
}

#[test]
fn a_hint_holding_the_password_is_refused_where_it_is_chosen() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Stopped)]);
    r.act(Action::AskEnableEncryption("d1".into()));
    let Some(Dialog::EnableEncryption {
        password,
        confirm,
        hint,
        understood,
        ..
    }) = &mut r.c.model.dialog
    else {
        panic!()
    };
    *password = SecretText("correct horse".into());
    *confirm = SecretText("correct horse".into());
    *hint = SecretText("Correct Horse!".into());
    *understood = true;
    r.act(Action::SubmitEnableEncryption);
    assert!(r.sent().is_empty());
    assert!(matches!(
        &r.m().dialog,
        Some(Dialog::EnableEncryption { error: Some(e), .. }) if e.contains("hint")
    ));
}

#[test]
fn compressing_offline_copies_is_a_switch_that_applies_at_once() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.act(Action::ShowKeepOffline("d1".into()));
    let answer = |compress| {
        Ok(ResponseBody::KeepOffline {
            paths: vec![],
            short_bytes: 0,
            compress,
        })
    };
    r.reply(
        |b| matches!(b, RequestBody::ListKeepOffline { .. }),
        answer(false),
    );
    assert!(!r.m().compress_offline.contains("d1"));
    r.mark();
    r.act(Action::SetCompressOffline(true));
    r.reply(
        |b| matches!(b, RequestBody::SetOfflineCompression { on: true, .. }),
        answer(true),
    );
    assert!(r.m().compress_offline.contains("d1"));
}

#[test]
fn a_refused_compression_switch_goes_back() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.act(Action::ShowKeepOffline("d1".into()));
    r.reply(
        |b| matches!(b, RequestBody::ListKeepOffline { .. }),
        Ok(ResponseBody::KeepOffline {
            paths: vec![],
            short_bytes: 0,
            compress: false,
        }),
    );
    r.act(Action::SetCompressOffline(true));
    r.reply(
        |b| matches!(b, RequestBody::SetOfflineCompression { .. }),
        Err(ReplyError::Transport("request timed out".into())),
    );
    assert!(!r.m().compress_offline.contains("d1"));
}

/// Owner decision: after "Clear logs" the panel stays empty until the user asks again.
#[test]
fn a_cleared_log_stays_empty_until_the_user_asks() {
    let older = "2000-01-01T00:00:00.000000Z  INFO never shown";
    let shown = "2000-01-01T00:00:01.000000Z  INFO shown";
    let asked = |r: &mut Rig| {
        r.sent()
            .iter()
            .any(|b| matches!(b, RequestBody::Diagnostics { .. }))
    };
    let answer = |r: &mut Rig| {
        r.reply(
            |b| matches!(b, RequestBody::Diagnostics { .. }),
            Ok(ResponseBody::Logs {
                lines: vec![older.into(), shown.into()],
            }),
        );
    };
    let mut r = Rig::logged_in(vec![]);
    r.act(Action::Navigate(Page::About));
    load_logs(&mut r, &[shown]);

    // the automatic update was already on its way at the click
    r.mark();
    r.advance(10.0);
    assert!(asked(&mut r));
    r.act(Action::ClearLogs);
    answer(&mut r);
    assert!(r.m().logs.is_empty(), "{:?}", r.m().logs);

    // nor do the next ones fill it
    r.mark();
    r.advance(10.0);
    assert!(asked(&mut r));
    answer(&mut r);
    assert!(r.m().logs.is_empty(), "{:?}", r.m().logs);

    // "Refresh": the line never shown is there, and the log updates by itself again
    r.act(Action::LoadLogs);
    answer(&mut r);
    assert_eq!(r.m().logs, vec![older.to_string()]);
    r.mark();
    r.advance(10.0);
    assert!(asked(&mut r));
    answer(&mut r);

    // opening the page again does the same
    r.act(Action::ClearLogs);
    r.act(Action::Navigate(Page::Drives));
    r.act(Action::Navigate(Page::About));
    r.mark();
    r.advance(10.0);
    let fresh = "2000-01-01T00:00:02.000000Z  INFO fresh";
    r.reply(
        |b| matches!(b, RequestBody::Diagnostics { .. }),
        Ok(ResponseBody::Logs {
            lines: vec![fresh.into()],
        }),
    );
    assert_eq!(r.m().logs, vec![fresh.to_string()]);
}

#[test]
fn windows_is_told_how_many_files_are_only_in_memory() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    let mut count = |ram_only_files| {
        r.event(Event::Transfers(DriveTransfers {
            drive: "d1".into(),
            stats: TransferInfo {
                ram_only_files,
                ..TransferInfo::default()
            },
        }));
        r.m().shutdown_block_reason()
    };
    assert!(count(3).unwrap().contains('3'));
    assert_eq!(count(0), None);
}

#[test]
fn dismissing_the_lost_files_tells_the_agent() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Mounted)]);
    r.mark();
    r.act(Action::DismissLostFiles("d1".into()));
    assert!(
        r.sent()
            .contains(&RequestBody::DismissLostFiles { drive: "d1".into() })
    );
}

fn encrypted(state: DriveState) -> DriveInfo {
    DriveInfo {
        encrypted: true,
        ..drive("d1", state)
    }
}

fn recovery_of(key: bool, this_pc: bool, both: bool) -> RecoveryInfo {
    RecoveryInfo {
        key,
        this_pc,
        both,
        unconfirmed: false,
    }
}

fn recovery_reply(info: RecoveryInfo, made: Option<&str>) -> Result<ResponseBody, ReplyError> {
    Ok(ResponseBody::Recovery {
        info,
        key: made.map(Secret::new),
    })
}

fn get_recovery() -> RequestBody {
    RequestBody::GetRecovery { drive: "d1".into() }
}

fn set_recovery(change: RecoveryChange) -> RequestBody {
    RequestBody::SetRecovery {
        drive: "d1".into(),
        password: Secret::new("the password"),
        change,
    }
}

fn type_password(r: &mut Rig) {
    let Some(Dialog::Recovery { password, .. }) = &mut r.c.model.dialog else {
        panic!("{:?}", r.c.model.dialog)
    };
    *password = SecretText("the password".into());
}

/// The settings of a mounted drive's recovery, with what the agent says is on.
fn recovery_settings(info: RecoveryInfo) -> Rig {
    let mut r = Rig::logged_in(vec![encrypted(DriveState::Mounted)]);
    r.act(Action::AskRecovery("d1".into()));
    assert_eq!(r.take_sent(), vec![get_recovery()]);
    r.reply(|b| *b == get_recovery(), recovery_reply(info, None));
    r
}

#[test]
fn a_recovery_key_is_shown_once_and_stays_until_it_was_written_down() {
    let mut r = recovery_settings(recovery_of(false, false, false));
    r.act(Action::SubmitRecovery(RecoveryChange::NewKey));
    assert!(r.sent().is_empty(), "every set-up needs the password");
    assert!(matches!(
        &r.m().dialog,
        Some(Dialog::Recovery { error: Some(_), .. })
    ));
    type_password(&mut r);
    r.act(Action::SubmitRecovery(RecoveryChange::NewKey));
    assert_eq!(r.take_sent(), vec![set_recovery(RecoveryChange::NewKey)]);
    r.reply(
        |b| matches!(b, RequestBody::SetRecovery { .. }),
        recovery_reply(recovery_of(true, false, false), Some("AAAA-BBBB")),
    );
    assert!(matches!(
        &r.m().dialog,
        Some(Dialog::RecoveryKey { written: false, .. })
    ));
    assert!(!format!("{:?}", r.m()).contains("AAAA-BBBB"));

    // Not lost to Cancel, to the window's X, or to the agent going away.
    r.effects();
    r.act(Action::CloseDialog);
    r.act(Action::CloseRequested);
    assert!(r.effects().is_empty(), "the window stays open");
    r.incoming(Incoming::Disconnected { reason: "x".into() });
    assert!(matches!(&r.m().dialog, Some(Dialog::RecoveryKey { .. })));
    r.act(Action::CopyRecoveryKey);
    let copied = Effect::CopySecret(Secret::new("AAAA-BBBB"));
    assert!(r.effects().contains(&copied));

    let Some(Dialog::RecoveryKey { written, .. }) = &mut r.c.model.dialog else {
        panic!()
    };
    *written = true;
    r.act(Action::CloseDialog);
    assert_eq!(r.m().dialog, None);
}

#[test]
fn requiring_both_warns_before_anything_is_sent() {
    let mut r = recovery_settings(recovery_of(true, true, false));
    type_password(&mut r);
    let both = RecoveryChange::RequireBoth(true);
    r.act(Action::SubmitRecovery(both));
    assert!(r.sent().is_empty());
    assert!(matches!(
        &r.m().dialog,
        Some(Dialog::Recovery { ask_both: true, .. })
    ));
    r.act(Action::SubmitRecovery(both));
    assert_eq!(r.take_sent(), vec![set_recovery(both)]);
    r.reply(
        |b| matches!(b, RequestBody::SetRecovery { .. }),
        server(ErrorCode::Locked, "wrong password"),
    );
    let Some(Dialog::Recovery {
        password,
        error: Some(error),
        ..
    }) = &r.m().dialog
    else {
        panic!("{:?}", r.m().dialog)
    };
    assert!(error.contains("current password"), "{error}");
    assert!(password.is_empty(), "a refused password is wiped");
}

#[test]
fn a_forgotten_password_is_offered_only_when_recovery_is_set_up() {
    let mut r = Rig::logged_in(vec![encrypted(DriveState::Locked)]);
    r.act(Action::AskUnlock("d1".into()));
    assert_eq!(r.take_sent(), vec![get_recovery()]);
    let nothing = recovery_of(false, false, false);
    r.reply(|b| *b == get_recovery(), recovery_reply(nothing, None));
    assert_eq!(r.m().offered_recovery("d1"), None);

    r.act(Action::CloseDialog);
    r.act(Action::AskUnlock("d1".into()));
    let key_only = recovery_of(true, false, false);
    r.reply(|b| *b == get_recovery(), recovery_reply(key_only, None));
    assert_eq!(r.m().offered_recovery("d1"), Some(key_only));
    r.act(Action::AskRecover("d1".into()));
    r.mark();

    let fill = |r: &mut Rig, k: &str, n: &str, c: &str| {
        let Some(Dialog::Recover {
            key, new, confirm, ..
        }) = &mut r.c.model.dialog
        else {
            panic!("{:?}", r.c.model.dialog)
        };
        *key = SecretText(k.into());
        *new = SecretText(n.into());
        *confirm = SecretText(c.into());
    };
    for (key, new, confirm) in [
        ("", "new password", "new password"),
        ("the key", "short", "short"),
        ("the key", "new password", "other password"),
    ] {
        fill(&mut r, key, new, confirm);
        r.act(Action::SubmitRecover);
        assert!(r.sent().is_empty(), "{key:?} {new:?} {confirm:?}");
    }
    fill(&mut r, "the key", "new password", "new password");
    r.act(Action::SubmitRecover);
    let recover = RequestBody::RecoverDrive {
        drive: "d1".into(),
        key: Some(Secret::new("the key")),
        new: Secret::new("new password"),
    };
    assert_eq!(r.take_sent(), vec![recover]);
    let sent = |b: &RequestBody| matches!(b, RequestBody::RecoverDrive { .. });
    r.reply(
        sent,
        server(
            ErrorCode::Locked,
            "that recovery key does not open this drive",
        ),
    );
    assert!(matches!(
        &r.m().dialog,
        Some(Dialog::Recover { error: Some(_), .. })
    ));

    fill(&mut r, "the key", "new password", "new password");
    r.act(Action::SubmitRecover);
    r.reply(
        sent,
        Ok(ResponseBody::Drive(encrypted(DriveState::Stopped))),
    );
    assert_eq!(r.m().dialog, None);
    assert_eq!(r.m().drives[0].state, DriveState::Stopped);
    assert_eq!(r.toast_texts()[0].0, ToastKind::Success);
}

#[test]
fn a_pc_that_is_trusted_needs_no_recovery_key() {
    let mut r = Rig::logged_in(vec![encrypted(DriveState::Locked)]);
    r.act(Action::AskUnlock("d1".into()));
    let this_pc = recovery_of(false, true, false);
    r.reply(|b| *b == get_recovery(), recovery_reply(this_pc, None));
    r.act(Action::AskRecover("d1".into()));
    r.mark();
    let Some(Dialog::Recover { new, confirm, .. }) = &mut r.c.model.dialog else {
        panic!("{:?}", r.c.model.dialog)
    };
    *new = SecretText("new password".into());
    *confirm = SecretText("new password".into());
    r.act(Action::SubmitRecover);
    assert_eq!(
        r.sent(),
        vec![RequestBody::RecoverDrive {
            drive: "d1".into(),
            key: None,
            new: Secret::new("new password"),
        }]
    );
}

#[test]
fn a_password_that_does_not_open_an_adopted_drive_offers_recovery() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Stopped)]);
    r.act(Action::AskEnableEncryption("d1".into()));
    let Some(Dialog::EnableEncryption {
        password,
        confirm,
        understood,
        ..
    }) = &mut r.c.model.dialog
    else {
        panic!()
    };
    *password = SecretText("not the password".into());
    *confirm = SecretText("not the password".into());
    *understood = true;
    r.act(Action::SubmitEnableEncryption);
    r.mark();
    r.reply(
        |b| matches!(b, RequestBody::SetEncryption { .. }),
        server(ErrorCode::Locked, "wrong password"),
    );
    assert_eq!(r.take_sent(), vec![get_recovery()]);
    let key_only = recovery_of(true, false, false);
    r.reply(|b| *b == get_recovery(), recovery_reply(key_only, None));
    assert_eq!(r.m().offered_recovery("d1"), Some(key_only));
}

#[test]
fn removing_a_drive_asks_whether_this_pc_holds_half_of_its_recovery() {
    let mut r = Rig::logged_in(vec![encrypted(DriveState::Stopped)]);
    r.act(Action::AskRemove("d1".into()));
    let held = RequestBody::RecoveryHeld { drive: "d1".into() };
    assert_eq!(r.take_sent(), vec![held.clone()]);
    let half = recovery_of(true, true, true);
    r.reply(|b| *b == held, recovery_reply(half, None));
    assert_eq!(r.m().offered_recovery("d1"), Some(half));
}

/// The recovery key dialog of a drive, not yet written down.
fn unwritten_key() -> Rig {
    let mut r = recovery_settings(recovery_of(false, false, false));
    type_password(&mut r);
    r.act(Action::SubmitRecovery(RecoveryChange::NewKey));
    r.reply(
        |b| matches!(b, RequestBody::SetRecovery { .. }),
        recovery_reply(recovery_of(true, false, false), Some("AAAA-BBBB")),
    );
    r.mark();
    r.effects();
    r
}

#[test]
fn done_says_the_key_was_written_down_and_takes_it_off_the_clipboard() {
    let mut r = unwritten_key();
    r.act(Action::CopyRecoveryKey);
    r.effects();
    let Some(Dialog::RecoveryKey { written, .. }) = &mut r.c.model.dialog else {
        panic!()
    };
    *written = true;
    r.act(Action::CloseDialog);
    let confirm = RequestBody::ConfirmRecoveryKey { drive: "d1".into() };
    assert_eq!(r.take_sent(), vec![confirm]);
    assert!(r.effects().contains(&Effect::ClearSecretCopy));
}

#[test]
fn neither_the_tray_nor_a_sign_out_takes_an_unwritten_key_away() {
    let mut r = unwritten_key();
    r.act(Action::Tray(TrayCommand::Quit));
    assert!(
        matches!(r.m().dialog, Some(Dialog::RecoveryKey { .. })),
        "{:?}",
        r.m().dialog
    );
    r.incoming(Incoming::Event(Event::Auth(AuthInfo::LoggedOut)));
    assert!(
        matches!(r.m().dialog, Some(Dialog::RecoveryKey { .. })),
        "{:?}",
        r.m().dialog
    );
}

fn delete_dialog(r: &Rig) -> (&str, &Option<DeleteInfo>, &Option<String>) {
    match &r.m().dialog {
        Some(Dialog::DeleteDrive {
            drive, info, error, ..
        }) => (drive, info, error),
        other => panic!("{other:?}"),
    }
}

fn type_name(r: &mut Rig, text: &str) {
    let Some(Dialog::DeleteDrive { typed, .. }) = &mut r.c.model.dialog else {
        panic!("{:?}", r.m().dialog)
    };
    *typed = text.into();
}

#[test]
fn deleting_asks_the_agent_what_is_at_stake_and_waits_for_the_name_and_three_seconds() {
    let mut r = Rig::logged_in(vec![
        drive("d1", DriveState::Mounted),
        drive("d2", DriveState::Stopped),
    ]);
    r.act(Action::AskDelete("d1".into()));
    assert_eq!(r.m().dialog, None, "a mounted drive is unmounted first");
    r.act(Action::AskDelete("d2".into()));
    assert_eq!(
        r.take_sent(),
        vec![RequestBody::DeleteDriveInfo { drive: "d2".into() }]
    );
    assert_eq!(r.m().delete_wait(), None, "nothing is known yet");
    r.reply(
        |b| matches!(b, RequestBody::DeleteDriveInfo { .. }),
        Ok(ResponseBody::DeleteDriveInfo {
            drive: "d2".into(),
            synced: true,
            unsent: true,
            linked_folders: vec!["/Archive".into()],
        }),
    );
    assert_eq!(
        delete_dialog(&r).1,
        &Some(DeleteInfo {
            synced: true,
            unsent: true,
            linked_folders: vec!["/Archive".into()],
        })
    );

    type_name(&mut r, "Drive d2");
    r.act(Action::ConfirmDelete);
    r.advance(2.9);
    r.act(Action::ConfirmDelete);
    assert!(r.sent().is_empty(), "the button is locked for 3 seconds");
    assert_eq!(r.m().delete_wait(), Some(1));

    r.advance(0.2);
    assert_eq!(r.m().delete_wait(), Some(0));
    type_name(&mut r, "drive d2");
    r.act(Action::ConfirmDelete);
    assert!(r.sent().is_empty(), "the name has to match");

    type_name(&mut r, "Drive d2");
    r.act(Action::ConfirmDelete);
    assert_eq!(
        r.take_sent(),
        vec![RequestBody::DeleteDrive {
            drive: "d2".into(),
            name: "Drive d2".into()
        }]
    );
    r.reply(
        |b| matches!(b, RequestBody::DeleteDrive { .. }),
        server(ErrorCode::Internal, "no answer"),
    );
    assert_eq!(delete_dialog(&r).2.as_deref(), Some("no answer"));
    assert!(r.m().drive("d2").is_some());

    r.act(Action::ConfirmDelete);
    r.reply(
        |b| matches!(b, RequestBody::DeleteDrive { .. }),
        Ok(ResponseBody::Ack),
    );
    assert_eq!(r.m().dialog, None);
    assert!(r.m().drive("d2").is_none());
    assert!(r.m().drive("d1").is_some());
}

#[test]
fn an_older_agent_is_explained_in_the_delete_dialog() {
    let mut r = Rig::logged_in(vec![drive("d1", DriveState::Stopped)]);
    r.act(Action::AskDelete("d1".into()));
    r.reply(
        |b| matches!(b, RequestBody::DeleteDriveInfo { .. }),
        server(
            ErrorCode::BadRequest,
            "bad request: unknown variant `delete_drive_info`",
        ),
    );
    let (drive, info, error) = delete_dialog(&r);
    assert_eq!((drive, info), ("d1", &None));
    assert!(error.as_deref().unwrap().contains("older"), "{error:?}");
    assert_eq!(r.m().delete_wait(), None);
}

#[test]
fn signing_in_puts_the_proxy_card_away() {
    let mut r = Rig::online(AuthInfo::LoggedOut, vec![]);
    r.act(Action::OpenProxy);
    assert!(r.m().proxy_panel);
    r.event(Event::Auth(AuthInfo::LoggedIn));
    // so that the next sign-out starts at the sign-in screen
    assert!(!r.m().proxy_panel);
}

#[test]
fn a_speed_limit_that_cannot_be_saved_is_said_in_the_persons_language() {
    crate::i18n::set_lang(crate::i18n::Lang::PtBr);
    assert_eq!(
        super::localized_message("could not save the speed limits: denied"),
        "não foi possível salvar os limites de velocidade: denied"
    );
    crate::i18n::set_lang(crate::i18n::Lang::EnUs);
}

// --- speed limits -------------------------------------------------------------------------------

fn limits(upload_on: bool, upload: u64) -> telefs_ipc::speed::SpeedSettings {
    telefs_ipc::speed::SpeedSettings {
        upload: telefs_ipc::speed::SpeedLimit {
            on: upload_on,
            bytes_per_sec: upload,
        },
        ..Default::default()
    }
}

/// Connected, with the agent's answer about its limits still to come.
fn asking_for_limits() -> Rig {
    let mut r = Rig::new();
    r.incoming(Incoming::Connected);
    r.reply(
        |b| *b == RequestBody::Status,
        Ok(ResponseBody::Status(status(AuthInfo::LoggedIn))),
    );
    assert!(r.sent().contains(&RequestBody::GetSpeedLimits));
    r
}

#[test]
fn the_speed_limits_come_from_the_agent() {
    let mut r = asking_for_limits();
    assert_eq!(r.m().speed, None, "nothing is shown before the agent says");
    r.reply(
        |b| *b == RequestBody::GetSpeedLimits,
        Ok(ResponseBody::SpeedLimits {
            limits: limits(true, 2_000_000),
        }),
    );
    assert_eq!(r.m().speed, Some(limits(true, 2_000_000)));
    assert_eq!(r.m().uploads.upload_limit, 2_000_000);
}

#[test]
fn an_older_agent_has_no_speed_limits_and_nothing_is_said() {
    let mut r = asking_for_limits();
    r.reply(
        |b| *b == RequestBody::GetSpeedLimits,
        server(
            ErrorCode::BadRequest,
            "bad request: unknown variant `get_speed_limits`",
        ),
    );
    assert_eq!(r.m().speed, None);
    assert!(r.toast_texts().is_empty(), "{:?}", r.toast_texts());
}

#[test]
fn a_new_limit_shows_at_once_and_a_refused_one_is_asked_again() {
    let mut r = asking_for_limits();
    r.reply(
        |b| *b == RequestBody::GetSpeedLimits,
        Ok(ResponseBody::SpeedLimits {
            limits: limits(false, 1_000_000),
        }),
    );
    r.mark();
    let chosen = limits(true, 500_000);
    r.act(Action::SetSpeedLimits(chosen));
    assert_eq!(
        r.take_sent(),
        vec![RequestBody::SetSpeedLimits { limits: chosen }]
    );
    r.reply(
        |b| matches!(b, RequestBody::SetSpeedLimits { .. }),
        Ok(ResponseBody::Ack),
    );
    assert_eq!(r.m().speed, Some(chosen));
    assert_eq!(r.m().uploads.upload_limit, 500_000);

    r.act(Action::SetSpeedLimits(limits(false, 500_000)));
    r.reply(
        |b| matches!(b, RequestBody::SetSpeedLimits { limits } if !limits.upload.on),
        server(ErrorCode::Internal, "disk full"),
    );
    r.reply(
        |b| *b == RequestBody::GetSpeedLimits,
        Ok(ResponseBody::SpeedLimits { limits: chosen }),
    );
    assert_eq!(
        r.m().speed,
        Some(chosen),
        "what the agent holds stays shown"
    );
    assert!(
        r.toast_texts()
            .iter()
            .any(|(kind, text)| *kind == ToastKind::Error && text.contains("disk full")),
        "{:?}",
        r.toast_texts()
    );
}

mod password_removal;
