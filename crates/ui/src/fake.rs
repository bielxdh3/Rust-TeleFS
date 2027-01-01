//! A stand-in agent for tests, screenshots and manual runs (`examples/fake_agent.rs`).
//!
//! It speaks the real protocol (it implements `telefs_ipc::conn::Handler`) but keeps everything
//! in memory: it never contacts Telegram, never mounts anything and never touches a disk.
//! Login rules: any phone gets a code; code `00000` is wrong; with [`FakeAgent::with_2fa`] the
//! password `wrong` is refused and anything else accepted.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use telefs_ipc::conn::Handler;
use telefs_ipc::protocol::*;
use tokio::sync::broadcast;

const GB: u64 = 1_000_000_000;

pub struct FakeAgent {
    state: Mutex<State>,
    events: broadcast::Sender<Event>,
    /// How long a mount takes (to exercise busy states).
    pub mount_delay: Duration,
    /// How long an unmount takes.
    pub unmount_delay: Duration,
    /// How long listing an imported chat's files takes (it walks the whole history).
    pub listing_delay: Duration,
    /// How long checking for or preparing an update takes (both ask GitHub).
    pub update_delay: Duration,
}

struct State {
    auth: AuthInfo,
    require_2fa: bool,
    drives: Vec<DriveInfo>,
    proxy: telefs_ipc::proxy::ProxyInfo,
    speed: telefs_ipc::speed::SpeedSettings,
    available_chats: Vec<ChatInfo>,
    imported_chats: BTreeMap<i64, ImportedChatInfo>,
    folder_channels: BTreeMap<DriveId, Vec<FolderChannelInfo>>,
    kept: std::collections::BTreeSet<(DriveId, String)>,
    compressed: std::collections::BTreeSet<DriveId>,
    watched: BTreeMap<DriveId, WatchFolder>,
    passwords: BTreeMap<DriveId, String>,
    recovery: BTreeMap<DriveId, RecoveryInfo>,
    transfers: BTreeMap<DriveId, TransferInfo>,
    unverified: BTreeMap<DriveId, Vec<String>>,
    versions: BTreeMap<DriveId, VersionSettings>,
    logs: Vec<String>,
    started: Instant,
    qr_serial: u32,
    next_message: i32,
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn err(code: ErrorCode, m: &str) -> ErrorBody {
    ErrorBody::new(code, m)
}

fn drive(id: &str, name: &str, mount_point: &str, state: DriveState, encrypted: bool) -> DriveInfo {
    DriveInfo {
        id: id.into(),
        name: name.into(),
        state,
        options: DriveOptions {
            mount_point: mount_point.into(),
            label: name.into(),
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
        encrypted,
        snapshot_interval_secs: DEFAULT_SNAPSHOT_INTERVAL_SECS,
        snapshot_daily_at: None,
        last_snapshot_at_ms: None,
        mounted_at: (state == DriveState::Mounted).then(|| mount_point.into()),
        last_error: None,
        partly_unmounted: false,
        lost: Default::default(),
        sync_setting_damaged: false,
        password_hint: None,
        password_removed: false,
    }
}

impl FakeAgent {
    fn with(state: State) -> Self {
        Self {
            state: Mutex::new(state),
            events: broadcast::channel(64).0,
            mount_delay: Duration::ZERO,
            unmount_delay: Duration::ZERO,
            listing_delay: Duration::ZERO,
            update_delay: Duration::ZERO,
        }
    }

    /// Logged out, no drives: what a first start looks like.
    pub fn fresh() -> Self {
        Self::with(State {
            auth: AuthInfo::LoggedOut,
            require_2fa: false,
            drives: Vec::new(),
            available_chats: vec![
                ChatInfo {
                    id: -1001,
                    title: "Studio archive".into(),
                    kind: ChatKind::Channel,
                },
                ChatInfo {
                    id: -1002,
                    title: "Project group".into(),
                    kind: ChatKind::Group,
                },
            ],
            imported_chats: BTreeMap::new(),
            proxy: Default::default(),
            speed: Default::default(),
            folder_channels: BTreeMap::new(),
            kept: Default::default(),
            compressed: Default::default(),
            watched: BTreeMap::new(),
            passwords: BTreeMap::new(),
            recovery: BTreeMap::new(),
            transfers: BTreeMap::new(),
            unverified: BTreeMap::new(),
            versions: BTreeMap::new(),
            logs: vec!["agent started (fake)".into()],
            started: Instant::now(),
            qr_serial: 0,
            next_message: 100,
        })
    }

    /// Logged in with three drives: one mounted and uploading, one stopped, one locked.
    pub fn demo() -> Self {
        let a = Self::fresh();
        {
            let mut s = a.lock();
            s.auth = AuthInfo::LoggedIn;
            s.drives = vec![
                drive("photos", "Photos", "T:", DriveState::Mounted, false),
                drive(
                    "archive",
                    "Archive",
                    r"D:\TeleFS\Archive",
                    DriveState::Stopped,
                    false,
                ),
                drive("vault", "Vault", "V:", DriveState::Locked, true),
            ];
            s.passwords.insert("vault".into(), "correct horse".into());
            s.transfers.insert(
                "photos".into(),
                TransferInfo {
                    staged: 2,
                    queued: 5,
                    uploading: 2,
                    failed: 1,
                    unverified: 2,
                    pending_bytes: 1_840_000_000,
                    failed_bytes: 12_000_000,
                    confirmed_bytes: 48_300_000_000,
                    retries: 3,
                    obsolete_parts: 0,
                    cache_used: 6_400_000_000,
                    cache_limit: 10 * GB,
                    cache_dirty_bytes: 1_840_000_000,
                    ..TransferInfo::default()
                },
            );
            s.transfers.insert(
                "archive".into(),
                TransferInfo {
                    confirmed_bytes: 212_000_000_000,
                    cache_limit: 10 * GB,
                    ..TransferInfo::default()
                },
            );
            s.unverified.insert(
                "photos".into(),
                vec!["/2026/trip/IMG_0412.jpg".into(), "/notes/todo.txt".into()],
            );
            s.logs = (0..40)
                .map(|i| {
                    format!(
                        "2026-12-12T08:{:02}:00Z  INFO upload confirmed part {i}",
                        i % 60
                    )
                })
                .collect();
        }
        a
    }

    /// Accounts with two-step verification.
    pub fn with_2fa(self) -> Self {
        self.lock().require_2fa = true;
        self
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn emit(&self, e: Event) {
        let _ = self.events.send(e);
    }

    fn set_auth(&self, s: &mut State, a: AuthInfo) -> ResponseBody {
        s.auth = a.clone();
        self.emit(Event::Auth(a.clone()));
        ResponseBody::Auth(a)
    }

    fn find(s: &mut State, id: &str) -> Result<usize, ErrorBody> {
        s.drives
            .iter()
            .position(|d| d.id == id)
            .ok_or_else(|| err(ErrorCode::NotFound, "no such drive"))
    }

    /// What a drive whose password was removed refuses, each with the contract's message.
    fn keeps_password(d: &DriveInfo, refusal: &str) -> Result<(), ErrorBody> {
        if d.password_removed {
            return Err(err(ErrorCode::Conflict, refusal));
        }
        Ok(())
    }

    fn changed(&self, d: &DriveInfo) -> ResponseBody {
        self.emit(Event::Drive(d.clone()));
        ResponseBody::Drive(d.clone())
    }

    fn handle_now(&self, body: RequestBody) -> Result<ResponseBody, ErrorBody> {
        use RequestBody::*;
        let mut s = self.lock();
        let logged_in = s.auth == AuthInfo::LoggedIn;
        match body {
            CheckForUpdates => Ok(ResponseBody::UpdateCheck(UpdateInfo {
                current_version: env!("CARGO_PKG_VERSION").into(),
                available: None,
            })),
            PrepareUpdate { version } => Ok(ResponseBody::UpdatePrepared {
                version,
                installer_path: std::env::temp_dir()
                    .join("TeleFS-fake-verified-installer.exe")
                    .to_string_lossy()
                    .into_owned(),
            }),
            Status => Ok(ResponseBody::Status(StatusInfo {
                protocol: PROTOCOL_VERSION,
                agent_version: "0.1.0 (fake)".into(),
                uptime_secs: s.started.elapsed().as_secs(),
                auth: s.auth.clone(),
                drives: s.drives.len() as u32,
                mounted: s
                    .drives
                    .iter()
                    .filter(|d| d.state == DriveState::Mounted)
                    .count() as u32,
            })),
            ListDrives => Ok(ResponseBody::Drives {
                drives: s.drives.clone(),
            }),
            AddDrive(a) => {
                if !logged_in {
                    return Err(err(ErrorCode::Unauthenticated, "log in to Telegram first"));
                }
                if s.drives.iter().any(|d| {
                    d.options
                        .mount_point
                        .eq_ignore_ascii_case(&a.options.mount_point)
                }) {
                    return Err(err(
                        ErrorCode::Conflict,
                        "that mount point is already used by another drive",
                    ));
                }
                let base: String = a
                    .name
                    .to_lowercase()
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                    .take(40)
                    .collect();
                let base = if base.trim_matches('-').is_empty() {
                    "drive".to_string()
                } else {
                    base
                };
                let mut id = base.clone();
                let mut n = 2;
                while s.drives.iter().any(|d| d.id == id) {
                    id = format!("{base}-{n}");
                    n += 1;
                }
                let d = DriveInfo {
                    id,
                    name: a.name,
                    state: DriveState::Stopped,
                    options: a.options,
                    encrypted: false,
                    snapshot_interval_secs: DEFAULT_SNAPSHOT_INTERVAL_SECS,
                    snapshot_daily_at: None,
                    last_snapshot_at_ms: None,
                    mounted_at: None,
                    last_error: None,
                    partly_unmounted: false,
                    lost: Default::default(),
                    sync_setting_damaged: false,
                    password_hint: None,
                    password_removed: false,
                };
                s.drives.push(d.clone());
                Ok(self.changed(&d))
            }
            GetProxy => Ok(ResponseBody::Proxy {
                proxy: s.proxy.clone(),
            }),
            SetProxy { proxy } => {
                proxy
                    .validate(proxy.enabled)
                    .map_err(|why| err(ErrorCode::BadRequest, why))?;
                s.proxy = telefs_ipc::proxy::ProxyInfo {
                    enabled: proxy.enabled,
                    host: proxy.host,
                    port: proxy.port,
                    user: proxy.user,
                    has_password: proxy.password.is_some() || s.proxy.has_password,
                };
                Ok(ResponseBody::Ack)
            }
            TestProxy { .. } => Ok(ResponseBody::ProxyChecked {
                result: telefs_ipc::proxy::ProxyCheck::Works,
            }),
            CheckTelegram => Ok(ResponseBody::TelegramReach { unreachable: false }),
            GetSpeedLimits => Ok(ResponseBody::SpeedLimits { limits: s.speed }),
            SetSpeedLimits { limits } => {
                limits
                    .validate()
                    .map_err(|e| err(ErrorCode::BadRequest, &e))?;
                s.speed = limits;
                Ok(ResponseBody::Ack)
            }
            DeleteDriveInfo { drive } => {
                let i = Self::find(&mut s, &drive)?;
                Ok(ResponseBody::DeleteDriveInfo {
                    drive: s.drives[i].id.clone(),
                    synced: false,
                    unsent: false,
                    linked_folders: Vec::new(),
                })
            }
            DeleteDrive { drive, name } => {
                let i = Self::find(&mut s, &drive)?;
                if s.drives[i].state == DriveState::Mounted {
                    return Err(err(ErrorCode::Conflict, "unmount the drive first"));
                }
                if s.drives[i].name.trim() != name.trim() {
                    return Err(err(
                        ErrorCode::BadRequest,
                        "the typed name is not the drive's name",
                    ));
                }
                s.drives.remove(i);
                s.transfers.remove(&drive);
                Ok(ResponseBody::Ack)
            }
            RemoveDrive { drive } => {
                let i = Self::find(&mut s, &drive)?;
                if s.drives[i].state == DriveState::Mounted {
                    return Err(err(ErrorCode::Conflict, "unmount the drive first"));
                }
                s.drives.remove(i);
                s.transfers.remove(&drive);
                Ok(ResponseBody::Ack)
            }
            Mount { drive } => {
                let i = Self::find(&mut s, &drive)?;
                if !logged_in {
                    return Err(err(ErrorCode::Unauthenticated, "log in to Telegram first"));
                }
                let d = &mut s.drives[i];
                match d.state {
                    DriveState::Locked => Err(err(ErrorCode::Locked, "unlock the drive first")),
                    DriveState::Mounted => Err(err(ErrorCode::Conflict, "already mounted")),
                    _ => {
                        d.state = DriveState::Mounted;
                        d.mounted_at = Some(if d.options.mount_point == "*:" {
                            "Y:".into()
                        } else {
                            d.options.mount_point.clone()
                        });
                        d.last_error = None;
                        let d = d.clone();
                        Ok(self.changed(&d))
                    }
                }
            }
            Unmount { drive } => {
                let i = Self::find(&mut s, &drive)?;
                let d = &mut s.drives[i];
                d.state = DriveState::Stopped;
                d.mounted_at = None;
                let d = d.clone();
                Ok(self.changed(&d))
            }
            AuthStatus => Ok(ResponseBody::Auth(s.auth.clone())),
            AuthStartQr => {
                s.qr_serial += 1;
                let url = format!("tg://login?token=FAKE-TOKEN-{:04}", s.qr_serial);
                Ok(self.set_auth(
                    &mut s,
                    AuthInfo::QrPending {
                        url: Secret::new(url),
                        expires: unix_now() + 30,
                    },
                ))
            }
            AuthRequestCode { .. } => Ok(self.set_auth(&mut s, AuthInfo::CodeSent)),
            AuthCodeInfo
            | AuthResendCode
            | AuthLoginEmail { .. }
            | AuthConfirmLoginEmail { .. } => Ok(ResponseBody::CodeDelivery { delivery: None }),
            AuthSubmitCode { code } => {
                if s.auth != AuthInfo::CodeSent {
                    return Err(err(ErrorCode::BadRequest, "request a code first"));
                }
                if code.expose() == "00000" {
                    return Err(err(ErrorCode::BadRequest, "PHONE_CODE_INVALID"));
                }
                let next = if s.require_2fa {
                    AuthInfo::PasswordRequired {
                        hint: Some("the usual one".into()),
                    }
                } else {
                    AuthInfo::LoggedIn
                };
                Ok(self.set_auth(&mut s, next))
            }
            AuthSubmitPassword { password } => {
                if !matches!(s.auth, AuthInfo::PasswordRequired { .. }) {
                    return Err(err(ErrorCode::BadRequest, "no password was asked for"));
                }
                if password.expose() == "wrong" {
                    return Err(err(ErrorCode::BadRequest, "PASSWORD_HASH_INVALID"));
                }
                Ok(self.set_auth(&mut s, AuthInfo::LoggedIn))
            }
            AuthLogout => {
                for d in &mut s.drives {
                    if d.state == DriveState::Mounted {
                        d.state = DriveState::Stopped;
                        d.mounted_at = None;
                    }
                }
                s.imported_chats.clear();
                s.folder_channels.clear();
                Ok(self.set_auth(&mut s, AuthInfo::LoggedOut))
            }
            Transfers { drive } => Ok(ResponseBody::Transfers {
                transfers: s
                    .transfers
                    .iter()
                    .filter(|(id, _)| drive.as_ref().is_none_or(|d| d == *id))
                    .map(|(id, t)| DriveTransfers {
                        drive: id.clone(),
                        stats: *t,
                    })
                    .collect(),
            }),
            UploadProgress { .. } => Ok(ResponseBody::UploadProgress { drives: vec![] }),
            UploadPackFiles { pack, offset, .. } => Ok(ResponseBody::UploadPackFiles {
                pack,
                offset,
                total: 0,
                files: vec![],
            }),
            SetUploadPaused { drive, .. } => {
                Self::find(&mut s, &drive)?;
                Ok(ResponseBody::Ack)
            }
            CancelAllUploads { drive } => {
                if let Some(drive) = drive {
                    Self::find(&mut s, &drive)?;
                }
                Ok(ResponseBody::Ack)
            }
            ResumeUploadPack { drive, .. } => {
                Self::find(&mut s, &drive)?;
                Ok(ResponseBody::Ack)
            }
            DismissLostFiles { .. } => Ok(ResponseBody::Ack),
            PauseAllUploads { drive } | ResumeAllUploads { drive } => {
                if let Some(drive) = drive {
                    Self::find(&mut s, &drive)?;
                }
                Ok(ResponseBody::Ack)
            }
            CancelUpload { drive, .. } => {
                Self::find(&mut s, &drive)?;
                Ok(ResponseBody::Ack)
            }
            CancelUploadExact {
                drive,
                node,
                publication_id,
                ..
            } => {
                Self::find(&mut s, &drive)?;
                Ok(ResponseBody::UploadCancelled {
                    node,
                    publication_id,
                })
            }
            ListUnverified { drive } => {
                let i = Self::find(&mut s, &drive)?;
                if s.drives[i].state != DriveState::Mounted {
                    return Err(err(ErrorCode::Conflict, "the drive is not mounted"));
                }
                Ok(ResponseBody::Unverified {
                    paths: s.unverified.get(&drive).cloned().unwrap_or_default(),
                })
            }
            ResolveUnverified { drive, path, .. } => {
                let list = s.unverified.entry(drive).or_default();
                let before = list.len();
                list.retain(|p| *p != path);
                if list.len() == before {
                    return Err(err(ErrorCode::NotFound, "not found"));
                }
                Ok(ResponseBody::Ack)
            }
            ListTrash { .. } => Ok(ResponseBody::Trash {
                entries: Vec::new(),
            }),
            RestoreTrash { .. } | EmptyTrash { .. } => Ok(ResponseBody::Ack),
            GetVersionSettings { drive } => Ok(ResponseBody::VersionSettings(
                s.versions.get(&drive).copied().unwrap_or_default(),
            )),
            SetVersionSettings { drive, settings } => {
                s.versions.insert(drive, settings);
                Ok(ResponseBody::Ack)
            }
            ListVersions { .. } => Ok(ResponseBody::Versions {
                entries: Vec::new(),
                total: 0,
            }),
            RestoreVersion { .. } | DeleteVersion { .. } => Ok(ResponseBody::Ack),
            GetCacheOptions { drive } => {
                let i = Self::find(&mut s, &drive)?;
                let t = s.transfers.get(&drive).copied().unwrap_or_default();
                Ok(ResponseBody::Cache(CacheInfo {
                    cache_limit: s.drives[i].options.cache_limit,
                    cache_used: t.cache_used,
                    dirty_bytes: t.cache_dirty_bytes,
                }))
            }
            SetKeepOffline { drive, path, keep } => {
                Self::find(&mut s, &drive)?;
                if keep {
                    s.kept.insert((drive.clone(), path));
                } else {
                    s.kept.remove(&(drive.clone(), path));
                }
                Ok(kept(&s, &drive))
            }
            SetWatchFolder { drive, folder } => {
                Self::find(&mut s, &drive)?;
                match &folder {
                    Some(folder) => s.watched.insert(drive, folder.clone()),
                    None => s.watched.remove(&drive),
                };
                Ok(ResponseBody::WatchFolder { folder })
            }
            GetWatchFolder { drive } => {
                Self::find(&mut s, &drive)?;
                Ok(ResponseBody::WatchFolder {
                    folder: s.watched.get(&drive).cloned(),
                })
            }
            ListKeepOffline { drive } => {
                Self::find(&mut s, &drive)?;
                Ok(kept(&s, &drive))
            }
            SetOfflineCompression { drive, on } => {
                Self::find(&mut s, &drive)?;
                if on {
                    s.compressed.insert(drive.clone());
                } else {
                    s.compressed.remove(&drive);
                }
                Ok(kept(&s, &drive))
            }
            ClearCache { drive } => {
                Self::find(&mut s, &drive)?;
                Ok(ResponseBody::CacheCleared { freed_bytes: 0 })
            }
            SetCacheOptions { drive, cache_limit } => {
                let i = Self::find(&mut s, &drive)?;
                s.drives[i].options.cache_limit = cache_limit;
                Ok(ResponseBody::Ack)
            }
            SetStorageOptions {
                drive,
                cache_limit,
                read_cache,
                cache_unlimited,
                cache_retention,
                cache_dir,
                size_bytes,
                preview_limit,
            } => {
                let i = Self::find(&mut s, &drive)?;
                s.drives[i].options.cache_limit = cache_limit;
                s.drives[i].options.read_cache = read_cache;
                s.drives[i].options.cache_dir = cache_dir;
                s.drives[i].options.cache_unlimited = cache_unlimited;
                s.drives[i].options.cache_retention = cache_retention;
                if let Some(size) = size_bytes {
                    s.drives[i].options.size_bytes = size;
                }
                if let Some(limit) = preview_limit {
                    s.drives[i].options.preview_limit = limit;
                }
                Ok(ResponseBody::Ack)
            }
            SetDriveWriteBuffer {
                drive,
                write_buffer_mb,
            } => {
                let i = Self::find(&mut s, &drive)?;
                s.drives[i].options.write_buffer_mb = write_buffer_mb;
                Ok(ResponseBody::Ack)
            }
            SetRememberPassword { drive, remember } => {
                let i = Self::find(&mut s, &drive)?;
                s.drives[i].options.remember_password = remember;
                Ok(ResponseBody::Ack)
            }
            SetWriteMode { .. } => Ok(ResponseBody::Ack),
            RemoveEncryptedFiles { drive } => {
                let i = Self::find(&mut s, &drive)?;
                Self::keeps_password(&s.drives[i], PASSWORD_REMOVED)?;
                s.drives[i].encrypted = false;
                Ok(ResponseBody::Drive(s.drives[i].clone()))
            }
            SetEncryption {
                drive,
                enabled,
                password,
                hint,
            } => {
                let i = Self::find(&mut s, &drive)?;
                Self::keeps_password(&s.drives[i], PASSWORD_REMOVED)?;
                if enabled {
                    if password.expose().is_empty() {
                        return Err(err(ErrorCode::BadRequest, "a password is required"));
                    }
                    match s.passwords.get(&drive) {
                        Some(p) if p != password.expose() => {
                            return Err(err(ErrorCode::Locked, "wrong password"));
                        }
                        _ => {
                            s.passwords.insert(drive.clone(), password.expose().into());
                        }
                    }
                }
                s.drives[i].encrypted = enabled;
                if let Some(hint) = hint {
                    s.drives[i].password_hint = Some(hint.expose().into());
                }
                let d = s.drives[i].clone();
                Ok(self.changed(&d))
            }
            ChangePassword {
                drive,
                old,
                new,
                hint,
            } => {
                let i = Self::find(&mut s, &drive)?;
                Self::keeps_password(&s.drives[i], NO_PASSWORD)?;
                if s.passwords.get(&drive).map(String::as_str) != Some(old.expose()) {
                    return Err(err(ErrorCode::Locked, "wrong password"));
                }
                s.drives[i].password_hint = hint.map(|h| h.expose().into());
                s.passwords.insert(drive, new.expose().into());
                Ok(ResponseBody::Ack)
            }
            UnlockDrive { drive, password } => {
                let i = Self::find(&mut s, &drive)?;
                if !s.drives[i].encrypted {
                    return Err(err(ErrorCode::Conflict, "the drive is not encrypted"));
                }
                if s.passwords.get(&drive).map(String::as_str) != Some(password.expose()) {
                    return Err(err(ErrorCode::Locked, "wrong password"));
                }
                if s.drives[i].state == DriveState::Locked {
                    s.drives[i].state = DriveState::Stopped;
                }
                let d = s.drives[i].clone();
                Ok(self.changed(&d))
            }
            RemovePassword { drive, password } => {
                let i = Self::find(&mut s, &drive)?;
                if !s.drives[i].encrypted || s.drives[i].password_removed {
                    return Err(err(ErrorCode::Conflict, NO_PASSWORD));
                }
                if s.passwords.get(&drive).map(String::as_str) != Some(password.expose()) {
                    return Err(err(ErrorCode::Locked, "wrong password"));
                }
                s.passwords.remove(&drive);
                s.recovery.remove(&drive);
                let d = &mut s.drives[i];
                d.password_removed = true;
                d.password_hint = None;
                d.options.remember_password = false;
                if d.state == DriveState::Locked {
                    d.state = DriveState::Stopped;
                }
                let d = d.clone();
                self.changed(&d);
                Ok(ResponseBody::Ack)
            }
            ConfirmRecoveryKey { .. } => Ok(ResponseBody::Ack),
            GetRecovery { drive } | RecoveryHeld { drive } => {
                Self::find(&mut s, &drive)?;
                let info = s.recovery.get(&drive).copied().unwrap_or_default();
                Ok(ResponseBody::Recovery { info, key: None })
            }
            SetRecovery {
                drive,
                password,
                change,
            } => {
                let i = Self::find(&mut s, &drive)?;
                Self::keeps_password(&s.drives[i], NO_PASSWORD)?;
                if s.passwords.get(&drive).map(String::as_str) != Some(password.expose()) {
                    return Err(err(ErrorCode::Locked, "wrong password"));
                }
                let info = s.recovery.entry(drive).or_default();
                let mut made = false;
                match change {
                    RecoveryChange::NewKey => (info.key, made) = (true, true),
                    RecoveryChange::RemoveKey => info.key = false,
                    RecoveryChange::TrustThisPc(on) => info.this_pc = on,
                    RecoveryChange::RequireBoth(on) => {
                        (info.both, info.key, info.this_pc, made) = (on, true, true, true);
                    }
                }
                let key = made.then(|| Secret::new(["0000"; 14].join("-")));
                Ok(ResponseBody::Recovery { info: *info, key })
            }
            RecoverDrive { drive, key, new } => {
                let i = Self::find(&mut s, &drive)?;
                Self::keeps_password(&s.drives[i], NO_PASSWORD)?;
                let info = s.recovery.get(&drive).copied().unwrap_or_default();
                let opens = match key {
                    Some(_) => info.key,
                    None => info.this_pc && !info.both,
                };
                if !opens {
                    return Err(err(
                        ErrorCode::Locked,
                        "that recovery key does not open this drive",
                    ));
                }
                s.passwords.insert(drive, new.expose().into());
                s.drives[i].encrypted = true;
                s.drives[i].password_hint = None;
                if s.drives[i].state == DriveState::Locked {
                    s.drives[i].state = DriveState::Stopped;
                }
                let d = s.drives[i].clone();
                Ok(self.changed(&d))
            }
            SnapshotNow { drive } => {
                let i = Self::find(&mut s, &drive)?;
                if !logged_in {
                    return Err(err(ErrorCode::Unauthenticated, "log in to Telegram first"));
                }
                if s.drives[i].state != DriveState::Mounted {
                    return Err(err(ErrorCode::Conflict, "the drive is not mounted"));
                }
                s.next_message += 1;
                Ok(ResponseBody::Snapshot(SnapshotInfo {
                    message_id: s.next_message,
                    size: 182_272,
                    published_at_ms: unix_now().saturating_mul(1_000),
                }))
            }
            RestoreCatalog { drive } => {
                let i = Self::find(&mut s, &drive)?;
                if s.drives[i].state == DriveState::Mounted {
                    return Err(err(
                        ErrorCode::Conflict,
                        "unmount the drive before restoring",
                    ));
                }
                Ok(ResponseBody::Ack)
            }
            SetDriveSync { .. } | ForgetSyncDevice { .. } => Ok(ResponseBody::Ack),
            RenameDrive { drive, name } => {
                let i = Self::find(&mut s, &drive)?;
                s.drives[i].name = name;
                let d = s.drives[i].clone();
                Ok(self.changed(&d))
            }
            SetSnapshotInterval {
                drive,
                interval_secs,
                daily_at,
            } => {
                if !(MIN_SNAPSHOT_INTERVAL_SECS..=MAX_SNAPSHOT_INTERVAL_SECS)
                    .contains(&interval_secs)
                {
                    return Err(err(
                        ErrorCode::BadRequest,
                        "snapshot interval is out of range",
                    ));
                }
                let i = Self::find(&mut s, &drive)?;
                s.drives[i].snapshot_interval_secs = interval_secs;
                s.drives[i].snapshot_daily_at = daily_at;
                let d = s.drives[i].clone();
                Ok(self.changed(&d))
            }
            ListAvailableChats => {
                if !logged_in {
                    return Err(err(ErrorCode::Unauthenticated, "log in to Telegram first"));
                }
                Ok(ResponseBody::AvailableChats {
                    chats: s.available_chats.clone(),
                })
            }
            ImportChat { chat_id, options } => {
                if !logged_in {
                    return Err(err(ErrorCode::Unauthenticated, "log in to Telegram first"));
                }
                if let Some(chat) = s.imported_chats.get(&chat_id) {
                    return Ok(ResponseBody::ImportedChat(chat.clone()));
                }
                let chat = s
                    .available_chats
                    .iter()
                    .find(|chat| chat.id == chat_id)
                    .ok_or_else(|| err(ErrorCode::NotFound, "selected chat is not accessible"))?;
                let imported = ImportedChatInfo {
                    id: chat.id,
                    title: chat.title.clone(),
                    kind: chat.kind,
                    options,
                };
                s.imported_chats.insert(chat_id, imported.clone());
                Ok(ResponseBody::ImportedChat(imported))
            }
            RemoveImportedChat { chat_id } => {
                if s.imported_chats.remove(&chat_id).is_some() {
                    Ok(ResponseBody::Ack)
                } else {
                    Err(err(ErrorCode::NotFound, "this chat is not imported"))
                }
            }
            ListImportedChats => {
                if !logged_in {
                    return Err(err(ErrorCode::Unauthenticated, "log in to Telegram first"));
                }
                Ok(ResponseBody::ImportedChats {
                    drives: s.imported_chats.values().cloned().collect(),
                })
            }
            ListImportedChatDocuments { chat_id } => {
                if !logged_in {
                    return Err(err(ErrorCode::Unauthenticated, "log in to Telegram first"));
                }
                if !s.imported_chats.contains_key(&chat_id) {
                    return Err(err(ErrorCode::NotFound, "import the chat first"));
                }
                Ok(ResponseBody::ChatDocuments {
                    documents: vec![ChatDocumentInfo {
                        message_id: 1,
                        name: "project-notes.txt".into(),
                        size: 4_096,
                    }],
                    truncated: false,
                })
            }
            SetFolderChannel {
                drive,
                folder,
                chat_id,
            } => {
                Self::find(&mut s, &drive)?;
                if !logged_in {
                    return Err(err(ErrorCode::Unauthenticated, "log in to Telegram first"));
                }
                if let Some(chat_id) = chat_id {
                    let chat = s
                        .available_chats
                        .iter()
                        .find(|chat| chat.id == chat_id)
                        .ok_or_else(|| {
                            err(ErrorCode::NotFound, "selected channel is not accessible")
                        })?;
                    if chat.kind != ChatKind::Channel {
                        return Err(err(
                            ErrorCode::BadRequest,
                            "folder mappings require a Telegram channel",
                        ));
                    }
                    let mappings = s.folder_channels.entry(drive.clone()).or_default();
                    mappings.retain(|mapping| !mapping.folder.eq_ignore_ascii_case(&folder));
                    mappings.push(FolderChannelInfo {
                        folder,
                        chat_id,
                        channel_id: chat_id,
                        remote_file_count: 0,
                        sync_state: FolderSyncState::Synced,
                    });
                } else if let Some(mappings) = s.folder_channels.get_mut(&drive) {
                    mappings.retain(|mapping| !mapping.folder.eq_ignore_ascii_case(&folder));
                }
                let mappings = s.folder_channels.get(&drive).cloned().unwrap_or_default();
                Ok(ResponseBody::FolderChannels { drive, mappings })
            }
            ListFolderChannels { drive } => {
                let _ = Self::find(&mut s, &drive)?;
                Ok(ResponseBody::FolderChannels {
                    mappings: s.folder_channels.get(&drive).cloned().unwrap_or_default(),
                    drive,
                })
            }
            Diagnostics { max_lines, .. } => {
                let n = s.logs.len().saturating_sub(max_lines as usize);
                Ok(ResponseBody::Logs {
                    lines: s.logs[n..].to_vec(),
                })
            }
            ImportPath { .. } | ImportStatus { .. } | CancelImport { .. } => Err(err(
                ErrorCode::Unsupported,
                "direct import is not simulated by the fake agent",
            )),
            Subscribe => Ok(ResponseBody::Subscribed),
            Shutdown => Ok(ResponseBody::Ack),
        }
    }
}

impl Handler for FakeAgent {
    async fn handle(&self, body: RequestBody) -> Result<ResponseBody, ErrorBody> {
        if matches!(body, RequestBody::Mount { .. }) && !self.mount_delay.is_zero() {
            tokio::time::sleep(self.mount_delay).await;
        }
        if matches!(body, RequestBody::Unmount { .. }) && !self.unmount_delay.is_zero() {
            tokio::time::sleep(self.unmount_delay).await;
        }
        if matches!(
            body,
            RequestBody::ListAvailableChats | RequestBody::ListImportedChatDocuments { .. }
        ) && !self.listing_delay.is_zero()
        {
            tokio::time::sleep(self.listing_delay).await;
        }
        if matches!(
            body,
            RequestBody::CheckForUpdates | RequestBody::PrepareUpdate { .. }
        ) && !self.update_delay.is_zero()
        {
            tokio::time::sleep(self.update_delay).await;
        }
        self.handle_now(body)
    }

    fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }
}

fn kept(s: &State, drive: &str) -> ResponseBody {
    ResponseBody::KeepOffline {
        compress: s.compressed.contains(drive),
        paths: s
            .kept
            .iter()
            .filter(|(d, _)| d == drive)
            .map(|(_, path)| path.clone())
            .collect(),
        short_bytes: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(a: &FakeAgent, b: RequestBody) -> Result<ResponseBody, ErrorBody> {
        a.handle_now(b)
    }

    #[test]
    fn login_with_two_step_verification() {
        let a = FakeAgent::fresh().with_2fa();
        let mut ev = a.subscribe();
        run(
            &a,
            RequestBody::AuthRequestCode {
                phone: Secret::new("+1"),
            },
        )
        .unwrap();
        assert_eq!(ev.try_recv().unwrap(), Event::Auth(AuthInfo::CodeSent));
        let wrong = run(
            &a,
            RequestBody::AuthSubmitCode {
                code: Secret::new("00000"),
            },
        );
        assert!(wrong.unwrap_err().message.contains("CODE_INVALID"));
        let r = run(
            &a,
            RequestBody::AuthSubmitCode {
                code: Secret::new("12345"),
            },
        )
        .unwrap();
        assert!(matches!(
            r,
            ResponseBody::Auth(AuthInfo::PasswordRequired { .. })
        ));
        assert!(
            run(
                &a,
                RequestBody::AuthSubmitPassword {
                    password: Secret::new("wrong")
                }
            )
            .is_err()
        );
        assert_eq!(
            run(
                &a,
                RequestBody::AuthSubmitPassword {
                    password: Secret::new("ok")
                }
            )
            .unwrap(),
            ResponseBody::Auth(AuthInfo::LoggedIn)
        );
    }

    fn vault_remove(a: &FakeAgent, password: &str) -> Result<ResponseBody, ErrorBody> {
        run(
            a,
            RequestBody::RemovePassword {
                drive: "vault".into(),
                password: Secret::new(password),
            },
        )
    }

    #[test]
    fn removing_a_password_follows_the_contract() {
        use telefs_ipc::protocol::{NO_PASSWORD, PASSWORD_REMOVED};
        let a = FakeAgent::demo();
        let err = vault_remove(&a, "wrong").unwrap_err();
        assert_eq!(err.code, ErrorCode::Locked);

        let mut events = a.subscribe();
        assert_eq!(
            vault_remove(&a, "correct horse").unwrap(),
            ResponseBody::Ack
        );
        let Ok(Event::Drive(d)) = events.try_recv() else {
            panic!("no drive event")
        };
        assert!(d.encrypted && d.password_removed);
        assert_eq!((d.state, d.password_hint), (DriveState::Stopped, None));

        let vault = || "vault".to_owned();
        let password = || Secret::new("correct horse");
        let cases = [
            (
                RequestBody::RemovePassword {
                    drive: vault(),
                    password: password(),
                },
                NO_PASSWORD,
            ),
            (
                RequestBody::RemovePassword {
                    drive: "photos".into(),
                    password: password(),
                },
                NO_PASSWORD,
            ),
            (
                RequestBody::ChangePassword {
                    drive: vault(),
                    old: password(),
                    new: password(),
                    hint: None,
                },
                NO_PASSWORD,
            ),
            (
                RequestBody::SetRecovery {
                    drive: vault(),
                    password: password(),
                    change: RecoveryChange::NewKey,
                },
                NO_PASSWORD,
            ),
            (
                RequestBody::RecoverDrive {
                    drive: vault(),
                    key: None,
                    new: password(),
                },
                NO_PASSWORD,
            ),
            (
                RequestBody::SetEncryption {
                    drive: vault(),
                    enabled: true,
                    password: password(),
                    hint: None,
                },
                PASSWORD_REMOVED,
            ),
            (
                RequestBody::SetEncryption {
                    drive: vault(),
                    enabled: false,
                    password: Secret::new(""),
                    hint: None,
                },
                PASSWORD_REMOVED,
            ),
            (
                RequestBody::RemoveEncryptedFiles { drive: vault() },
                PASSWORD_REMOVED,
            ),
        ];
        for (request, message) in cases {
            let err = run(&a, request.clone()).unwrap_err();
            assert_eq!(
                (err.code, err.message.as_str()),
                (ErrorCode::Conflict, message),
                "{request:?}"
            );
        }
        assert_eq!(
            run(&a, RequestBody::GetRecovery { drive: vault() }).unwrap(),
            ResponseBody::Recovery {
                info: RecoveryInfo::default(),
                key: None
            }
        );
    }

    #[test]
    fn drives_follow_the_agent_rules() {
        let a = FakeAgent::demo();
        let mount = |id: &str| run(&a, RequestBody::Mount { drive: id.into() });
        assert_eq!(mount("vault").unwrap_err().code, ErrorCode::Locked);
        assert!(mount("archive").is_ok());
        assert_eq!(
            run(
                &a,
                RequestBody::RemoveDrive {
                    drive: "photos".into()
                }
            )
            .unwrap_err()
            .code,
            ErrorCode::Conflict
        );
        assert_eq!(
            run(
                &a,
                RequestBody::UnlockDrive {
                    drive: "vault".into(),
                    password: Secret::new("correct horse")
                }
            )
            .map(|r| matches!(r, ResponseBody::Drive(d) if d.state == DriveState::Stopped)),
            Ok(true)
        );
    }
}
