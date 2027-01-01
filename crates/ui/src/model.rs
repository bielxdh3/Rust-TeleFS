//! The view-model: every decision the window makes, without egui and without I/O.
//!
//! Inputs: user [`Action`]s, agent [`Incoming`] messages and the passage of time ([`Model::tick`]).
//! Outputs: IPC requests ([`Model::take_requests`]) and platform [`Effect`]s
//! ([`Model::take_effects`]). [`Controller`] ties a model to a [`Backend`].

use crate::backend::{Backend, Incoming, ReplyError, Tag};
use crate::forms::{self, AddDriveForm};
use crate::i18n::{Lang, tr};
use crate::settings::{AccentChoice, ThemeChoice, UiPrefs};
use crate::tf;
use crate::{
    format, phone,
    uploads::{OpenPack, UploadsState},
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::time::{Duration, Instant};
use telefs_core::crypto::hint_is_safe;
use telefs_ipc::protocol::SyncStatus;
use telefs_ipc::protocol::{
    AuthInfo, BACKUP_POSTPONED, ChatDocumentInfo, ChatImportOptions, ChatInfo, CodeDelivery,
    CodeVia, DriveId, DriveInfo, DriveState, ErrorCode, Event, FolderChannelInfo, ImportedChatInfo,
    MAX_SNAPSHOT_INTERVAL_SECS, MAX_TRASH_LISTED, MIN_SNAPSHOT_INTERVAL_SECS, NO_PASSWORD,
    PASSWORD_REMOVED, RecoveryChange, RecoveryInfo, RequestBody, ResponseBody, Secret,
    SnapshotInfo, StatusInfo, TransferInfo, TrashItem, UploadFileState, VERSIONS_PAGE, VersionItem,
    VersionSettings, WriteMode,
};
use telefs_ipc::protocol::{MAX_CLEARED_RANGES, line_stamp, uncleared};

mod versions;
pub use versions::{VersionList, VersionsView};

/// Official WinFsp download page (the driver TeleFS needs to show drives in Explorer).
pub const WINFSP_URL: &str = "https://winfsp.dev/rel/";
/// WinFsp source repository, linked from the licence notice as its licence requires.
pub const WINFSP_REPO_URL: &str = "https://github.com/winfsp/winfsp";
/// How long a toast stays up.
pub const TOAST_SUCCESS: Duration = Duration::from_millis(3_500);
pub const TOAST_ERROR: Duration = Duration::from_secs(7);
/// Log lines fetched for the diagnostics view.
pub const LOG_LINES: u32 = 200;
/// Safety-net refresh of drives and transfers (events normally keep them current).
pub const REFRESH_EVERY: Duration = Duration::from_secs(30);
/// How often Telegram is checked for an answer while no proxy is on.
pub const TELEGRAM_CHECK_EVERY: Duration = Duration::from_secs(60);
const UPLOAD_PROGRESS_EVERY: Duration = Duration::from_secs(1);
/// The open log asks again this often.
const LOGS_EVERY: Duration = Duration::from_secs(2);
/// The agent syncs mapped folders on its own and sends no event, so their page asks again.
const FOLDER_ROUTES_EVERY: Duration = Duration::from_secs(5);
const DELETE_UNLOCK_AFTER: Duration = Duration::from_secs(3);
const COPY_CONFIRMATION_DURATION: Duration = Duration::from_secs(2);
/// Delay preference writes until the interface-size slider has settled.
const ZOOM_SAVE_DELAY: Duration = Duration::from_millis(300);
/// A QR code that expired this long ago without a replacement offers a manual refresh.
pub const QR_GRACE_SECS: i64 = 5;
/// Waiting this long for the first QR code offers a manual retry.
pub const QR_WAIT: Duration = Duration::from_secs(10);
/// Toasts on screen at once; the oldest goes first.
pub const MAX_TOASTS: usize = 4;

/// Text that must never be printed (passwords, codes, phone numbers).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SecretText(pub String);

impl SecretText {
    /// Hand the value over and wipe the buffer.
    pub fn take(&mut self) -> Secret {
        Secret::new(std::mem::take(&mut self.0))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

impl fmt::Debug for SecretText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub enum Page {
    #[default]
    Drives,
    Uploads,
    Backup,
    Settings,
    About,
}

impl Page {
    pub const ALL: [Page; 5] = [
        Page::Drives,
        Page::Uploads,
        Page::Backup,
        Page::Settings,
        Page::About,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Page::Drives => "Drives",
            Page::Uploads => "Uploads",
            Page::Backup => "Sync & backup",
            Page::Settings => "Settings",
            Page::About => "Diagnostics",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Connection {
    Connecting,
    Online,
    Offline { reason: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LoginMethod {
    #[default]
    Qr,
    Phone,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoginForm {
    pub method: LoginMethod,
    pub phone: SecretText,
    pub code: SecretText,
    pub email: SecretText,
    pub password: SecretText,
    pub error: Option<String>,
    /// The normalised number the code was requested for (shown on the code step).
    pub code_sent_to: Option<SecretText>,
    /// How the code was sent, and when that answer arrived.
    pub code_delivery: Option<(CodeDelivery, Instant)>,
    qr_started: bool,
    qr_requested_at: Option<Instant>,
}

/// What the window shows as a whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Screen {
    /// First run: language and start-with-Windows, before anything else.
    Welcome,
    /// First connection attempt in progress.
    Connecting,
    /// The agent cannot be reached.
    Offline,
    /// Connected, login state not known yet.
    Loading,
    Login(LoginStep),
    Main,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginStep {
    Qr,
    Phone,
    Code,
    Password { hint: Option<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    pub id: u64,
    pub kind: ToastKind,
    pub text: String,
    pub until: Instant,
}

/// Something in flight; the matching buttons are disabled until it ends.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Busy {
    Login,
    AddDrive,
    Drive(DriveId),
    Snapshot(DriveId),
    AvailableChats,
    ImportedChats,
    FolderChannels(DriveId),
    SnapshotInterval(DriveId),
    ChatImport(i64),
    ChatRemoval(i64),
    ChatDocuments(i64),
    FolderRoute(DriveId),
    Restore(DriveId),
    Unverified(DriveId),
    Trash(DriveId),
    /// The versions list: reading it, or changing one of them.
    Versions(DriveId),
    VersionSettings(DriveId),
    Logs,
    LogsPoll,
    WriteMode,
    UpdateCheck,
    PrepareUpdate,
    Logout,
    Shutdown,
    Refresh,
}

impl Busy {
    fn keep_after_disconnect(&self) -> bool {
        matches!(
            self,
            Self::Login
                | Self::AddDrive
                | Self::Drive(_)
                | Self::Snapshot(_)
                | Self::SnapshotInterval(_)
                | Self::ChatImport(_)
                | Self::ChatRemoval(_)
                | Self::FolderRoute(_)
                | Self::Restore(_)
                | Self::UpdateCheck
                | Self::PrepareUpdate
                | Self::Logout
                | Self::Shutdown
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum WinFsp {
    #[default]
    Unknown,
    Installed {
        dir: String,
    },
    Missing,
}

/// Facts about this PC that the platform layer measures.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Environment {
    pub winfsp: WinFsp,
    pub free_letters: Vec<char>,
    pub autostart: bool,
    /// The Windows display language mapped to a supported one; the default interface language.
    pub system_lang: Lang,
    /// `telefs-agent.exe` sits next to the window and may be started by it.
    pub can_start_agent: bool,
    /// The physical memory of this PC, when Windows reports it. The RAM write buffer may be at
    /// most 20% of it, and at most 4 GiB.
    pub pc_memory_bytes: Option<u64>,
}

/// What the confirmation of a deletion says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteInfo {
    pub synced: bool,
    pub unsent: bool,
    pub linked_folders: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dialog {
    AddDrive(AddDriveForm),
    RemoveDrive {
        drive: DriveId,
        name: String,
    },
    DeleteDrive {
        drive: DriveId,
        name: String,
        typed: String,
        /// `None` until the agent has said what is at stake.
        info: Option<DeleteInfo>,
        /// When the confirm button unlocks.
        ready_at: Option<Instant>,
        error: Option<String>,
    },
    ClearCache {
        drive: DriveId,
        name: String,
    },
    KeepOffline {
        drive: DriveId,
        name: String,
        path: String,
    },
    WatchFolder {
        drive: DriveId,
        name: String,
        path: String,
        remove: bool,
        /// A folder is being watched now.
        watching: bool,
    },
    Trash {
        drive: DriveId,
        name: String,
        confirm_empty: bool,
    },
    Versions(VersionsView),
    DriveSettings {
        drive: DriveId,
        name: String,
        cache_gb: u32,
        size: forms::DriveSize,
        preview_gb: u32,
        read_cache: bool,
        cache_dir: String,
        unlimited: bool,
        retention: telefs_ipc::protocol::CacheRetention,
        /// The drive's own RAM buffer; `None` is automatic.
        write_buffer_mb: Option<u16>,
        remember_password: bool,
        error: Option<String>,
    },
    Unlock {
        drive: DriveId,
        password: SecretText,
        error: Option<String>,
    },
    EnableEncryption {
        drive: DriveId,
        password: SecretText,
        confirm: SecretText,
        /// Optional; a secret until it is checked, as it may hold the password by mistake.
        hint: SecretText,
        understood: bool,
        error: Option<String>,
    },
    DisableEncryption {
        drive: DriveId,
    },
    ChangePassword {
        drive: DriveId,
        old: SecretText,
        new: SecretText,
        confirm: SecretText,
        hint: SecretText,
        error: Option<String>,
    },
    RemovePassword {
        drive: DriveId,
        password: SecretText,
        error: Option<String>,
    },
    /// How the drive's password can be recovered; `info` is `None` while the agent is asked.
    Recovery {
        drive: DriveId,
        info: Option<RecoveryInfo>,
        /// The current password, which every set-up needs.
        password: SecretText,
        /// The warning before requiring both is on screen.
        ask_both: bool,
        error: Option<String>,
    },
    /// A new recovery key, shown this once: it stays until it was written down.
    RecoveryKey {
        drive: DriveId,
        key: Secret,
        written: bool,
    },
    /// "Forgot the password?"
    Recover {
        drive: DriveId,
        info: RecoveryInfo,
        key: SecretText,
        new: SecretText,
        confirm: SecretText,
        error: Option<String>,
    },
    Restore {
        drive: DriveId,
        name: String,
    },
    UnmountBeforeRestore {
        drive: DriveId,
        name: String,
        error: Option<String>,
    },
    FolderMapping {
        drive: DriveId,
        folder: String,
        chat_id: Option<i64>,
        error: Option<String>,
    },
    CancelAll {
        drive: Option<DriveId>,
        files: u64,
    },
    CancelUpload {
        drive: DriveId,
        node: u64,
        path: String,
        publication_id: [u8; 16],
    },
    Logout,
    StopAgent {
        pending_files: u64,
        pending_bytes: u64,
    },
    /// First close of the window: TeleFS keeps running in the notification area.
    CloseHint,
}

/// Entries of the notification-area menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayCommand {
    Show,
    OpenDrive(DriveId),
    Mount(DriveId),
    Unmount(DriveId),
    Unlock(DriveId),
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayEntry {
    pub label: String,
    pub command: TrayCommand,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Navigate(Page),
    GoBack,
    GoForward,
    OpenUploads(DriveId),
    CancelUpload {
        drive: DriveId,
        node: u64,
        path: String,
    },
    AskCancelUpload {
        drive: DriveId,
        node: u64,
        path: String,
        publication_id: [u8; 16],
    },
    ConfirmCancelUpload,
    CancelUploadExact {
        drive: DriveId,
        node: u64,
        path: String,
        publication_id: [u8; 16],
    },
    SetUploadPaused {
        drive: DriveId,
        node: u64,
        path: String,
        publication_id: [u8; 16],
        paused: bool,
    },
    DismissLostFiles(DriveId),
    ResumeAllUploads {
        drive: Option<DriveId>,
    },
    PauseAllUploads {
        drive: Option<DriveId>,
    },
    ResumePack {
        drive: DriveId,
        pack: u64,
    },
    /// Show one page of a package's files.
    OpenPack {
        drive: DriveId,
        pack: u64,
        offset: u64,
    },
    ClosePack,
    AskCancelAll {
        drive: Option<DriveId>,
        files: u64,
    },
    ConfirmCancelAll,
    Reconnect,
    StartAgent,
    // login
    SetLoginMethod(LoginMethod),
    SubmitPhone,
    SubmitCode,
    ResendCode,
    SubmitLoginEmail,
    SubmitPassword,
    RestartLogin,
    RefreshQr,
    // drives
    OpenAddDrive,
    ChooseMountFolder,
    MountFolderPicked(String),
    SubmitAddDrive,
    Mount(DriveId),
    Unmount(DriveId),
    OpenDrive(DriveId),
    AskRemove(DriveId),
    AskDelete(DriveId),
    ConfirmDelete,
    ConfirmRemove,
    AskClearCache(DriveId),
    ConfirmClearCache,
    OpenTrash(DriveId),
    RestoreTrash {
        drive: DriveId,
        id: u64,
    },
    AskEmptyTrash,
    OpenVersions(DriveId),
    SaveVersionSettings,
    AskVersion {
        id: u64,
        restore: bool,
    },
    CancelVersionAsk,
    ConfirmVersion,
    /// Show the page of versions starting here.
    VersionsPage(u64),
    SetShowVersionChange(bool),
    ShowKeepOffline(DriveId),
    ShowWatchFolder(DriveId),
    SubmitWatchFolder,
    StopWatchFolder,
    /// The switch: keep the file or folder downloaded, or stop doing so.
    SetCompressOffline(bool),
    SetKeepOffline {
        path: String,
        keep: bool,
    },
    ConfirmEmptyTrash,
    OpenDriveSettings(DriveId),
    SubmitDriveSettings,
    AskUnlock(DriveId),
    SubmitUnlock,
    AskEnableEncryption(DriveId),
    SubmitEnableEncryption,
    AskDisableEncryption(DriveId),
    ConfirmRemoveEncryptedFiles,
    ConfirmDisableEncryption,
    AskChangePassword(DriveId),
    SubmitChangePassword,
    AskRemovePassword(DriveId),
    SubmitRemovePassword,
    AskRecovery(DriveId),
    /// Requiring both asks first: the same action again sends it.
    SubmitRecovery(RecoveryChange),
    CopyRecoveryKey,
    AskRecover(DriveId),
    SubmitRecover,
    CloseDialog,
    // transfers
    LoadUnverified(DriveId),
    ResolveUnverified {
        drive: DriveId,
        path: String,
        keep: bool,
    },
    // backup
    RefreshSyncData,
    SetConversationFilter(String),
    SetImportChatSelected {
        chat_id: i64,
        selected: bool,
    },
    SelectAllFilteredChats,
    ClearSelectedChats,
    ImportSelectedChats,
    SetImportChoice(ImportChoice),
    ImportChat(i64),
    RemoveImportedChat(i64),
    LoadChatDocuments(i64),
    SetDriveSync {
        drive: DriveId,
        enabled: bool,
    },
    ForgetSyncDevice {
        drive: DriveId,
        device: String,
    },
    SetSnapshotInterval {
        drive: DriveId,
        interval_secs: u64,
        daily_at: Option<u16>,
    },
    SetFolderChannel {
        drive: DriveId,
        folder: String,
        chat_id: Option<i64>,
    },
    OpenFolderMapping {
        drive: DriveId,
        folder: Option<String>,
    },
    SnapshotNow(DriveId),
    AskRestore(DriveId),
    ConfirmUnmountForRestore,
    ConfirmRestore,
    // settings
    SetTheme(ThemeChoice),
    SetAccent(AccentChoice),
    SetZoom(f32),
    SetCloseToTray(bool),
    SetNotifyUploadFailures(bool),
    SetStartAgent(bool),
    /// Turn start-with-Windows on (an explicit yes) or off (an opt-out that is remembered).
    SetAutostart(bool),
    /// "Don't start with Windows": same as `SetAutostart(false)`.
    DeclineAutostart,
    SetLanguage(Lang),
    /// First-run screen done: remember it, and start with Windows unless the person opted out.
    FinishSetup,
    SetWriteMode(WriteMode),
    /// Keep this proxy and use it at once.
    SetProxy(telefs_ipc::proxy::ProxyForm),
    TestProxy(telefs_ipc::proxy::ProxyForm),
    /// Show the proxy settings, wherever the person is.
    OpenProxy,
    CloseProxy,
    SetSpeedLimits(telefs_ipc::speed::SpeedSettings),
    SetWriteBufferMb(u16),
    SetGroupSmallFiles(bool),
    SetVerifyUploads(bool),
    SetTrashFolder(bool),
    SetVersionsFolder(bool),
    CheckForUpdates,
    PrepareUpdate(String),
    AskLogout,
    ConfirmLogout,
    AskStopAgent,
    ConfirmStopAgent,
    LoadLogs,
    CopyLogs,
    ClearLogs,
    /// The person is reading or selecting older lines: the open log stays as it is.
    HoldLogs(bool),
    CheckWinFsp,
    GetWinFsp,
    OpenUrl(String),
    DismissToast(u64),
    /// Close the error box of a drive.
    DismissCardError(DriveId),
    // window and tray
    CloseRequested,
    ConfirmCloseHint,
    Tray(TrayCommand),
    Quit,
}

/// Work for the platform layer.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// This many uploads just gave up.
    NotifyUploadFailed(u64),
    OpenPath(String),
    OpenUrl(String),
    PickMountFolder,
    CopyText(String),
    /// [`Effect::CopyText`] of something `Debug` must not show.
    CopySecret(Secret),
    /// Empty the clipboard if it still holds what [`Effect::CopySecret`] put there.
    ClearSecretCopy,
    SetAutostart(bool),
    /// Remove every start-with-Windows mechanism, remember the opt-out and read the state again.
    DisableAutostart,
    /// Switch start-with-Windows on by default, unless an opt-out is stored.
    EnableAutostartByDefault,
    SaveSettings(UiPrefs),
    SaveGroupSmallFiles(bool),
    SaveVerifyUploads(bool),
    SaveTrashFolder(bool),
    SaveVersionsFolder(bool),
    StartAgent,
    /// Try to reach the agent now instead of waiting for the next retry.
    Reconnect,
    /// Measure [`Environment`] again (after installing WinFsp, plugging a disk...).
    CheckEnvironment,
    HideWindow,
    ShowWindow,
    Quit,
}

/// What a request in flight was for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pending {
    Status,
    SpeedLimits,
    SetSpeedLimits,
    DismissLostFiles,
    GetProxy,
    SetProxy,
    TestProxy,
    CheckTelegram,
    ListDrives,
    Transfers,
    UploadProgress,
    UploadPackFiles(DriveId),
    CancelUpload(DriveId, u64, [u8; 16]),
    SetUploadPaused(DriveId, u64, [u8; 16], bool),
    PauseAllUploads(Option<DriveId>),
    ResumeUploads,
    CancelAllUploads,
    AuthStatus,
    Login,
    CodeDelivery,
    StartQr,
    AddDrive,
    Mount(DriveId),
    Unmount(DriveId),
    UnmountForRestore(DriveId),
    Remove(DriveId),
    DeleteInfo(DriveId),
    Delete(DriveId),
    ClearCache(DriveId),
    SetStorage(DriveId, Box<telefs_ipc::protocol::DriveOptions>),
    WriteMode(WriteMode, u16),
    DriveWriteBuffer(DriveId, Option<u16>),
    RememberPassword(DriveId, bool),
    RenameDrive(DriveId),
    Unlock(DriveId),
    SetEncryption(DriveId, bool),
    ChangePassword(DriveId),
    RecoveryStatus(DriveId),
    SetRecovery(DriveId),
    /// Nothing waits for it: an unconfirmed key keeps being said so.
    KeyConfirmed,
    Recover(DriveId),
    ListUnverified(DriveId),
    Resolve(DriveId, String, bool),
    ListTrash(DriveId),
    VersionSettings(DriveId),
    SaveVersionSettings(DriveId, VersionSettings),
    ListVersions(DriveId, u64),
    /// True for a restore, false for a delete.
    ChangeVersion(DriveId, bool),
    /// With the text of the path field when this request adds a mark.
    KeepOffline(DriveId, Option<String>),
    /// The position the compression switch was moved to.
    CompressOffline(DriveId, bool),
    /// True when the request changes what is watched.
    WatchFolder(DriveId, bool),
    RestoreTrash(DriveId, u64),
    EmptyTrash(DriveId),
    Snapshot(DriveId),
    AvailableChats,
    ImportedChats,
    FolderChannels(DriveId),
    ImportChat(i64),
    RemoveImportedChat(i64),
    ChatDocuments(i64),
    SetDriveSync(DriveId, bool),
    ForgetSyncDevice(DriveId),
    SetSnapshotInterval(DriveId, u64),
    SetFolderChannel(DriveId),
    Restore(DriveId),
    RemovePassword(DriveId),
    Logs,
    LogsPoll,
    Logout,
    Shutdown,
    UpdateCheck,
    PrepareUpdate(String),
}

impl Pending {
    fn keep_after_disconnect(&self) -> bool {
        matches!(
            self,
            Self::Login
                | Self::AddDrive
                | Self::Mount(_)
                | Self::Unmount(_)
                | Self::UnmountForRestore(_)
                | Self::Remove(_)
                | Self::Delete(_)
                | Self::ClearCache(_)
                | Self::SetStorage(..)
                | Self::WriteMode(..)
                | Self::DriveWriteBuffer(..)
                | Self::RememberPassword(..)
                | Self::RenameDrive(_)
                | Self::Unlock(_)
                | Self::SetEncryption(_, _)
                | Self::ChangePassword(_)
                | Self::RemovePassword(_)
                | Self::SetRecovery(_)
                | Self::Recover(_)
                | Self::Resolve(_, _, _)
                | Self::Snapshot(_)
                | Self::ImportChat(_)
                | Self::RemoveImportedChat(_)
                | Self::SetSnapshotInterval(_, _)
                | Self::SetFolderChannel(_)
                | Self::Restore(_)
                | Self::UpdateCheck
                | Self::PrepareUpdate(_)
                | Self::Logout
                | Self::Shutdown
        )
    }
}

/// `now` (since 1970) written the way the agent's log starts its lines, so the two compare as
/// text.
fn log_stamp(now: Duration) -> String {
    let secs = now.as_secs() as i64;
    let (days, of_day) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // the civil date of a day number, with the year starting in March
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:06}Z",
        of_day / 3600,
        of_day / 60 % 60,
        of_day % 60,
        now.subsec_micros()
    )
}

/// How far back an import reaches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ImportPeriod {
    #[default]
    All,
    LastMonth,
    LastYear,
    FromDate,
}

/// What the person picked for the next import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportChoice {
    pub photos: bool,
    pub videos: bool,
    pub other: bool,
    pub period: ImportPeriod,
    /// Typed date, only for [`ImportPeriod::FromDate`].
    pub date: String,
}

impl Default for ImportChoice {
    fn default() -> Self {
        Self {
            photos: true,
            videos: true,
            other: true,
            period: ImportPeriod::All,
            date: String::new(),
        }
    }
}

impl ImportChoice {
    /// What to ask the agent for at `now` (unix seconds); `None` while it asks for nothing or
    /// the date cannot be read.
    pub fn options(&self, now: i64, lang: Lang) -> Option<ChatImportOptions> {
        const DAY: i64 = 86_400;
        let since = match self.period {
            ImportPeriod::All => None,
            ImportPeriod::LastMonth => Some(now - 30 * DAY),
            ImportPeriod::LastYear => Some(now - 365 * DAY),
            ImportPeriod::FromDate => Some(date_start(&self.date, lang)?),
        };
        (self.photos || self.videos || self.other).then_some(ChatImportOptions {
            photos: self.photos,
            videos: self.videos,
            other: self.other,
            since,
        })
    }
}

/// Midnight (UTC) of a typed date: `dd/mm/yyyy` in Portuguese, `yyyy-mm-dd` in English.
// shortcut: UTC midnight, not the PC's; use the local offset if a day's edge ever matters.
fn date_start(text: &str, lang: Lang) -> Option<i64> {
    let mut parts: Vec<&str> = text.trim().split(['/', '-']).collect();
    if lang == Lang::PtBr {
        parts.reverse();
    }
    let [year, month, day] = parts[..] else {
        return None;
    };
    if year.len() != 4 {
        return None;
    }
    let (y, m, d): (i64, i64, i64) = (year.parse().ok()?, month.parse().ok()?, day.parse().ok()?);
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = match m {
        4 | 6 | 9 | 11 => 30,
        2 => 28 + i64::from(leap),
        1..=12 => 31,
        _ => return None,
    };
    if !(1..=days).contains(&d) {
        return None;
    }
    // days since 1970-01-01, with the year starting in March so the leap day comes last
    let y = if m <= 2 { y - 1 } else { y };
    let of_year = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let since_era = y * 365 + y / 4 - y / 100 + y / 400 + of_year;
    Some((since_era - 719_468) * 86_400)
}

#[derive(Debug)]
pub struct Model {
    /// The agent's speed limits; `None` until it says, and with an agent that has none.
    pub speed: Option<telefs_ipc::speed::SpeedSettings>,
    speed_asked: bool,
    /// Experimental and opt-in: see [`Action::SetGroupSmallFiles`].
    pub group_small_files: bool,
    /// The saved proxy; `None` until the agent says, and with an agent that has none.
    pub proxy: Option<telefs_ipc::proxy::ProxyInfo>,
    proxy_asked: bool,
    pub proxy_test: Option<telefs_ipc::proxy::ProxyCheck>,
    /// The proxy card is shown in place of a screen before sign-in.
    pub proxy_panel: bool,
    /// There is internet, Telegram does not answer and no proxy is on.
    pub telegram_unreachable: bool,
    telegram_checked: Option<Instant>,
    /// Read every upload back before reporting it done.
    pub verify_uploads: bool,
    /// The recycle bin is also a folder in the drive.
    pub trash_folder: bool,
    /// The versions folder is also in the drive.
    pub versions_folder: bool,
    pub now: Instant,
    /// Wall clock in unix seconds (QR codes expire in wall time).
    pub unix_now: i64,
    pub connection: Connection,
    pub agent: Option<StatusInfo>,
    pub auth: Option<AuthInfo>,
    pub login: LoginForm,
    pub drives: Vec<DriveInfo>,
    pub transfers: BTreeMap<DriveId, TransferInfo>,
    /// Told by the agent for each mounted drive.
    /// Drives whose sync was just turned on and has not reported a check yet.
    pub sync_unchecked: BTreeSet<DriveId>,
    pub sync: BTreeMap<DriveId, SyncStatus>,
    pub uploads: UploadsState,
    pub page: Page,
    /// Screens visited before and after this one, for the mouse side buttons.
    back: Vec<Page>,
    forward: Vec<Page>,
    pub dialog: Option<Dialog>,
    /// What the agent last said can recover the drive whose password is being asked for.
    pub recovery_offer: Option<(DriveId, RecoveryInfo)>,
    pub toasts: Vec<Toast>,
    pub busy: BTreeSet<Busy>,
    /// Restores whose replies may have been lost with a connection; keep the outcome visible.
    pub restore_uncertain: BTreeSet<DriveId>,
    /// Last error of an action on a drive, shown on its card until the next action on it.
    pub card_errors: BTreeMap<DriveId, String>,
    /// Drives whose password removal got no answer: the next list read says how they are.
    removal_unanswered: BTreeSet<DriveId>,
    /// What the key still protects, shown by the dialog that was refused turning encryption off.
    pub encrypted_files_note: Option<String>,
    /// The card error that came from a backup, so a published one clears it and nothing else.
    backup_errors: BTreeMap<DriveId, String>,
    pub unverified: BTreeMap<DriveId, Vec<String>>,
    pub trash: BTreeMap<DriveId, Vec<TrashItem>>,
    /// Paths kept offline, as last answered by the agent.
    pub keep_offline: BTreeMap<DriveId, Vec<String>>,
    /// Drives whose offline copies are stored compressed.
    pub compress_offline: std::collections::BTreeSet<DriveId>,
    pub snapshots: BTreeMap<DriveId, SnapshotInfo>,
    pub available_chats: Vec<ChatInfo>,
    pub available_chats_error: Option<String>,
    pub imported_chats: Vec<ImportedChatInfo>,
    pub chat_documents: BTreeMap<i64, Vec<ChatDocumentInfo>>,
    /// Why the last file listing of an imported chat failed; shown under its card until the next try.
    pub chat_documents_error: BTreeMap<i64, String>,
    /// Chats whose listing shows only the newest files.
    pub chat_documents_truncated: BTreeSet<i64>,
    pub folder_channels: BTreeMap<DriveId, Vec<FolderChannelInfo>>,
    pub conversation_filter: String,
    pub selected_import_chats: BTreeSet<i64>,
    /// What the next import brings.
    pub import_choice: ImportChoice,
    pub logs: Vec<String>,
    pub update_info: Option<telefs_ipc::protocol::UpdateInfo>,
    pub update_error: Option<String>,
    /// Whether a folder is on a spinning disk; the window asks Windows, tests answer.
    pub on_hard_disk: fn(&str) -> bool,
    pub prefs: UiPrefs,
    pub env: Environment,
    /// The window may close for real (quit), instead of hiding in the tray.
    pub quitting: bool,
    /// The user confirmed a stop of the agent; the window X no longer waits for the agent.
    stop_asked: bool,
    window_visible: bool,
    pending: HashMap<Tag, Pending>,
    outbox: Vec<(Tag, RequestBody)>,
    effects: Vec<Effect>,
    next_tag: Tag,
    next_toast: u64,
    last_refresh: Instant,
    last_upload_refresh: Instant,
    last_logs_refresh: Instant,
    pub logs_held: bool,
    /// Cleared: the panel stays empty until "Refresh" or until the page is opened again.
    logs_emptied: bool,
    last_routes_refresh: Instant,
    zoom_save_at: Option<Instant>,
    log_copy_until: Option<Instant>,
    agent_start_tried: bool,
    start_error: Option<telefs_ipc::start_error::StartError>,
    available_chats_loaded: bool,
    imported_chats_loaded: bool,
}

/// A partly unmounted drive may still hold its letter, but nothing runs behind it: the window
/// must not treat it as a mounted, healthy drive.
fn as_shown(mut d: DriveInfo) -> DriveInfo {
    if d.partly_unmounted {
        d.state = DriveState::Error;
    }
    d
}

/// Whether anything of this drive is protected by a password: a removed one stays `encrypted`.
pub(crate) fn has_password(d: &DriveInfo) -> bool {
    d.encrypted && !d.password_removed
}

/// The agent's words in the window's language, including the sentences that carry a value.
/// The agent's refusal to turn encryption off; the dialog recognizes it by its start.
const ENCRYPTED_FILES: &str = "Files encrypted with this key: {}. Only this key can open them; delete them to turn encryption off.";

pub(crate) fn localized_message(message: &str) -> String {
    // The detail after these may itself be a sentence of the agent.
    for template in [
        "mount failed: {}",
        "catalog restore needs recovery before mounting: {}",
        "could not install the remote catalog: {}",
        "could not install the restored catalog (the current one is kept): {}",
        "could not delete the local files of the removed drive: {}",
        "could not delete the local files of the drive: {}",
        "another drive keeps folder files in this drive's channel; remove that drive from this PC first: {}",
        "could not save the speed limits: {}",
        "copy your files with the older TeleFS version, delete this folder, then delete the drive: {}",
        "Could not refresh imported chat {}",
        "cannot inspect the mount folder {}",
        "Watched folder: {}",
        "backup before a move failed: {}",
        "could not make {}",
        "cannot remove the old link in the mount folder {}",
    ] {
        if let Some(detail) = message.strip_prefix(template.trim_end_matches("{}")) {
            return crate::i18n::trf(template, &[localized_message(detail)]);
        }
    }
    for template in [
        "the mount point {} is a file, not a folder",
        "the mount point {} is a link to another place; choose an empty folder",
        "the mount folder {} is not empty; choose an empty folder",
        "Another drive on this PC, {}, was saved by a newer version of TeleFS, so it cannot be checked. Nothing was deleted; update TeleFS on this PC and try again.",
        ENCRYPTED_FILES,
    ] {
        if let Some((before, after)) = template.split_once("{}")
            && let Some(value) = message
                .strip_prefix(before)
                .and_then(|rest| rest.strip_suffix(after))
        {
            return crate::i18n::trf(template, &[value.to_owned()]);
        }
    }
    if let Some(detail) = message.strip_prefix("snapshot failed: ") {
        return tf!("Backup failed: {}", localized_message(detail));
    }
    if let Some(detail) = message.strip_prefix("QR login: ") {
        return tf!("QR sign-in failed: {}", detail);
    }
    if let Some(rest) = message.strip_prefix("remote snapshot head ")
        && let Some((head, path)) =
            rest.split_once(" changed; the local catalog was kept as a conflict copy at ")
    {
        return tf!(
            "Remote snapshot head {} changed; the local catalog was kept as a conflict copy at {}",
            head,
            path
        );
    }
    if let Some(count) =
        message.strip_suffix(" events were dropped because this client was too slow")
    {
        return tf!(
            "{} events were dropped because this client was too slow",
            count
        );
    }
    engine_message(message).unwrap_or_else(|| tr(message).into_owned())
}

/// The agent passes the drive engine's errors on as they are written for developers.
fn engine_message(message: &str) -> Option<String> {
    // The uploader files a failure of this PC under "storage" too: that one is not Telegram's.
    if let Some(detail) = message
        .strip_prefix("transient storage error: ")
        .or_else(|| message.strip_prefix("permanent storage error: "))
        && [
            "i/o error: ",
            "database error: ",
            "integrity check failed: ",
        ]
        .iter()
        .any(|local| detail.starts_with(local))
    {
        return engine_message(detail);
    }
    if let Some(detail) = message.strip_prefix("integrity check failed: ") {
        return Some(tf!(
            "The copy of this file on this PC is damaged: {}",
            detail
        ));
    }
    if message == "cache is full of unconfirmed data" {
        return Some(tr("The cache is full of files that are not uploaded yet. Let uploads finish, then try again.").into_owned());
    }
    if let Some(detail) = message.strip_prefix("i/o error: ") {
        // ERROR_DISK_FULL
        return Some(if detail.ends_with("(os error 112)") {
            tr("This PC's disk is full. Free some space and try again.").into_owned()
        } else {
            tf!(
                "TeleFS could not read or write a file on this PC: {}",
                detail
            )
        });
    }
    if let Some(detail) = message.strip_prefix("database error: ") {
        return Some(tf!(
            "TeleFS could not read or save the drive's file list: {}",
            detail
        ));
    }
    // Telegram's own wait is not a connection problem, and it says how long it is.
    if let Some(seconds) = message
        .strip_prefix("transient storage error: flood wait of ")
        .and_then(|rest| rest.split_once(" s: "))
        .and_then(|(seconds, _)| seconds.parse().ok())
    {
        return Some(tf!(
            "Telegram asked to wait {} before trying again.",
            crate::format::duration_secs(seconds)
        ));
    }
    if message.starts_with("transient storage error: ") {
        return Some(
            tr("Could not reach Telegram. Check the connection and try again.").into_owned(),
        );
    }
    message
        .strip_prefix("permanent storage error: ")
        .map(|detail| tf!("Telegram refused the operation: {}", detail))
}

impl Model {
    pub fn new(prefs: UiPrefs, env: Environment, now: Instant, unix_now: i64) -> Self {
        Self {
            group_small_files: false,
            verify_uploads: true,
            trash_folder: true,
            versions_folder: true,
            proxy: None,
            proxy_asked: false,
            proxy_test: None,
            proxy_panel: false,
            telegram_unreachable: false,
            telegram_checked: None,
            now,
            unix_now,
            speed: None,
            speed_asked: false,
            connection: Connection::Connecting,
            agent: None,
            auth: None,
            login: LoginForm::default(),
            drives: Vec::new(),
            transfers: BTreeMap::new(),
            sync_unchecked: BTreeSet::new(),
            sync: BTreeMap::new(),
            uploads: UploadsState::default(),
            page: Page::default(),
            back: Vec::new(),
            forward: Vec::new(),
            dialog: None,
            recovery_offer: None,
            toasts: Vec::new(),
            busy: BTreeSet::new(),
            restore_uncertain: BTreeSet::new(),
            card_errors: BTreeMap::new(),
            encrypted_files_note: None,
            removal_unanswered: BTreeSet::new(),
            backup_errors: BTreeMap::new(),
            unverified: BTreeMap::new(),
            trash: BTreeMap::new(),
            keep_offline: BTreeMap::new(),
            compress_offline: Default::default(),
            snapshots: BTreeMap::new(),
            available_chats: Vec::new(),
            available_chats_error: None,
            imported_chats: Vec::new(),
            chat_documents: BTreeMap::new(),
            chat_documents_error: BTreeMap::new(),
            chat_documents_truncated: BTreeSet::new(),
            folder_channels: BTreeMap::new(),
            conversation_filter: String::new(),
            selected_import_chats: BTreeSet::new(),
            import_choice: ImportChoice::default(),
            logs: Vec::new(),
            update_info: None,
            update_error: None,
            on_hard_disk: |_| false,
            prefs,
            env,
            quitting: false,
            stop_asked: false,
            window_visible: true,
            pending: HashMap::new(),
            outbox: Vec::new(),
            effects: Vec::new(),
            next_tag: 1,
            next_toast: 1,
            last_refresh: now,
            last_upload_refresh: now,
            last_logs_refresh: now,
            logs_held: false,
            logs_emptied: false,
            last_routes_refresh: now,
            zoom_save_at: None,
            log_copy_until: None,
            agent_start_tried: false,
            start_error: None,
            available_chats_loaded: false,
            imported_chats_loaded: false,
        }
    }

    pub fn take_requests(&mut self) -> Vec<(Tag, RequestBody)> {
        std::mem::take(&mut self.outbox)
    }

    pub fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }

    /// Close the desktop window for an installer update without stopping the background agent.
    pub fn quit_for_update(&mut self) {
        self.quitting = true;
        self.window_visible = false;
        self.dialog = None;
        self.effects.push(Effect::Quit);
    }

    /// The interface language: the saved choice, else the Windows display language.
    pub fn lang(&self) -> Lang {
        self.prefs.lang.unwrap_or(self.env.system_lang)
    }

    pub fn screen(&self) -> Screen {
        if !self.prefs.setup_done {
            return Screen::Welcome;
        }
        match &self.connection {
            Connection::Connecting => Screen::Connecting,
            Connection::Offline { .. } => Screen::Offline,
            Connection::Online => match &self.auth {
                None | Some(AuthInfo::Checking) => Screen::Loading,
                Some(AuthInfo::LoggedIn) => Screen::Main,
                Some(AuthInfo::CodeSent) => Screen::Login(LoginStep::Code),
                Some(AuthInfo::PasswordRequired { hint }) => {
                    Screen::Login(LoginStep::Password { hint: hint.clone() })
                }
                Some(AuthInfo::LoggedOut | AuthInfo::QrPending { .. }) => match self.login.method {
                    LoginMethod::Qr => Screen::Login(LoginStep::Qr),
                    LoginMethod::Phone => Screen::Login(LoginStep::Phone),
                },
            },
        }
    }

    pub fn testing_proxy(&self) -> bool {
        self.pending
            .values()
            .any(|pending| matches!(pending, Pending::TestProxy))
    }

    /// Ask now and then, while someone is looking and no proxy is on.
    fn check_telegram(&mut self) {
        let due = self
            .telegram_checked
            .is_none_or(|at| self.now.saturating_duration_since(at) >= TELEGRAM_CHECK_EVERY);
        if due
            && self.window_visible
            && self.connection == Connection::Online
            && self.proxy.as_ref().is_some_and(|proxy| !proxy.enabled)
            && !self
                .pending
                .values()
                .any(|pending| matches!(pending, Pending::CheckTelegram))
        {
            self.telegram_checked = Some(self.now);
            self.request(RequestBody::CheckTelegram, Pending::CheckTelegram);
        }
    }

    pub fn is_busy(&self, b: &Busy) -> bool {
        self.busy.contains(b)
    }

    /// What an import asked for now would bring, if the choice is complete.
    pub fn import_options(&self) -> Option<ChatImportOptions> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs() as i64);
        self.import_choice.options(now, crate::i18n::lang())
    }

    pub fn filtered_available_chats(&self) -> Vec<&ChatInfo> {
        let query = self.conversation_filter.trim().to_lowercase();
        self.available_chats
            .iter()
            .filter(|chat| {
                query.is_empty()
                    || chat.title.to_lowercase().contains(&query)
                    || chat_kind_name(chat.kind).contains(&query)
            })
            .collect()
    }

    /// `(mounted, configured)` drives from the live list.
    pub fn drive_counts(&self) -> (usize, usize) {
        let mounted = self
            .drives
            .iter()
            .filter(|d| d.state == DriveState::Mounted)
            .count();
        (mounted, self.drives.len())
    }

    pub fn drive(&self, id: &str) -> Option<&DriveInfo> {
        self.drives.iter().find(|d| d.id == id)
    }

    pub fn logged_in(&self) -> bool {
        matches!(self.auth, Some(AuthInfo::LoggedIn))
    }

    pub fn winfsp_missing(&self) -> bool {
        self.env.winfsp == WinFsp::Missing
    }

    /// Totals over every drive.
    pub fn total_transfers(&self) -> TransferInfo {
        let mut t = TransferInfo::default();
        for s in self.transfers.values() {
            t.staged += s.staged;
            t.queued += s.queued;
            t.uploading += s.uploading;
            t.failed += s.failed;
            t.unverified += s.unverified;
            t.paused += s.paused;
            t.pending_bytes += s.pending_bytes;
            t.failed_bytes += s.failed_bytes;
            t.confirmed_bytes += s.confirmed_bytes;
            t.retries += s.retries;
            t.obsolete_parts += s.obsolete_parts;
            t.cache_used += s.cache_used;
            t.cache_limit = t.cache_limit.saturating_add(s.cache_limit);
            t.cache_dirty_bytes += s.cache_dirty_bytes;
            t.ram_only_files += s.ram_only_files;
        }
        t
    }

    /// What Windows shows when a shutdown or sign-out would lose files.
    pub fn shutdown_block_reason(&self) -> Option<String> {
        // an agent that is gone holds nothing any more
        let files = self.total_transfers().ram_only_files;
        (matches!(self.connection, Connection::Online) && files > 0).then(|| {
            tf!(
                "{} files are only in memory. Wait for TeleFS to upload them.",
                files
            )
        })
    }

    /// Files not yet confirmed in Telegram, over every drive.
    pub fn pending_files(&self) -> u64 {
        let t = self.total_transfers();
        t.staged + t.queued + t.uploading
    }

    /// The QR login link and the seconds left before it expires, while one is shown.
    pub fn qr(&self) -> Option<(&str, i64)> {
        match &self.auth {
            Some(AuthInfo::QrPending { url, expires }) => {
                Some((url.expose(), (expires - self.unix_now).max(0)))
            }
            _ => None,
        }
    }

    /// The QR code expired a while ago and no new one came: offer a manual refresh.
    pub fn qr_stale(&self) -> bool {
        match &self.auth {
            Some(AuthInfo::QrPending { expires, .. }) => self.unix_now > expires + QR_GRACE_SECS,
            Some(AuthInfo::LoggedOut) => {
                self.login.error.is_some()
                    || self
                        .login
                        .qr_requested_at
                        .is_some_and(|at| self.now.saturating_duration_since(at) > QR_WAIT)
            }
            _ => false,
        }
    }

    pub fn tray_menu(&self) -> Vec<TrayEntry> {
        let entry = |label: String, command| TrayEntry { label, command };
        let mut out = vec![entry(tr("Open TeleFS").into_owned(), TrayCommand::Show)];
        if self.connection == Connection::Online && self.logged_in() {
            for d in &self.drives {
                match d.state {
                    DriveState::Mounted => {
                        if let Some(at) = &d.mounted_at {
                            out.push(entry(
                                tf!("Open {} ({})", at, d.name),
                                TrayCommand::OpenDrive(d.id.clone()),
                            ));
                        }
                        out.push(entry(
                            tf!("Unmount {}", d.name),
                            TrayCommand::Unmount(d.id.clone()),
                        ));
                    }
                    DriveState::Error if d.partly_unmounted => out.push(entry(
                        tf!("Unmount {}", d.name),
                        TrayCommand::Unmount(d.id.clone()),
                    )),
                    DriveState::Stopped | DriveState::Error => out.push(entry(
                        tf!("Mount {}", d.name),
                        TrayCommand::Mount(d.id.clone()),
                    )),
                    DriveState::Locked => out.push(entry(
                        tf!("Unlock {}\u{2026}", d.name),
                        TrayCommand::Unlock(d.id.clone()),
                    )),
                }
            }
        }
        out.push(entry(tr("Quit TeleFS").into_owned(), TrayCommand::Quit));
        out
    }

    pub fn tick(&mut self, now: Instant, unix_now: i64) {
        self.now = now;
        self.unix_now = unix_now;
        self.toasts.retain(|t| t.until > now);
        self.check_telegram();
        if self.log_copy_until.is_some_and(|until| until <= now) {
            self.log_copy_until = None;
        }
        if self.zoom_save_at.is_some_and(|deadline| now >= deadline) {
            self.save_prefs();
        }
        if self.connection == Connection::Online
            && self.logged_in()
            && now.saturating_duration_since(self.last_refresh) >= REFRESH_EVERY
        {
            self.last_refresh = now;
            self.refresh();
        }
        // No events come from a partly unmounted drive, yet its uploads may still be going on.
        if self.window_visible
            && self.connection == Connection::Online
            && self.logged_in()
            && self.drives.iter().any(|d| d.partly_unmounted)
            && now.saturating_duration_since(self.last_refresh) >= UPLOAD_PROGRESS_EVERY
        {
            self.last_refresh = now;
            self.refresh();
        }
        if self.window_visible
            && self.page == Page::Uploads
            && now.saturating_duration_since(self.last_upload_refresh) >= UPLOAD_PROGRESS_EVERY
        {
            self.last_upload_refresh = now;
            self.load_upload_progress();
        }
        if self.window_visible
            && self.page == Page::About
            && self.connection == Connection::Online
            && !self.logs_held
            && now.saturating_duration_since(self.last_logs_refresh) >= LOGS_EVERY
            && self.busy.insert(Busy::LogsPoll)
        {
            self.last_logs_refresh = now;
            self.request(
                RequestBody::Diagnostics {
                    max_lines: LOG_LINES,
                    cleared: self.prefs.logs_cleared.clone(),
                },
                Pending::LogsPoll,
            );
        }
        if self.window_visible
            && self.page == Page::Backup
            && self.connection == Connection::Online
            && now.saturating_duration_since(self.last_routes_refresh) >= FOLDER_ROUTES_EVERY
        {
            self.last_routes_refresh = now;
            self.poll_folder_routes();
        }
    }

    fn poll_folder_routes(&mut self) {
        if !self.logged_in() {
            return;
        }
        let mapped: Vec<_> = self
            .folder_channels
            .iter()
            .filter(|(_, routes)| !routes.is_empty())
            .map(|(drive, _)| drive.clone())
            .collect();
        for id in mapped {
            if self.busy.insert(Busy::FolderChannels(id.clone())) {
                self.request(
                    RequestBody::ListFolderChannels { drive: id.clone() },
                    Pending::FolderChannels(id),
                );
            }
        }
    }

    /// Why the agent last failed to start, if it said.
    pub fn start_error(&self) -> Option<&telefs_ipc::start_error::StartError> {
        self.start_error.as_ref()
    }

    pub fn handle(&mut self, msg: Incoming) {
        match msg {
            Incoming::AgentStartError(error) => self.start_error = error,
            Incoming::Connected => {
                self.connection = Connection::Online;
                self.start_error = None;
                self.pending
                    .retain(|_, pending| pending.keep_after_disconnect());
                self.busy.retain(Busy::keep_after_disconnect);
                self.agent_start_tried = false;
                self.login.qr_started = false;
                // another agent may answer now, older or newer
                self.proxy = None;
                self.proxy_asked = false;
                self.proxy_test = None;
                self.telegram_unreachable = false;
                self.telegram_checked = None;
                self.set_speed(None);
                self.speed_asked = false;
                self.last_refresh = self.now;
                self.request(RequestBody::Status, Pending::Status);
                self.request(RequestBody::ListDrives, Pending::ListDrives);
                self.request(RequestBody::Transfers { drive: None }, Pending::Transfers);
                self.load_upload_progress();
            }
            Incoming::Disconnected { reason } => {
                self.connection = Connection::Offline { reason };
                self.sync.clear();
                self.sync_unchecked.clear();
                let canceling: Vec<_> = self
                    .pending
                    .values()
                    .filter_map(|pending| match pending {
                        Pending::CancelUpload(drive, node, _) => Some((drive.clone(), *node)),
                        _ => None,
                    })
                    .collect();
                for key in canceling {
                    self.uploads.canceling.remove(&key);
                }
                self.uploads.pausing.clear();
                self.restore_uncertain
                    .extend(self.pending.values().filter_map(|pending| {
                        if let Pending::Restore(id) = pending {
                            Some(id.clone())
                        } else {
                            None
                        }
                    }));
                self.pending
                    .retain(|_, pending| pending.keep_after_disconnect());
                self.busy.retain(Busy::keep_after_disconnect);
                self.close_unlisted_trash();
                self.login.qr_started = false;
                self.login.qr_requested_at = None;
                let restore_dialog_is_pending = matches!(
                    &self.dialog,
                    Some(Dialog::Restore { drive, .. }) if self.restore_uncertain.contains(drive)
                );
                if !matches!(
                    self.dialog,
                    Some(Dialog::CloseHint | Dialog::RecoveryKey { .. })
                ) && !restore_dialog_is_pending
                {
                    self.dialog = None;
                }
                if !self.agent_start_tried && self.prefs.start_agent && self.env.can_start_agent {
                    self.agent_start_tried = true;
                    self.effects.push(Effect::StartAgent);
                }
            }
            Incoming::Reply { tag, result } => {
                // A reply nobody waits for belongs to a connection that is gone.
                if let Some(p) = self.pending.remove(&tag) {
                    self.on_reply(p, result);
                }
            }
            Incoming::Event(e) => match e {
                Event::BackupPublished { drive } => {
                    if let Some(error) = self.backup_errors.remove(&drive)
                        && self.card_errors.get(&drive) == Some(&error)
                    {
                        self.card_errors.remove(&drive);
                    }
                }
                Event::Auth(a) => self.set_auth(a),
                Event::Drive(d) => self.upsert(d),
                Event::Sync(status) => {
                    self.sync_unchecked.remove(&status.drive);
                    self.sync.insert(status.drive.clone(), status);
                }
                Event::Transfers(t) => {
                    self.note_failed_uploads(&t.drive, t.stats.failed);
                    self.transfers.insert(t.drive, t.stats);
                }
                Event::NoticeCleared { drive, message } => {
                    if self.card_errors.get(&drive) == Some(&localized_message(&message)) {
                        self.card_errors.remove(&drive);
                    }
                }
                Event::Notice { drive, message } => {
                    let of_backup =
                        message == BACKUP_POSTPONED || message.starts_with("snapshot failed: ");
                    let message = localized_message(&message);
                    let text = match drive.as_deref().and_then(|id| self.drive(id)) {
                        Some(d) => tf!("{}: {}", d.name, message),
                        None => message.clone(),
                    };
                    // said again while its box is still up: the toast was already shown
                    let repeated = drive
                        .as_ref()
                        .is_some_and(|id| self.card_errors.get(id) == Some(&message));
                    if let Some(id) = drive {
                        if of_backup {
                            self.backup_errors.insert(id.clone(), message.clone());
                        }
                        self.card_errors.insert(id, message);
                    }
                    if !repeated {
                        self.toast(ToastKind::Info, text);
                    }
                }
            },
        }
    }

    /// Record leaving the current screen for another one.
    fn visit(&mut self, page: Page) {
        if page != self.page {
            self.back.push(self.page);
            self.forward.clear();
        }
    }

    fn show_page(&mut self, p: Page) {
        self.page = p;
        if p == Page::About {
            self.logs_emptied = false;
        }
        if p == Page::Uploads {
            self.uploads.drive_filter = None;
            self.uploads.ensure_selection();
            self.last_upload_refresh = self.now;
            self.load_upload_progress();
        }
        if p == Page::Backup {
            self.last_routes_refresh = self.now;
            self.load_sync_data(false);
        }
    }

    pub fn act(&mut self, action: Action) {
        // A recovery key is shown this once: nothing takes it away before it is written down.
        let unwritten = matches!(
            self.dialog,
            Some(Dialog::RecoveryKey { written: false, .. })
        );
        match action {
            Action::CloseDialog | Action::CloseRequested if unwritten => {}
            Action::Tray(TrayCommand::Unlock(_) | TrayCommand::Quit) if unwritten => {
                self.act(Action::Tray(TrayCommand::Show));
            }
            Action::Navigate(p) => {
                self.visit(p);
                self.show_page(p);
            }
            Action::GoBack => {
                if let Some(p) = self.back.pop() {
                    self.forward.push(self.page);
                    self.show_page(p);
                }
            }
            Action::GoForward => {
                if let Some(p) = self.forward.pop() {
                    self.back.push(self.page);
                    self.show_page(p);
                }
            }
            Action::OpenUploads(drive) => {
                self.visit(Page::Uploads);
                self.page = Page::Uploads;
                self.uploads.drive_filter = Some(drive);
                self.uploads.ensure_selection();
                self.last_upload_refresh = self.now;
                self.load_upload_progress();
            }
            Action::CancelUpload { drive, node, path } => {
                let key = (drive.clone(), node);
                let publication_id = self
                    .uploads
                    .files
                    .get(&key)
                    .map_or([0; 16], |file| file.publication_id);
                let active = self.uploads.files.get(&key).is_some_and(|file| {
                    matches!(
                        file.state,
                        UploadFileState::Queued
                            | UploadFileState::Sending
                            | UploadFileState::Paused
                    )
                });
                if active && self.uploads.canceling.insert(key) {
                    self.request(
                        RequestBody::CancelUpload {
                            drive: drive.clone(),
                            path,
                        },
                        Pending::CancelUpload(drive, node, publication_id),
                    );
                }
            }
            Action::AskCancelUpload {
                drive,
                node,
                path,
                publication_id,
            } => {
                self.dialog = Some(Dialog::CancelUpload {
                    drive,
                    node,
                    path,
                    publication_id,
                });
            }
            Action::ConfirmCancelUpload => {
                if let Some(Dialog::CancelUpload {
                    drive,
                    node,
                    path,
                    publication_id,
                }) = self.dialog.clone()
                {
                    self.dialog = None;
                    self.act(Action::CancelUploadExact {
                        drive,
                        node,
                        path,
                        publication_id,
                    });
                }
            }
            Action::CancelUploadExact {
                drive,
                node,
                path,
                publication_id,
            } => {
                let key = (drive.clone(), node);
                let active = self.uploads.files.get(&key).is_some_and(|file| {
                    matches!(
                        file.state,
                        UploadFileState::Queued
                            | UploadFileState::Sending
                            | UploadFileState::Pausing
                            | UploadFileState::Paused
                    )
                });
                if active && self.uploads.canceling.insert(key) {
                    self.request(
                        RequestBody::CancelUploadExact {
                            drive: drive.clone(),
                            path,
                            node,
                            publication_id,
                        },
                        Pending::CancelUpload(drive, node, publication_id),
                    );
                }
            }
            Action::SetUploadPaused {
                drive,
                node,
                path,
                publication_id,
                paused,
            } => {
                let key = (drive.clone(), node);
                // a packaged file has no row of its own: it is in the open package
                let file = self.uploads.files.get(&key).or_else(|| {
                    let open = self.uploads.open_pack.as_ref()?;
                    let mut files = open.files.iter();
                    files.find(|file| open.drive == drive && file.node == node)
                });
                let can_change = file.is_some_and(|file| {
                    file.publication_id == publication_id
                        && if paused {
                            matches!(
                                file.state,
                                UploadFileState::Queued | UploadFileState::Sending
                            )
                        } else {
                            matches!(
                                file.state,
                                UploadFileState::Paused | UploadFileState::Failed
                            )
                        }
                });
                if can_change && self.uploads.pausing.insert(key) {
                    self.request(
                        RequestBody::SetUploadPaused {
                            drive: drive.clone(),
                            path,
                            node,
                            publication_id,
                            paused,
                        },
                        Pending::SetUploadPaused(drive, node, publication_id, paused),
                    );
                }
            }
            Action::ResumePack { drive, pack } => {
                self.request(
                    RequestBody::ResumeUploadPack { drive, pack },
                    Pending::ResumeUploads,
                );
            }
            Action::DismissLostFiles(drive) => {
                if let Some(d) = self.drives.iter_mut().find(|d| d.id == drive) {
                    *d.lost = Default::default();
                }
                self.request(
                    RequestBody::DismissLostFiles { drive },
                    Pending::DismissLostFiles,
                );
            }
            Action::ResumeAllUploads { drive } => {
                let shown = |id: &DriveId| drive.as_ref().is_none_or(|selected| selected == id);
                let has_paused =
                    self.uploads
                        .files
                        .iter()
                        .any(|((id, _), file)| shown(id) && file.state == UploadFileState::Paused)
                        || self.uploads.packs.iter().any(|(id, packs)| {
                            shown(id) && packs.iter().any(|pack| pack.paused > 0)
                        });
                if has_paused {
                    self.request(
                        RequestBody::ResumeAllUploads { drive },
                        Pending::ResumeUploads,
                    );
                }
            }
            Action::PauseAllUploads { drive } => {
                let shown = |id: &DriveId| drive.as_ref().is_none_or(|selected| selected == id);
                let has_active = self.uploads.files.iter().any(|((id, _), file)| {
                    shown(id)
                        && matches!(
                            file.state,
                            UploadFileState::Queued | UploadFileState::Sending
                        )
                }) || self
                    .uploads
                    .packs
                    .iter()
                    .any(|(id, packs)| shown(id) && packs.iter().any(|pack| pack.sending > 0));
                if has_active {
                    self.request(
                        RequestBody::PauseAllUploads {
                            drive: drive.clone(),
                        },
                        Pending::PauseAllUploads(drive),
                    );
                }
            }
            Action::OpenPack {
                drive,
                pack,
                offset,
            } => {
                self.uploads.open_pack = Some(OpenPack {
                    drive,
                    pack,
                    offset,
                    ..OpenPack::default()
                });
                self.load_pack_files();
            }
            Action::ClosePack => self.uploads.open_pack = None,
            Action::AskCancelAll { drive, files } => {
                self.dialog = Some(Dialog::CancelAll { drive, files });
            }
            Action::ConfirmCancelAll => {
                if let Some(Dialog::CancelAll { drive, .. }) = &self.dialog {
                    let drive = drive.clone();
                    self.dialog = None;
                    self.request(
                        RequestBody::CancelAllUploads { drive },
                        Pending::CancelAllUploads,
                    );
                }
            }
            Action::Reconnect => {
                if matches!(self.connection, Connection::Offline { .. }) {
                    self.connection = Connection::Connecting;
                }
                self.effects.push(Effect::Reconnect);
            }
            Action::StartAgent => {
                self.agent_start_tried = true;
                self.effects.push(Effect::StartAgent);
            }
            Action::SetLoginMethod(m) => {
                self.login.method = m;
                self.login.error = None;
                match m {
                    LoginMethod::Phone => {
                        self.login.qr_started = false;
                        self.login.qr_requested_at = None;
                    }
                    LoginMethod::Qr => self.maybe_start_qr(),
                }
            }
            Action::SubmitPhone => self.submit_phone(),
            Action::SubmitCode => {
                if self.is_busy(&Busy::Login) {
                    return;
                }
                let code = forms::clean_code(&self.login.code.0);
                self.login.code.clear();
                if code.is_empty() {
                    self.login.error = Some(tr("Enter the code Telegram sent you.").into_owned());
                    return;
                }
                self.login.error = None;
                self.busy.insert(Busy::Login);
                let code = Secret::new(code);
                let confirming_email = self
                    .login
                    .code_delivery
                    .is_some_and(|(d, _)| d.via == CodeVia::EmailSetupSent);
                self.request(
                    if confirming_email {
                        RequestBody::AuthConfirmLoginEmail { code }
                    } else {
                        RequestBody::AuthSubmitCode { code }
                    },
                    Pending::Login,
                );
            }
            Action::ResendCode => {
                if self.is_busy(&Busy::Login) || self.resend_wait_secs() != Some(0) {
                    return;
                }
                self.login.error = None;
                self.busy.insert(Busy::Login);
                self.request(RequestBody::AuthResendCode, Pending::Login);
            }
            Action::SubmitLoginEmail => {
                if self.is_busy(&Busy::Login) {
                    return;
                }
                let email = self.login.email.0.trim().to_owned();
                let valid = email
                    .split_once('@')
                    .is_some_and(|(name, host)| !name.is_empty() && host.contains('.'));
                if !valid || email.len() > 254 {
                    self.login.error = Some(tr("Enter a valid e-mail address.").into_owned());
                    return;
                }
                self.login.error = None;
                self.busy.insert(Busy::Login);
                self.request(
                    RequestBody::AuthLoginEmail {
                        email: Secret::new(email),
                    },
                    Pending::Login,
                );
            }
            Action::SubmitPassword => {
                if self.is_busy(&Busy::Login) {
                    return;
                }
                if self.login.password.is_empty() {
                    self.login.error =
                        Some(tr("Enter your two-step verification password.").into_owned());
                    return;
                }
                self.login.error = None;
                self.busy.insert(Busy::Login);
                let password = self.login.password.take();
                self.request(RequestBody::AuthSubmitPassword { password }, Pending::Login);
            }
            Action::RestartLogin => {
                let method = LoginMethod::Qr;
                self.login = LoginForm {
                    method,
                    ..LoginForm::default()
                };
                self.busy.remove(&Busy::Login);
                // The agent keeps its own step until it hears from us; start over locally.
                self.auth = Some(AuthInfo::LoggedOut);
                self.maybe_start_qr();
            }
            Action::RefreshQr => {
                self.login.error = None;
                self.start_qr();
            }
            Action::OpenAddDrive => {
                self.dialog = Some(Dialog::AddDrive(AddDriveForm::new(&self.env.free_letters)));
            }
            Action::ChooseMountFolder => self.effects.push(Effect::PickMountFolder),
            Action::MountFolderPicked(path) => {
                if let Some(Dialog::AddDrive(form)) = &mut self.dialog {
                    match forms::prepare_picked_mount_folder(
                        std::path::Path::new(&path),
                        &form.name,
                    ) {
                        Ok(picked) => {
                            form.mount_folder_to_create =
                                picked.create_on_submit.then(|| picked.path.clone());
                            form.target = forms::MountTarget::Folder(
                                picked.path.to_string_lossy().into_owned(),
                            );
                            form.error = None;
                        }
                        Err(_) => {
                            form.error = Some(
                                tr("Could not prepare an empty mount folder here.").into_owned(),
                            );
                        }
                    }
                }
            }
            Action::SubmitAddDrive => self.submit_add_drive(),
            Action::Mount(id) => {
                // offered by the removal's dialog: what it complained of is being fixed
                if let Some(Dialog::RemovePassword { drive, error, .. }) = &mut self.dialog
                    && *drive == id
                {
                    *error = None;
                }
                self.drive_request(
                    &id,
                    RequestBody::Mount { drive: id.clone() },
                    Pending::Mount(id.clone()),
                );
            }
            Action::Unmount(id) => self.drive_request(
                &id,
                RequestBody::Unmount { drive: id.clone() },
                Pending::Unmount(id.clone()),
            ),
            Action::ConfirmUnmountForRestore => {
                if let Some(Dialog::UnmountBeforeRestore { drive, .. }) = &self.dialog {
                    let id = drive.clone();
                    self.drive_request(
                        &id,
                        RequestBody::Unmount { drive: id.clone() },
                        Pending::UnmountForRestore(id.clone()),
                    );
                }
            }
            Action::OpenDrive(id) => match self.drive(&id) {
                // the letter is there while mounted, and while an unmount has not finished
                Some(DriveInfo {
                    mounted_at: Some(at),
                    ..
                }) => {
                    let path = format!("{}\\", at.trim_end_matches(['\\', '/']));
                    self.effects.push(Effect::OpenPath(path));
                }
                Some(d) => {
                    let text = tf!("Mount {} before opening it.", d.name);
                    self.toast(ToastKind::Error, text);
                }
                None => {}
            },
            Action::AskRemove(id) => {
                if let Some(name) = self.stopped_drive_name(&id, "removing it") {
                    // Removing forgets this PC's half of a required pair: asked, to warn first.
                    if self.drive(&id).is_some_and(has_password) {
                        self.recovery_offer = None;
                        self.request(
                            RequestBody::RecoveryHeld { drive: id.clone() },
                            Pending::RecoveryStatus(id.clone()),
                        );
                    }
                    self.dialog = Some(Dialog::RemoveDrive { drive: id, name });
                }
            }
            Action::ConfirmRemove => {
                if let Some(Dialog::RemoveDrive { drive, .. }) = &self.dialog {
                    let id = drive.clone();
                    self.drive_request(
                        &id,
                        RequestBody::RemoveDrive { drive: id.clone() },
                        Pending::Remove(id.clone()),
                    );
                }
            }
            Action::AskDelete(id) => {
                if let Some(name) = self.stopped_drive_name(&id, "deleting it") {
                    self.dialog = Some(Dialog::DeleteDrive {
                        drive: id.clone(),
                        name,
                        typed: String::new(),
                        info: None,
                        ready_at: None,
                        error: None,
                    });
                    self.request(
                        RequestBody::DeleteDriveInfo { drive: id.clone() },
                        Pending::DeleteInfo(id),
                    );
                }
            }
            Action::ConfirmDelete => {
                let unlocked = self.delete_wait() == Some(0);
                if let Some(Dialog::DeleteDrive {
                    drive, name, typed, ..
                }) = &self.dialog
                    && unlocked
                    && typed.trim() == name.trim()
                {
                    let (id, name) = (drive.clone(), typed.clone());
                    self.drive_request(
                        &id,
                        RequestBody::DeleteDrive {
                            drive: id.clone(),
                            name,
                        },
                        Pending::Delete(id.clone()),
                    );
                }
            }
            Action::AskClearCache(id) => match self.drive(&id) {
                Some(d) if d.state == DriveState::Mounted => {
                    let name = d.name.clone();
                    self.dialog = Some(Dialog::ClearCache { drive: id, name });
                }
                Some(d) => {
                    let text = tf!("Mount {} before clearing its cache.", d.name);
                    self.toast(ToastKind::Error, text);
                }
                None => {}
            },
            Action::ConfirmClearCache => {
                if let Some(Dialog::ClearCache { drive, .. }) = &self.dialog {
                    let id = drive.clone();
                    self.drive_request(
                        &id,
                        RequestBody::ClearCache { drive: id.clone() },
                        Pending::ClearCache(id.clone()),
                    );
                }
            }
            Action::OpenDriveSettings(id) => {
                if let Some(d) = self.drive(&id) {
                    let gb = (d.options.cache_limit / forms::GB).clamp(
                        u64::from(*forms::CACHE_GB_RANGE.start()),
                        u64::from(*forms::CACHE_GB_RANGE.end()),
                    ) as u32;
                    self.dialog = Some(Dialog::DriveSettings {
                        drive: id,
                        name: d.name.clone(),
                        cache_gb: gb,
                        size: forms::DriveSize::from_bytes(d.options.size_bytes),
                        preview_gb: (d.options.preview_limit / forms::GB) as u32,
                        read_cache: d.options.read_cache,
                        cache_dir: d.options.cache_dir.clone().unwrap_or_default(),
                        unlimited: d.options.cache_unlimited,
                        retention: d.options.cache_retention,
                        write_buffer_mb: d.options.write_buffer_mb,
                        remember_password: d.options.remember_password,
                        error: None,
                    });
                }
            }
            Action::SubmitDriveSettings => {
                if let Some(Dialog::DriveSettings {
                    drive,
                    name,
                    cache_gb,
                    size,
                    preview_gb,
                    read_cache,
                    cache_dir,
                    unlimited,
                    retention,
                    write_buffer_mb,
                    remember_password,
                    error,
                }) = &mut self.dialog
                {
                    let name = name.trim().to_owned();
                    if name.is_empty() {
                        *error = Some(crate::i18n::tr("Give the drive a name.").into_owned());
                        return;
                    }
                    if name.len() > forms::MAX_NAME {
                        *error = Some(tf!(
                            "The name can use at most {} UTF-8 bytes.",
                            forms::MAX_NAME
                        ));
                        return;
                    }
                    if !forms::CACHE_GB_RANGE.contains(cache_gb) {
                        *error = Some(tf!(
                            "The local cache must be between {} and {} GB.",
                            forms::CACHE_GB_RANGE.start(),
                            forms::CACHE_GB_RANGE.end()
                        ));
                        return;
                    }
                    let size_bytes = match size.bytes() {
                        Ok(bytes) => bytes,
                        Err(message) => {
                            *error = Some(message);
                            return;
                        }
                    };
                    let cache_dir = match forms::cache_dir(cache_dir) {
                        Ok(path) => path,
                        Err(message) => {
                            *error = Some(message);
                            return;
                        }
                    };
                    *error = None;
                    let preview_limit =
                        u64::from((*preview_gb).min(forms::MAX_PREVIEW_GB)) * forms::GB;
                    let (id, unlimited, retention) = (drive.clone(), *unlimited, *retention);
                    let (limit, enabled) = (u64::from(*cache_gb) * forms::GB, *read_cache);
                    let write_buffer_mb = *write_buffer_mb;
                    let remember = *remember_password;
                    let Some((old_name, mut options, removed)) = self
                        .drive(&id)
                        .map(|d| (d.name.clone(), d.options.clone(), d.password_removed))
                    else {
                        return;
                    };
                    if name != old_name && !self.is_busy(&Busy::Drive(id.clone())) {
                        self.request(
                            RequestBody::RenameDrive {
                                drive: id.clone(),
                                name,
                            },
                            Pending::RenameDrive(id.clone()),
                        );
                    }
                    options.cache_limit = limit;
                    options.read_cache = enabled;
                    options.cache_dir = cache_dir.clone();
                    options.cache_unlimited = unlimited;
                    options.cache_retention = retention;
                    options.size_bytes = size_bytes;
                    options.preview_limit = preview_limit;
                    if write_buffer_mb != options.write_buffer_mb
                        && !self.is_busy(&Busy::Drive(id.clone()))
                    {
                        self.request(
                            RequestBody::SetDriveWriteBuffer {
                                drive: id.clone(),
                                write_buffer_mb,
                            },
                            Pending::DriveWriteBuffer(id.clone(), write_buffer_mb),
                        );
                    }
                    // the checkbox is gone with the password, what was ticked in it too
                    if !removed
                        && remember != options.remember_password
                        && !self.is_busy(&Busy::Drive(id.clone()))
                    {
                        self.request(
                            RequestBody::SetRememberPassword {
                                drive: id.clone(),
                                remember,
                            },
                            Pending::RememberPassword(id.clone(), remember),
                        );
                    }
                    self.drive_request(
                        &id,
                        RequestBody::SetStorageOptions {
                            drive: id.clone(),
                            cache_limit: limit,
                            read_cache: enabled,
                            cache_dir,
                            cache_unlimited: unlimited,
                            cache_retention: retention,
                            size_bytes: Some(size_bytes),
                            preview_limit: Some(preview_limit),
                        },
                        Pending::SetStorage(id.clone(), Box::new(options)),
                    );
                }
            }
            Action::AskUnlock(id) => {
                if self.drive(&id).is_some_and(|d| !d.password_removed) {
                    self.dialog = Some(Dialog::Unlock {
                        drive: id.clone(),
                        password: SecretText::default(),
                        error: None,
                    });
                    self.recovery_offer = None;
                    self.ask_recovery(id);
                }
            }
            Action::AskRecovery(id) => {
                if self.drive(&id).is_some_and(|d| !d.password_removed) {
                    self.dialog = Some(Dialog::Recovery {
                        drive: id.clone(),
                        info: None,
                        password: SecretText::default(),
                        ask_both: false,
                        error: None,
                    });
                    self.ask_recovery(id);
                }
            }
            Action::SubmitRecovery(change) => {
                if let Some(Dialog::Recovery {
                    drive,
                    password,
                    ask_both,
                    error,
                    ..
                }) = &mut self.dialog
                {
                    *error = None;
                    if change == RecoveryChange::RequireBoth(true) && !*ask_both {
                        *ask_both = true;
                        return;
                    }
                    if password.is_empty() {
                        *error = Some(tr("Enter the current password.").into_owned());
                        return;
                    }
                    *ask_both = false;
                    let (id, password) = (drive.clone(), password.take());
                    self.drive_request(
                        &id,
                        RequestBody::SetRecovery {
                            drive: id.clone(),
                            password,
                            change,
                        },
                        Pending::SetRecovery(id.clone()),
                    );
                }
            }
            Action::CopyRecoveryKey => {
                if let Some(Dialog::RecoveryKey { key, .. }) = &self.dialog {
                    self.effects.push(Effect::CopySecret(key.clone()));
                }
            }
            Action::AskRecover(id) => {
                if let Some(info) = self.offered_recovery(&id) {
                    self.dialog = Some(Dialog::Recover {
                        drive: id,
                        info,
                        key: SecretText::default(),
                        new: SecretText::default(),
                        confirm: SecretText::default(),
                        error: None,
                    });
                }
            }
            Action::SubmitRecover => {
                if let Some(Dialog::Recover {
                    drive,
                    info,
                    key,
                    new,
                    confirm,
                    error,
                }) = &mut self.dialog
                {
                    // a trusted PC needs no key, unless both are required
                    let typed = key.0.trim();
                    if typed.is_empty() && info.key && (info.both || !info.this_pc) {
                        *error = Some(tr("Enter the recovery key.").into_owned());
                        return;
                    }
                    if let Err(e) = forms::check_new_password(&new.0, &confirm.0) {
                        *error = Some(e);
                        return;
                    }
                    *error = None;
                    confirm.clear();
                    // the typed key stays in its field: a refused one is corrected, not retyped
                    let key = (!typed.is_empty()).then(|| Secret::new(typed));
                    let (id, new) = (drive.clone(), new.take());
                    self.drive_request(
                        &id,
                        RequestBody::RecoverDrive {
                            drive: id.clone(),
                            key,
                            new,
                        },
                        Pending::Recover(id.clone()),
                    );
                }
            }
            Action::SubmitUnlock => {
                if let Some(Dialog::Unlock {
                    drive,
                    password,
                    error,
                }) = &mut self.dialog
                {
                    if password.is_empty() {
                        *error = Some(tr("Enter the drive's password.").into_owned());
                        return;
                    }
                    *error = None;
                    let (id, password) = (drive.clone(), password.take());
                    self.drive_request(
                        &id,
                        RequestBody::UnlockDrive {
                            drive: id.clone(),
                            password,
                        },
                        Pending::Unlock(id.clone()),
                    );
                }
            }
            Action::AskEnableEncryption(id) => {
                if self.drive(&id).is_some_and(|d| !d.password_removed) {
                    self.dialog = Some(Dialog::EnableEncryption {
                        drive: id,
                        password: SecretText::default(),
                        confirm: SecretText::default(),
                        hint: SecretText::default(),
                        understood: false,
                        error: None,
                    });
                    self.recovery_offer = None;
                }
            }
            Action::SubmitEnableEncryption => {
                if let Some(Dialog::EnableEncryption {
                    drive,
                    password,
                    confirm,
                    hint,
                    understood,
                    error,
                }) = &mut self.dialog
                {
                    if let Err(e) = forms::check_new_password(&password.0, &confirm.0) {
                        *error = Some(e);
                        return;
                    }
                    if !hint_is_safe(&password.0, hint.0.trim()) {
                        *error = Some(tr(HINT_REVEALS).into_owned());
                        return;
                    }
                    if !*understood {
                        *error = Some(
                            tr("If you forget this password, encrypted files cannot be recovered. Tick the box to confirm.")
                                .into_owned(),
                        );
                        return;
                    }
                    *error = None;
                    confirm.clear();
                    let (id, password) = (drive.clone(), password.take());
                    let hint = chosen_hint(hint);
                    self.drive_request(
                        &id,
                        RequestBody::SetEncryption {
                            drive: id.clone(),
                            enabled: true,
                            password,
                            hint,
                        },
                        Pending::SetEncryption(id.clone(), true),
                    );
                }
            }
            Action::AskDisableEncryption(id) => {
                if self.drive(&id).is_some_and(|d| !d.password_removed) {
                    self.encrypted_files_note = None;
                    self.dialog = Some(Dialog::DisableEncryption { drive: id });
                }
            }
            Action::ConfirmRemoveEncryptedFiles => {
                if let Some(Dialog::DisableEncryption { drive }) = &self.dialog {
                    let id = drive.clone();
                    self.drive_request(
                        &id,
                        RequestBody::RemoveEncryptedFiles { drive: id.clone() },
                        Pending::SetEncryption(id.clone(), false),
                    );
                }
            }
            Action::ConfirmDisableEncryption => {
                if let Some(Dialog::DisableEncryption { drive }) = &self.dialog {
                    let id = drive.clone();
                    self.drive_request(
                        &id,
                        RequestBody::SetEncryption {
                            drive: id.clone(),
                            enabled: false,
                            password: Secret::new(""),
                            hint: None,
                        },
                        Pending::SetEncryption(id.clone(), false),
                    );
                }
            }
            Action::AskChangePassword(id) => {
                if self.drive(&id).is_some_and(|d| !d.password_removed) {
                    self.dialog = Some(Dialog::ChangePassword {
                        drive: id,
                        old: SecretText::default(),
                        new: SecretText::default(),
                        confirm: SecretText::default(),
                        hint: SecretText::default(),
                        error: None,
                    });
                }
            }
            Action::SubmitChangePassword => {
                if let Some(Dialog::ChangePassword {
                    drive,
                    old,
                    new,
                    confirm,
                    hint,
                    error,
                }) = &mut self.dialog
                {
                    if old.is_empty() {
                        *error = Some(tr("Enter the current password.").into_owned());
                        return;
                    }
                    if let Err(e) = forms::check_new_password(&new.0, &confirm.0) {
                        *error = Some(e);
                        return;
                    }
                    let typed = hint.0.trim();
                    if !hint_is_safe(&new.0, typed) || !hint_is_safe(&old.0, typed) {
                        *error = Some(tr(HINT_REVEALS).into_owned());
                        return;
                    }
                    *error = None;
                    confirm.clear();
                    let hint = chosen_hint(hint);
                    let (id, old, new) = (drive.clone(), old.take(), new.take());
                    self.drive_request(
                        &id,
                        RequestBody::ChangePassword {
                            drive: id.clone(),
                            old,
                            new,
                            hint,
                        },
                        Pending::ChangePassword(id.clone()),
                    );
                }
            }
            Action::AskRemovePassword(id) => {
                let removable = |d: &DriveInfo| has_password(d) && d.state == DriveState::Mounted;
                if self.drive(&id).is_some_and(removable) {
                    self.dialog = Some(Dialog::RemovePassword {
                        drive: id,
                        password: SecretText::default(),
                        error: None,
                    });
                }
            }
            Action::SubmitRemovePassword => {
                // an emptied field must not answer a second press with "enter the password"
                if self.dialog_busy() {
                    return;
                }
                if let Some(Dialog::RemovePassword {
                    drive,
                    password,
                    error,
                }) = &mut self.dialog
                {
                    if password.is_empty() {
                        *error = Some(tr("Enter the current password.").into_owned());
                        return;
                    }
                    *error = None;
                    let (id, password) = (drive.clone(), password.take());
                    self.drive_request(
                        &id,
                        RequestBody::RemovePassword {
                            drive: id.clone(),
                            password,
                        },
                        Pending::RemovePassword(id.clone()),
                    );
                }
            }
            Action::CloseDialog => {
                // A dialog with a request in flight stays until the answer arrives.
                if !self.dialog_busy() {
                    // The key was written down: say so, and take a copy off the clipboard.
                    if let Some(Dialog::RecoveryKey { drive, .. }) = &self.dialog {
                        let drive = drive.clone();
                        self.effects.push(Effect::ClearSecretCopy);
                        self.request(
                            RequestBody::ConfirmRecoveryKey { drive },
                            Pending::KeyConfirmed,
                        );
                    }
                    self.dialog = None;
                }
            }
            Action::OpenTrash(id) => {
                if let Some(name) = self.drive(&id).map(|d| d.name.clone()) {
                    // an earlier listing may be out of date
                    self.trash.remove(&id);
                    self.dialog = Some(Dialog::Trash {
                        drive: id.clone(),
                        name,
                        confirm_empty: false,
                    });
                    self.busy.insert(Busy::Trash(id.clone()));
                    self.request(
                        RequestBody::ListTrash { drive: id.clone() },
                        Pending::ListTrash(id),
                    );
                }
            }
            Action::RestoreTrash { drive, id } => {
                if self.busy.insert(Busy::Trash(drive.clone())) {
                    self.request(
                        RequestBody::RestoreTrash {
                            drive: drive.clone(),
                            id,
                        },
                        Pending::RestoreTrash(drive, id),
                    );
                }
            }
            Action::ShowKeepOffline(id) => {
                if let Some(d) = self.drive(&id) {
                    let name = d.name.clone();
                    self.dialog = Some(Dialog::KeepOffline {
                        drive: id.clone(),
                        name,
                        path: String::new(),
                    });
                    self.request(
                        RequestBody::ListKeepOffline { drive: id.clone() },
                        Pending::KeepOffline(id, None),
                    );
                }
            }
            Action::ShowWatchFolder(id) => {
                if let Some(d) = self.drive(&id) {
                    let name = d.name.clone();
                    self.dialog = Some(Dialog::WatchFolder {
                        drive: id.clone(),
                        name,
                        path: String::new(),
                        remove: false,
                        watching: false,
                    });
                    self.request(
                        RequestBody::GetWatchFolder { drive: id.clone() },
                        Pending::WatchFolder(id, false),
                    );
                }
            }
            Action::SubmitWatchFolder => {
                if let Some(Dialog::WatchFolder {
                    drive,
                    path,
                    remove,
                    ..
                }) = &self.dialog
                {
                    let folder = telefs_ipc::protocol::WatchFolder {
                        path: path.trim().trim_matches('"').to_owned(),
                        remove_originals: *remove,
                    };
                    let drive = drive.clone();
                    self.request(
                        RequestBody::SetWatchFolder {
                            drive: drive.clone(),
                            folder: Some(folder),
                        },
                        Pending::WatchFolder(drive, true),
                    );
                }
            }
            Action::StopWatchFolder => {
                if let Some(Dialog::WatchFolder { drive, .. }) = &self.dialog {
                    let drive = drive.clone();
                    self.request(
                        RequestBody::SetWatchFolder {
                            drive: drive.clone(),
                            folder: None,
                        },
                        Pending::WatchFolder(drive, true),
                    );
                }
            }
            Action::SetKeepOffline { path, keep } => {
                if let Some(Dialog::KeepOffline { drive, .. }) = &self.dialog {
                    let sent = keep.then(|| path.clone());
                    let Some(path) = drive_path(&path) else {
                        return;
                    };
                    let drive = drive.clone();
                    self.request(
                        RequestBody::SetKeepOffline {
                            drive: drive.clone(),
                            path,
                            keep,
                        },
                        Pending::KeepOffline(drive, sent),
                    );
                }
            }
            Action::SetCompressOffline(on) => {
                if let Some(Dialog::KeepOffline { drive, .. }) = &self.dialog {
                    let drive = drive.clone();
                    // the switch moves now; the answer confirms it
                    self.show_compress_offline(&drive, on);
                    self.request(
                        RequestBody::SetOfflineCompression {
                            drive: drive.clone(),
                            on,
                        },
                        Pending::CompressOffline(drive, on),
                    );
                }
            }
            Action::OpenVersions(id) => self.open_versions(id),
            Action::SaveVersionSettings => self.save_version_settings(),
            Action::AskVersion { id, restore } => self.ask_version(Some((id, restore))),
            Action::CancelVersionAsk => self.ask_version(None),
            Action::ConfirmVersion => self.confirm_version(),
            Action::VersionsPage(offset) => self.turn_versions_page(offset),
            Action::SetShowVersionChange(on) => self.set_show_version_change(on),
            Action::AskEmptyTrash => {
                if let Some(Dialog::Trash { confirm_empty, .. }) = &mut self.dialog {
                    *confirm_empty = true;
                }
            }
            Action::ConfirmEmptyTrash => {
                if let Some(Dialog::Trash {
                    drive,
                    confirm_empty,
                    ..
                }) = &mut self.dialog
                    && *confirm_empty
                {
                    *confirm_empty = false;
                    let drive = drive.clone();
                    if self.busy.insert(Busy::Trash(drive.clone())) {
                        self.request(
                            RequestBody::EmptyTrash {
                                drive: drive.clone(),
                            },
                            Pending::EmptyTrash(drive),
                        );
                    }
                }
            }
            Action::LoadUnverified(id) => {
                if self.busy.insert(Busy::Unverified(id.clone())) {
                    self.request(
                        RequestBody::ListUnverified { drive: id.clone() },
                        Pending::ListUnverified(id),
                    );
                }
            }
            Action::ResolveUnverified { drive, path, keep } => {
                self.request(
                    RequestBody::ResolveUnverified {
                        drive: drive.clone(),
                        path: path.clone(),
                        keep,
                    },
                    Pending::Resolve(drive, path, keep),
                );
            }
            Action::RefreshSyncData => self.load_sync_data(true),
            Action::SetConversationFilter(query) => self.conversation_filter = query,
            Action::SetImportChatSelected { chat_id, selected } => {
                if self.available_chats.iter().any(|chat| chat.id == chat_id)
                    && !self.imported_chats.iter().any(|chat| chat.id == chat_id)
                {
                    if selected {
                        self.selected_import_chats.insert(chat_id);
                    } else {
                        self.selected_import_chats.remove(&chat_id);
                    }
                }
            }
            Action::SelectAllFilteredChats => {
                let ids: Vec<_> = self
                    .filtered_available_chats()
                    .into_iter()
                    .filter(|chat| !self.imported_chats.iter().any(|saved| saved.id == chat.id))
                    .map(|chat| chat.id)
                    .collect();
                self.selected_import_chats.extend(ids);
            }
            Action::ClearSelectedChats => self.selected_import_chats.clear(),
            Action::SetImportChoice(choice) => self.import_choice = choice,
            Action::ImportSelectedChats => {
                if !self.logged_in() {
                    self.toast(
                        ToastKind::Error,
                        "Log into Telegram before importing chats.",
                    );
                } else {
                    let Some(options) = self.import_options() else {
                        return;
                    };
                    let ids: Vec<_> = self.selected_import_chats.iter().copied().collect();
                    for chat_id in ids {
                        if self.imported_chats.iter().any(|chat| chat.id == chat_id)
                            || !self.busy.insert(Busy::ChatImport(chat_id))
                        {
                            continue;
                        }
                        self.request(
                            RequestBody::ImportChat { chat_id, options },
                            Pending::ImportChat(chat_id),
                        );
                    }
                }
            }
            Action::ImportChat(chat_id) => {
                if !self.logged_in() {
                    self.toast(
                        ToastKind::Error,
                        "Log into Telegram before importing a chat.",
                    );
                } else if let Some(options) = self.import_options()
                    && self.busy.insert(Busy::ChatImport(chat_id))
                {
                    self.request(
                        RequestBody::ImportChat { chat_id, options },
                        Pending::ImportChat(chat_id),
                    );
                }
            }
            Action::RemoveImportedChat(chat_id) => {
                if self.imported_chats.iter().any(|chat| chat.id == chat_id)
                    && self.busy.insert(Busy::ChatRemoval(chat_id))
                {
                    self.request(
                        RequestBody::RemoveImportedChat { chat_id },
                        Pending::RemoveImportedChat(chat_id),
                    );
                }
            }
            Action::LoadChatDocuments(chat_id) => {
                if self.busy.insert(Busy::ChatDocuments(chat_id)) {
                    self.chat_documents_error.remove(&chat_id);
                    self.request(
                        RequestBody::ListImportedChatDocuments { chat_id },
                        Pending::ChatDocuments(chat_id),
                    );
                }
            }
            Action::SetDriveSync { drive, enabled } => {
                if self.drive(&drive).is_some() {
                    self.card_errors.remove(&drive);
                    self.request(
                        RequestBody::SetDriveSync {
                            drive: drive.clone(),
                            enabled,
                        },
                        Pending::SetDriveSync(drive, enabled),
                    );
                }
            }
            Action::ForgetSyncDevice { drive, device } => {
                if self.drive(&drive).is_some() {
                    self.card_errors.remove(&drive);
                    // the agent's next status drops the name; a failure shows on the card
                    self.request(
                        RequestBody::ForgetSyncDevice {
                            drive: drive.clone(),
                            device,
                        },
                        Pending::ForgetSyncDevice(drive),
                    );
                }
            }
            Action::SetSnapshotInterval {
                drive,
                interval_secs,
                daily_at,
            } => {
                if !(MIN_SNAPSHOT_INTERVAL_SECS..=MAX_SNAPSHOT_INTERVAL_SECS)
                    .contains(&interval_secs)
                {
                    self.toast(
                        ToastKind::Error,
                        "Snapshot intervals must be between 5 minutes and 24 hours.",
                    );
                } else if self.drive(&drive).is_some()
                    && self.busy.insert(Busy::SnapshotInterval(drive.clone()))
                {
                    self.card_errors.remove(&drive);
                    self.request(
                        RequestBody::SetSnapshotInterval {
                            drive: drive.clone(),
                            interval_secs,
                            daily_at,
                        },
                        Pending::SetSnapshotInterval(drive, interval_secs),
                    );
                }
            }
            Action::SetFolderChannel {
                drive,
                folder,
                chat_id,
            } => {
                let request = RequestBody::SetFolderChannel {
                    drive: drive.clone(),
                    folder,
                    chat_id,
                };
                if let Err(message) = request.validate() {
                    if let Some(Dialog::FolderMapping {
                        drive: dialog_drive,
                        error,
                        ..
                    }) = &mut self.dialog
                    {
                        if *dialog_drive == drive {
                            *error = Some(message);
                        } else {
                            self.toast(ToastKind::Error, message);
                        }
                    } else {
                        self.toast(ToastKind::Error, message);
                    }
                } else if !self.logged_in() {
                    self.toast(
                        ToastKind::Error,
                        "Log into Telegram before changing folder destinations.",
                    );
                } else if self.drive(&drive).is_some()
                    && self.busy.insert(Busy::FolderRoute(drive.clone()))
                {
                    self.card_errors.remove(&drive);
                    self.request(request, Pending::SetFolderChannel(drive));
                }
            }
            Action::OpenFolderMapping { drive, folder } => {
                if self.drive(&drive).is_some() {
                    let folder = folder.unwrap_or_else(|| {
                        let routes = self.folder_channels.get(&drive);
                        let mut candidate = "/Archive".to_owned();
                        let mut suffix = 2;
                        while routes.is_some_and(|routes| {
                            routes
                                .iter()
                                .any(|route| route.folder.eq_ignore_ascii_case(&candidate))
                        }) {
                            candidate = format!("/Archive-{suffix}");
                            suffix += 1;
                        }
                        candidate
                    });
                    let chat_id = self
                        .folder_channels
                        .get(&drive)
                        .and_then(|routes| {
                            routes
                                .iter()
                                .find(|route| route.folder.eq_ignore_ascii_case(&folder))
                        })
                        .map(|route| route.chat_id);
                    self.dialog = Some(Dialog::FolderMapping {
                        drive,
                        folder,
                        chat_id,
                        error: None,
                    });
                }
            }
            Action::SnapshotNow(id) => {
                if self.busy.insert(Busy::Snapshot(id.clone())) {
                    self.request(
                        RequestBody::SnapshotNow { drive: id.clone() },
                        Pending::Snapshot(id),
                    );
                }
            }
            Action::AskRestore(id) => {
                if let Some(drive) = self.drive(&id).cloned() {
                    match drive.state {
                        DriveState::Mounted => {
                            self.dialog = Some(Dialog::UnmountBeforeRestore {
                                drive: id,
                                name: drive.name,
                                error: None,
                            });
                        }
                        DriveState::Stopped => {
                            self.dialog = Some(Dialog::Restore {
                                drive: id,
                                name: drive.name,
                            });
                        }
                        DriveState::Locked => self.toast(
                            ToastKind::Error,
                            tf!("Unlock {} before restoring its backup.", drive.name),
                        ),
                        DriveState::Error => self.toast(
                            ToastKind::Error,
                            tf!(
                                "Fix the issue with {} before restoring its backup.",
                                drive.name
                            ),
                        ),
                    }
                }
            }
            Action::ConfirmRestore => {
                if let Some(Dialog::Restore { drive, .. }) = &self.dialog {
                    let id = drive.clone();
                    if self.busy.insert(Busy::Restore(id.clone())) {
                        self.request(
                            RequestBody::RestoreCatalog { drive: id.clone() },
                            Pending::Restore(id),
                        );
                    }
                }
            }
            Action::SetTheme(t) => {
                self.prefs.theme = t;
                self.save_prefs();
            }
            Action::SetAccent(accent) => {
                self.prefs.accent = accent;
                self.save_prefs();
            }
            Action::SetZoom(z) => {
                self.prefs.zoom = z;
                self.prefs = self
                    .prefs
                    .clone()
                    .sanitized_with_cap(self.write_buffer_cap_mb());
                self.zoom_save_at = Some(self.now + ZOOM_SAVE_DELAY);
            }
            Action::SetNotifyUploadFailures(b) => {
                self.prefs.notify_upload_failures = b;
                self.save_prefs();
            }
            Action::SetCloseToTray(b) => {
                self.prefs.close_to_tray = b;
                self.save_prefs();
            }
            Action::SetVersionsFolder(b) => {
                self.versions_folder = b;
                self.effects.push(Effect::SaveVersionsFolder(b));
            }
            Action::SetTrashFolder(b) => {
                self.trash_folder = b;
                self.effects.push(Effect::SaveTrashFolder(b));
            }
            Action::SetVerifyUploads(b) => {
                self.verify_uploads = b;
                self.effects.push(Effect::SaveVerifyUploads(b));
            }
            Action::SetGroupSmallFiles(b) => {
                self.group_small_files = b;
                self.effects.push(Effect::SaveGroupSmallFiles(b));
            }
            Action::SetStartAgent(b) => {
                self.prefs.start_agent = b;
                self.save_prefs();
            }
            Action::SetAutostart(true) => {
                self.prefs.start_with_windows = true;
                self.save_prefs();
                self.env.autostart = true;
                self.effects.push(Effect::SetAutostart(true));
            }
            Action::SetAutostart(false) | Action::DeclineAutostart => {
                // The opt-out is saved first: whatever happens next, nothing turns it back on.
                self.prefs.start_with_windows = false;
                self.save_prefs();
                self.effects.push(Effect::DisableAutostart);
            }
            Action::SetLanguage(lang) => {
                self.prefs.lang = Some(lang);
                self.save_prefs();
            }
            Action::FinishSetup => {
                self.prefs.setup_done = true;
                self.mark_first_drive_created_if_needed();
                self.save_prefs();
                if self.prefs.start_with_windows {
                    self.effects.push(Effect::EnableAutostartByDefault);
                }
            }
            Action::SetProxy(proxy) => {
                self.proxy_test = None;
                self.request(RequestBody::SetProxy { proxy }, Pending::SetProxy);
            }
            Action::TestProxy(proxy) => {
                if !self.testing_proxy() {
                    self.proxy_test = None;
                    self.request(RequestBody::TestProxy { proxy }, Pending::TestProxy);
                }
            }
            Action::OpenProxy => {
                if self.logged_in() {
                    self.visit(Page::Settings);
                    self.show_page(Page::Settings);
                } else {
                    self.proxy_panel = true;
                }
            }
            Action::CloseProxy => self.proxy_panel = false,
            Action::SetSpeedLimits(limits) => {
                // shown at once, so that a second change starts from the first one
                self.set_speed(Some(limits));
                self.request(
                    RequestBody::SetSpeedLimits { limits },
                    Pending::SetSpeedLimits,
                );
            }
            Action::SetWriteMode(mode) => {
                self.set_write_settings(mode, self.prefs.write_buffer_mb);
            }
            Action::SetWriteBufferMb(buffer_limit_mb) => {
                self.set_write_settings(self.prefs.write_mode, buffer_limit_mb);
            }
            Action::AskLogout => self.dialog = Some(Dialog::Logout),
            Action::ConfirmLogout => {
                if self.busy.insert(Busy::Logout) {
                    self.request(RequestBody::AuthLogout, Pending::Logout);
                }
            }
            Action::AskStopAgent => {
                self.dialog = Some(Dialog::StopAgent {
                    pending_files: self.pending_files(),
                    pending_bytes: self.total_transfers().pending_bytes,
                });
            }
            Action::ConfirmStopAgent => {
                self.dialog = None;
                self.stop_asked = true;
                // A deliberate stop must not be undone by the automatic start.
                self.agent_start_tried = true;
                if self.busy.insert(Busy::Shutdown) {
                    self.request(RequestBody::Shutdown, Pending::Shutdown);
                }
            }
            Action::LoadLogs => {
                self.logs_emptied = false;
                if self.busy.insert(Busy::Logs) {
                    self.request(
                        RequestBody::Diagnostics {
                            max_lines: LOG_LINES,
                            cleared: self.prefs.logs_cleared.clone(),
                        },
                        Pending::Logs,
                    );
                }
            }
            Action::CopyLogs => {
                self.log_copy_until = None;
                self.effects.push(Effect::CopyText(self.logs.join("\n")));
            }
            Action::HoldLogs(held) => self.logs_held = held,
            Action::ClearLogs => {
                // only from the first to the last line shown: the others were never seen
                let stamps = || self.logs.iter().filter_map(|line| line_stamp(line));
                let (mut from, mut to) = match (stamps().min(), stamps().max()) {
                    (Some(from), Some(to)) => (from.to_owned(), to.to_owned()),
                    _ => {
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default();
                        (String::new(), log_stamp(now))
                    }
                };
                let ranges = &mut self.prefs.logs_cleared;
                ranges.retain(|(a, b)| {
                    let apart = *a > to || *b < from;
                    if !apart {
                        from = from.as_str().min(a).to_owned();
                        to = to.as_str().max(b).to_owned();
                    }
                    apart
                });
                ranges.push((from, to));
                // the oldest goes first: its lines come back, nothing unseen is lost
                if ranges.len() > MAX_CLEARED_RANGES {
                    ranges.remove(0);
                }
                self.logs.clear();
                self.logs_emptied = true;
                self.save_prefs();
            }
            Action::CheckForUpdates => {
                if self.busy.insert(Busy::UpdateCheck) {
                    self.update_info = None;
                    self.update_error = None;
                    self.request(RequestBody::CheckForUpdates, Pending::UpdateCheck);
                }
            }
            Action::PrepareUpdate(version) => {
                let is_available = self
                    .update_info
                    .as_ref()
                    .and_then(|info| info.available.as_ref())
                    .is_some_and(|update| update.version == version);
                if is_available && self.busy.insert(Busy::PrepareUpdate) {
                    self.update_error = None;
                    self.request(
                        RequestBody::PrepareUpdate {
                            version: version.clone(),
                        },
                        Pending::PrepareUpdate(version),
                    );
                }
            }
            Action::CheckWinFsp => self.effects.push(Effect::CheckEnvironment),
            Action::GetWinFsp => self.effects.push(Effect::OpenUrl(WINFSP_URL.into())),
            Action::OpenUrl(u) => self.effects.push(Effect::OpenUrl(u)),
            Action::DismissToast(id) => self.toasts.retain(|t| t.id != id),
            Action::DismissCardError(drive) => {
                self.card_errors.remove(&drive);
            }
            Action::CloseRequested => {
                if self.zoom_save_at.is_some() {
                    self.save_prefs();
                }
                // A second X, or one after "Stop agent", closes now: the agent may never answer.
                let insisted =
                    self.stop_asked || matches!(self.dialog, Some(Dialog::StopAgent { .. }));
                if !self.prefs.close_to_tray
                    && (insisted || matches!(self.connection, Connection::Offline { .. }))
                {
                    self.quitting = true;
                    self.window_visible = false;
                    self.dialog = None;
                    self.effects.push(Effect::Quit);
                } else if !self.prefs.close_to_tray {
                    self.act(Action::Quit);
                } else if self.dialog == Some(Dialog::CloseHint) {
                    self.act(Action::ConfirmCloseHint);
                } else if !self.prefs.tray_hint_shown {
                    self.dialog = Some(Dialog::CloseHint);
                } else {
                    self.window_visible = false;
                    self.effects.push(Effect::HideWindow);
                }
            }
            Action::ConfirmCloseHint => {
                self.prefs.tray_hint_shown = true;
                if self.dialog == Some(Dialog::CloseHint) {
                    self.dialog = None;
                }
                self.save_prefs();
                self.window_visible = false;
                self.effects.push(Effect::HideWindow);
            }
            Action::Tray(cmd) => match cmd {
                TrayCommand::Show => {
                    self.window_visible = true;
                    self.effects.push(Effect::ShowWindow);
                    self.load_upload_progress();
                }
                TrayCommand::OpenDrive(id) => self.act(Action::OpenDrive(id)),
                TrayCommand::Mount(id) => self.act(Action::Mount(id)),
                TrayCommand::Unmount(id) => self.act(Action::Unmount(id)),
                TrayCommand::Unlock(id) => {
                    self.window_visible = true;
                    self.effects.push(Effect::ShowWindow);
                    self.act(Action::AskUnlock(id));
                }
                TrayCommand::Quit => {
                    if !self.window_visible {
                        self.window_visible = true;
                        self.effects.push(Effect::ShowWindow);
                    }
                    self.act(Action::AskStopAgent);
                }
            },
            Action::Quit => self.act(Action::AskStopAgent),
        }
    }

    /// The platform could not carry out an effect.
    pub fn effect_failed(&mut self, what: &str, why: &str) {
        self.toast(ToastKind::Error, tf!("Could not {}: {}", tr(what), why));
    }

    pub fn log_copy_succeeded(&mut self) {
        self.log_copy_until = Some(self.now + COPY_CONFIRMATION_DURATION);
    }

    pub fn log_copy_confirmation_visible(&self) -> bool {
        self.log_copy_until.is_some_and(|until| until > self.now)
    }

    /// New measurements from the platform.
    pub fn set_environment(&mut self, env: Environment) {
        self.env = env;
    }

    pub fn set_window_visible(&mut self, visible: bool) {
        self.window_visible = visible;
    }

    // --- internals ----------------------------------------------------------------------------

    fn set_speed(&mut self, speed: Option<telefs_ipc::speed::SpeedSettings>) {
        self.speed = speed;
        self.uploads.upload_limit = speed.map_or(0, |limits| limits.upload.rate());
    }

    fn request(&mut self, body: RequestBody, p: Pending) -> Tag {
        let tag = self.next_tag;
        self.next_tag += 1;
        self.pending.insert(tag, p);
        self.outbox.push((tag, body));
        tag
    }

    /// The platform read Windows again after "turn off start with Windows".
    pub fn autostart_off_checked(&mut self, still_on: bool) {
        if still_on {
            let text = tf!(
                "Starting with Windows is still on: {}",
                tr("a startup entry is still present")
            );
            self.toast(ToastKind::Error, text);
        } else {
            self.toast(
                ToastKind::Success,
                "TeleFS will not start with Windows. Every startup entry it used was removed.",
            );
        }
    }

    fn toast(&mut self, kind: ToastKind, text: impl Into<String>) {
        let text = localized_message(&text.into());
        let life = match kind {
            ToastKind::Success => TOAST_SUCCESS,
            ToastKind::Info | ToastKind::Error => TOAST_ERROR,
        };
        let id = self.next_toast;
        self.next_toast += 1;
        self.toasts.push(Toast {
            id,
            kind,
            text,
            until: self.now + life,
        });
        if self.toasts.len() > MAX_TOASTS {
            self.toasts.remove(0);
        }
    }

    /// Called with a drive's new count before it replaces the known one. The first count of a
    /// drive is not news.
    fn note_failed_uploads(&mut self, drive: &str, failed: u64) {
        let Some(known) = self.transfers.get(drive) else {
            return;
        };
        if failed > known.failed && self.prefs.notify_upload_failures {
            self.effects
                .push(Effect::NotifyUploadFailed(failed - known.failed));
        }
    }

    fn show_compress_offline(&mut self, drive: &DriveId, on: bool) {
        if on {
            self.compress_offline.insert(drive.clone());
        } else {
            self.compress_offline.remove(drive);
        }
    }

    /// A bin with no listing to come would say "Loading…" for ever.
    fn close_unlisted_trash(&mut self) {
        if let Some(Dialog::Trash { drive, .. }) = &self.dialog
            && !self.trash.contains_key(drive)
        {
            self.dialog = None;
        }
        if let Some(Dialog::Versions(view)) = &self.dialog
            && !view.unsupported
            && (view.saved.is_none() || view.list.is_none())
        {
            self.dialog = None;
        }
    }

    fn show_logs(&mut self, lines: Vec<String>) {
        // the automatic update goes on, but shows nothing until the user asks
        if self.logs_emptied {
            return;
        }
        // a reply asked for before a clear still has what was cleared
        self.logs = uncleared(lines.iter().map(String::as_str), &self.prefs.logs_cleared)
            .into_iter()
            .map(str::to_owned)
            .collect();
    }

    fn save_prefs(&mut self) {
        self.zoom_save_at = None;
        self.effects.push(Effect::SaveSettings(self.prefs.clone()));
    }

    /// The most a RAM write buffer may be on this PC: its physical memory.
    pub(crate) fn write_buffer_cap_mb(&self) -> u16 {
        telefs_ipc::write_buffer::ram_cap_mb(self.env.pc_memory_bytes)
    }

    /// The RAM buffer of a drive with `own` as its value, or of one drive when there are none.
    pub(crate) fn drive_buffer_mb(&self, own: Option<u16>) -> u16 {
        telefs_ipc::write_buffer::drive_buffer_mb(
            own,
            self.prefs.write_buffer_mb,
            self.write_buffer_cap_mb(),
            self.drives.len(),
        )
    }

    /// What all drives' buffers add up to, leaving out the drive `except`.
    pub(crate) fn write_buffers_mb(&self, except: Option<&str>) -> u32 {
        if self.drives.is_empty() {
            return u32::from(self.drive_buffer_mb(None));
        }
        self.drives
            .iter()
            .filter(|d| except != Some(d.id.as_str()))
            .map(|d| u32::from(self.drive_buffer_mb(d.options.write_buffer_mb)))
            .sum()
    }

    fn set_write_settings(&mut self, mode: WriteMode, buffer_limit_mb: u16) {
        if self.is_busy(&Busy::WriteMode) {
            return;
        }
        let mut prefs = self.prefs.clone();
        prefs.write_mode = mode;
        prefs.write_buffer_mb = buffer_limit_mb;
        let prefs = prefs.sanitized_with_cap(self.write_buffer_cap_mb());
        if prefs.write_mode == self.prefs.write_mode
            && prefs.write_buffer_mb == self.prefs.write_buffer_mb
        {
            return;
        }
        self.busy.insert(Busy::WriteMode);
        self.request(
            RequestBody::SetWriteMode {
                mode: prefs.write_mode,
                buffer_limit_mb: prefs.write_buffer_mb,
                upload_part_size_mb: None,
            },
            Pending::WriteMode(prefs.write_mode, prefs.write_buffer_mb),
        );
    }

    fn load_sync_data(&mut self, refresh: bool) {
        if !self.logged_in() {
            return;
        }
        if refresh {
            self.available_chats_loaded = false;
            self.imported_chats_loaded = false;
            self.available_chats_error = None;
        }
        if !self.available_chats_loaded && self.busy.insert(Busy::AvailableChats) {
            self.request(RequestBody::ListAvailableChats, Pending::AvailableChats);
        }
        if !self.imported_chats_loaded && self.busy.insert(Busy::ImportedChats) {
            self.request(RequestBody::ListImportedChats, Pending::ImportedChats);
        }
        let drives: Vec<_> = self.drives.iter().map(|drive| drive.id.clone()).collect();
        for id in drives {
            if (refresh || !self.folder_channels.contains_key(&id))
                && self.busy.insert(Busy::FolderChannels(id.clone()))
            {
                self.request(
                    RequestBody::ListFolderChannels { drive: id.clone() },
                    Pending::FolderChannels(id.clone()),
                );
            }
        }
    }

    fn refresh(&mut self) {
        if self.busy.insert(Busy::Refresh) {
            self.request(RequestBody::ListDrives, Pending::ListDrives);
            self.request(RequestBody::Transfers { drive: None }, Pending::Transfers);
        }
    }

    fn load_upload_progress(&mut self) {
        if !self.window_visible
            || self.page != Page::Uploads
            || self.connection != Connection::Online
            || !self.logged_in()
            || self
                .pending
                .values()
                .any(|pending| matches!(pending, Pending::UploadProgress))
        {
            return;
        }
        self.request(
            RequestBody::UploadProgress { drive: None },
            Pending::UploadProgress,
        );
    }

    /// The page of the package on screen, unless one is already on its way.
    fn load_pack_files(&mut self) {
        let Some(open) = &self.uploads.open_pack else {
            return;
        };
        let request = RequestBody::UploadPackFiles {
            drive: open.drive.clone(),
            pack: open.pack,
            offset: open.offset,
        };
        let drive = open.drive.clone();
        if !self
            .pending
            .values()
            .any(|pending| matches!(pending, Pending::UploadPackFiles(_)))
        {
            self.request(request, Pending::UploadPackFiles(drive));
        }
    }

    fn drive_name(&self, id: &str) -> String {
        self.drive(id)
            .map_or_else(|| id.to_owned(), |d| d.name.clone())
    }

    fn forget_drive(&mut self, id: &str) {
        self.drives.retain(|d| d.id != id);
        self.transfers.remove(id);
        self.unverified.remove(id);
        self.trash.remove(id);
    }

    /// Seconds until the deletion's confirm button unlocks; 0 once it has.
    pub fn delete_wait(&self) -> Option<u64> {
        let Some(Dialog::DeleteDrive {
            ready_at: Some(at), ..
        }) = &self.dialog
        else {
            return None;
        };
        let left = at.saturating_duration_since(self.now);
        Some(left.as_secs() + u64::from(left.subsec_nanos() > 0))
    }

    /// The drive's name if it is not mounted; otherwise explain why `what` has to wait.
    fn stopped_drive_name(&mut self, id: &str, what: &str) -> Option<String> {
        let d = self.drive(id)?;
        if d.state == DriveState::Mounted {
            let text = tf!("Unmount {} before {}.", d.name, tr(what));
            self.toast(ToastKind::Error, text);
            return None;
        }
        Some(d.name.clone())
    }

    /// One request per drive at a time; the card stays disabled until the answer.
    fn ask_recovery(&mut self, id: DriveId) {
        self.request(
            RequestBody::GetRecovery { drive: id.clone() },
            Pending::RecoveryStatus(id),
        );
    }

    /// What "Forgot the password?" can use; `None` while nothing of the drive's is set up.
    pub fn offered_recovery(&self, drive: &str) -> Option<RecoveryInfo> {
        let (of, info) = self.recovery_offer.as_ref()?;
        let removed = self.drive(drive).is_some_and(|d| d.password_removed);
        (of == drive && !removed && (info.key || info.this_pc)).then_some(*info)
    }

    fn on_recovery_status(&mut self, id: DriveId, r: Result<ResponseBody, ReplyError>) {
        match r {
            Ok(ResponseBody::Recovery { info, .. }) => match &mut self.dialog {
                Some(Dialog::Recovery {
                    drive, info: shown, ..
                }) if *drive == id => *shown = Some(info),
                Some(
                    Dialog::Unlock { drive, .. }
                    | Dialog::EnableEncryption { drive, .. }
                    | Dialog::RemoveDrive { drive, .. },
                ) if *drive == id => {
                    self.recovery_offer = Some((id, info));
                }
                _ => {}
            },
            // Where a password is asked for, the link just stays away.
            Err(e) => {
                if let Some(Dialog::Recovery { drive, error, .. }) = &mut self.dialog
                    && *drive == id
                {
                    *error = Some(e.message().to_owned());
                }
            }
            Ok(_) => {}
        }
    }

    fn on_recovery_change(&mut self, id: DriveId, r: Result<ResponseBody, ReplyError>) {
        self.busy.remove(&Busy::Drive(id.clone()));
        match r {
            // Shown whatever is on screen: this answer is the only time the agent has it.
            Ok(ResponseBody::Recovery { key: Some(key), .. }) => {
                self.dialog = Some(Dialog::RecoveryKey {
                    drive: id,
                    key,
                    written: false,
                });
            }
            Ok(ResponseBody::Recovery { info, key: None }) => {
                if let Some(Dialog::Recovery {
                    drive, info: shown, ..
                }) = &mut self.dialog
                    && *drive == id
                {
                    *shown = Some(info);
                }
                self.toast(ToastKind::Success, tr("Password recovery updated."));
            }
            Ok(_) => {}
            Err(e) => match &mut self.dialog {
                Some(Dialog::Recovery {
                    drive,
                    ask_both,
                    error,
                    ..
                }) if *drive == id => {
                    *ask_both = false;
                    *error = Some(locked_or(&e, "The current password is not right."));
                }
                _ => self.fail(&id, &e),
            },
        }
    }

    fn on_password_removal(&mut self, id: DriveId, r: Result<ResponseBody, ReplyError>) {
        self.busy.remove(&Busy::Drive(id.clone()));
        let error = match r {
            Ok(_) => {
                // the drive's event follows; until it does, the answer is enough
                if let Some(mut d) = self.drive(&id).cloned() {
                    d.password_removed = true;
                    d.password_hint = None;
                    if d.state == DriveState::Locked {
                        d.state = DriveState::Stopped;
                    }
                    self.upsert(d);
                }
                return;
            }
            Err(ReplyError::Transport(_)) => {
                // it may have gone through: read the drive instead of calling it a failure
                self.removal_unanswered.insert(id);
                self.request(RequestBody::ListDrives, Pending::ListDrives);
                return;
            }
            Err(e) => e,
        };
        let code = match &error {
            ReplyError::Server(b) => Some(b.code),
            ReplyError::Transport(_) => None,
        };
        let text = match code {
            Some(ErrorCode::Locked) => tr("Wrong password. Try again.").into_owned(),
            Some(ErrorCode::Conflict) if error.message() == NO_PASSWORD => tr(
                "This drive has no password to remove. Close this window to see the drive as it is now.",
            )
            .into_owned(),
            // an older agent does not know the request
            Some(ErrorCode::BadRequest) => tr(
                "The running TeleFS is older than this window. Restart TeleFS and try again.",
            )
            .into_owned(),
            Some(ErrorCode::Conflict) if error.message() == "the drive is not mounted" => {
                tr("The drive is not mounted. Mount it, then try again.").into_owned()
            }
            _ => localized_message(error.message()),
        };
        match &mut self.dialog {
            Some(Dialog::RemovePassword {
                drive,
                error: shown,
                ..
            }) if *drive == id => *shown = Some(text),
            _ => self.fail(&id, &error),
        }
        // anything but a wrong password may mean this window's picture is out of date
        if code != Some(ErrorCode::Locked) {
            self.request(RequestBody::ListDrives, Pending::ListDrives);
        }
    }

    fn drive_request(&mut self, id: &str, body: RequestBody, p: Pending) {
        if !self.busy.insert(Busy::Drive(id.to_owned())) {
            return;
        }
        self.card_errors.remove(id);
        self.request(body, p);
    }

    fn dialog_busy(&self) -> bool {
        match &self.dialog {
            Some(Dialog::AddDrive(_)) => self.is_busy(&Busy::AddDrive),
            Some(
                Dialog::RemoveDrive { drive, .. }
                | Dialog::DeleteDrive { drive, .. }
                | Dialog::ClearCache { drive, .. }
                | Dialog::DriveSettings { drive, .. }
                | Dialog::Unlock { drive, .. }
                | Dialog::EnableEncryption { drive, .. }
                | Dialog::DisableEncryption { drive }
                | Dialog::ChangePassword { drive, .. }
                | Dialog::RemovePassword { drive, .. }
                | Dialog::Recovery { drive, .. }
                | Dialog::Recover { drive, .. },
            ) => self.is_busy(&Busy::Drive(drive.clone())),
            Some(Dialog::Trash { drive, .. }) => self.is_busy(&Busy::Trash(drive.clone())),
            Some(Dialog::Versions(view)) => {
                self.is_busy(&Busy::Versions(view.drive.clone()))
                    || self.is_busy(&Busy::VersionSettings(view.drive.clone()))
            }
            Some(Dialog::Restore { drive, .. }) => self.is_busy(&Busy::Restore(drive.clone())),
            Some(Dialog::UnmountBeforeRestore { drive, .. }) => {
                self.is_busy(&Busy::Drive(drive.clone()))
            }
            Some(Dialog::FolderMapping { drive, .. }) => {
                self.is_busy(&Busy::FolderRoute(drive.clone()))
            }
            Some(Dialog::Logout) => self.is_busy(&Busy::Logout),
            _ => false,
        }
    }

    /// A drive this window knew with a password came back without one: removed here or on
    /// another device. Every question about that password goes away, and it is said once.
    fn password_gone(&mut self, id: &str) {
        let asking = match &self.dialog {
            Some(
                Dialog::Unlock { drive, .. }
                | Dialog::EnableEncryption { drive, .. }
                | Dialog::DisableEncryption { drive }
                | Dialog::ChangePassword { drive, .. }
                | Dialog::RemovePassword { drive, .. }
                | Dialog::Recovery { drive, .. }
                | Dialog::Recover { drive, .. },
            ) => drive == id,
            // the key opens nothing any more
            Some(Dialog::RecoveryKey { drive, .. }) if drive == id => {
                self.effects.push(Effect::ClearSecretCopy);
                true
            }
            _ => false,
        };
        if asking {
            self.dialog = None;
        }
        self.removal_unanswered.remove(id);
        let text = tf!("The password of {} was removed.", self.drive_name(id));
        self.toast(ToastKind::Success, text);
    }

    fn lost_its_password(&self, new: &DriveInfo) -> bool {
        new.password_removed
            && self
                .drives
                .iter()
                .any(|d| d.id == new.id && !d.password_removed)
    }

    /// The list read after a removal that got no answer: the drive still has its password.
    fn report_unanswered_removals(&mut self) {
        for id in std::mem::take(&mut self.removal_unanswered) {
            if self.drive(&id).is_none() {
                continue;
            }
            let text = tf!(
                "No answer came back, and {} still has its password. Wait a moment, then try again.",
                self.drive_name(&id)
            );
            match &mut self.dialog {
                Some(Dialog::RemovePassword { drive, error, .. }) if *drive == id => {
                    *error = Some(text);
                }
                _ => self.toast(ToastKind::Error, text),
            }
        }
    }

    fn upsert(&mut self, d: DriveInfo) {
        let d = as_shown(d);
        let gone = self.lost_its_password(&d).then(|| d.id.clone());
        match self.drives.iter_mut().find(|x| x.id == d.id) {
            Some(x) => *x = d,
            None => self.drives.push(d),
        }
        self.forget_stopped_sync();
        if self.mark_first_drive_created_if_needed() {
            self.save_prefs();
        }
        if let Some(id) = gone {
            self.password_gone(&id);
        }
    }

    /// Only a mounted drive is synced or has versions to show; anything else must not keep its
    /// last answer.
    fn forget_stopped_sync(&mut self) {
        let drives = &self.drives;
        let mounted = |id: &DriveId| {
            drives
                .iter()
                .any(|d| d.id == *id && d.state == DriveState::Mounted)
        };
        self.sync.retain(|id, _| mounted(id));
        self.sync_unchecked.retain(mounted);
        if let Some(Dialog::Versions(view)) = &self.dialog
            && !mounted(&view.drive)
        {
            self.dialog = None;
        }
    }

    fn mark_first_drive_created_if_needed(&mut self) -> bool {
        if self.prefs.setup_done && !self.prefs.first_drive_created && !self.drives.is_empty() {
            self.prefs.first_drive_created = true;
            true
        } else {
            false
        }
    }

    fn set_auth(&mut self, a: AuthInfo) {
        let was_logged_in = self.logged_in();
        self.auth = Some(a.clone());
        match a {
            AuthInfo::LoggedIn => {
                self.login = LoginForm {
                    method: self.login.method,
                    ..LoginForm::default()
                };
                self.busy.remove(&Busy::Login);
                // a later sign-out starts at the sign-in screen
                self.proxy_panel = false;
            }
            AuthInfo::LoggedOut => {
                self.available_chats.clear();
                self.available_chats_error = None;
                self.imported_chats.clear();
                self.chat_documents.clear();
                self.chat_documents_error.clear();
                self.chat_documents_truncated.clear();
                self.busy
                    .retain(|busy| !matches!(busy, Busy::ChatDocuments(_)));
                self.folder_channels.clear();
                self.sync.clear();
                self.sync_unchecked.clear();
                self.conversation_filter.clear();
                self.selected_import_chats.clear();
                self.available_chats_loaded = false;
                self.imported_chats_loaded = false;
                if was_logged_in {
                    self.login = LoginForm::default();
                    self.page = Page::Drives;
                    self.back.clear();
                    self.forward.clear();
                    // A recovery key is shown once: signing out does not take it away.
                    if !matches!(self.dialog, Some(Dialog::RecoveryKey { .. })) {
                        self.dialog = None;
                    }
                }
                self.maybe_start_qr();
            }
            AuthInfo::QrPending { .. } => self.login.qr_requested_at = None,
            AuthInfo::CodeSent => {
                self.request(RequestBody::AuthCodeInfo, Pending::CodeDelivery);
            }
            AuthInfo::PasswordRequired { .. } | AuthInfo::Checking => {}
        }
        self.load_upload_progress();
    }

    /// The QR method starts by itself once per visit of the login screen.
    fn maybe_start_qr(&mut self) {
        if self.connection == Connection::Online
            && self.login.method == LoginMethod::Qr
            && matches!(self.auth, Some(AuthInfo::LoggedOut))
            && !self.login.qr_started
        {
            self.start_qr();
        }
    }

    fn set_code_delivery(&mut self, delivery: Option<CodeDelivery>) {
        self.login.code_delivery = delivery.map(|d| (d, self.now));
    }

    /// Seconds until the code may be sent again; `None` when there is no way to.
    pub fn resend_wait_secs(&self) -> Option<u64> {
        let (delivery, at) = self.login.code_delivery?;
        delivery.next?;
        let waited = self.now.saturating_duration_since(at).as_secs();
        Some(u64::from(delivery.wait_secs).saturating_sub(waited))
    }

    fn start_qr(&mut self) {
        self.login.qr_started = true;
        self.login.qr_requested_at = Some(self.now);
        self.request(RequestBody::AuthStartQr, Pending::StartQr);
    }

    fn submit_phone(&mut self) {
        if self.is_busy(&Busy::Login) {
            return;
        }
        match phone::normalize(&self.login.phone.0) {
            Err(e) => self.login.error = Some(e.to_string()),
            Ok(n) => {
                self.login.error = None;
                self.login.code_sent_to = Some(SecretText(n.clone()));
                self.login.code_delivery = None;
                self.busy.insert(Busy::Login);
                self.request(
                    RequestBody::AuthRequestCode {
                        phone: Secret::new(n),
                    },
                    Pending::Login,
                );
            }
        }
    }

    fn submit_add_drive(&mut self) {
        if self.is_busy(&Busy::AddDrive) {
            return;
        }
        let Some(Dialog::AddDrive(form)) = &mut self.dialog else {
            return;
        };
        match form.to_request() {
            Err(e) => form.error = Some(e),
            Ok(req) => {
                let mount_folder_to_create = form
                    .mount_folder_to_create
                    .as_ref()
                    .filter(|path| path.to_string_lossy().as_ref() == req.options.mount_point)
                    .cloned();
                if let Some(mount_folder) = mount_folder_to_create
                    && !mount_folder.exists()
                    && std::fs::create_dir(&mount_folder).is_err()
                {
                    form.error =
                        Some(tr("Could not prepare an empty mount folder here.").into_owned());
                    return;
                }
                form.error = None;
                self.busy.insert(Busy::AddDrive);
                self.request(RequestBody::AddDrive(req), Pending::AddDrive);
            }
        }
    }

    fn on_reply(&mut self, p: Pending, result: Result<ResponseBody, ReplyError>) {
        // These refusals mean the password may be gone and this window has not heard: the list
        // says. The removal reads it for itself.
        if let Err(ReplyError::Server(b)) = &result
            && matches!(b.message.as_str(), NO_PASSWORD | PASSWORD_REMOVED)
            && !matches!(p, Pending::RemovePassword(_))
        {
            self.request(RequestBody::ListDrives, Pending::ListDrives);
        }
        if let Err(ReplyError::Server(e)) = &result
            && e.code == ErrorCode::Unauthenticated
            && p != Pending::AuthStatus
        {
            self.request(RequestBody::AuthStatus, Pending::AuthStatus);
        }
        match (p, result) {
            (Pending::UpdateCheck, r) => {
                self.busy.remove(&Busy::UpdateCheck);
                match r {
                    Ok(ResponseBody::UpdateCheck(info)) => {
                        self.update_info = Some(info);
                        self.update_error = None;
                    }
                    Err(_) => {
                        self.update_error = Some(
                            tr("Could not check for updates. Check your connection and try again.")
                                .into_owned(),
                        );
                    }
                    Ok(_) => {
                        self.update_error = Some(
                            tr("The agent returned an update response that this window cannot use.")
                                .into_owned(),
                        );
                    }
                }
            }
            (Pending::PrepareUpdate(version), r) => {
                self.busy.remove(&Busy::PrepareUpdate);
                match r {
                    Ok(ResponseBody::UpdatePrepared {
                        version: prepared_version,
                        installer_path,
                    }) if prepared_version == version => {
                        self.update_error = None;
                        self.effects.push(Effect::OpenPath(installer_path));
                    }
                    Ok(ResponseBody::UpdatePrepared { .. }) => {
                        self.update_error = Some(
                            tr("The prepared installer did not match the checked release.")
                                .into_owned(),
                        );
                    }
                    Err(_) => {
                        self.update_error = Some(
                            tr("Could not verify or download this installer. Check your connection and try again.")
                                .into_owned(),
                        );
                    }
                    Ok(_) => {
                        self.update_error = Some(
                            tr("The agent returned an installer response that this window cannot use.")
                                .into_owned(),
                        );
                    }
                }
            }
            (Pending::Status, Ok(ResponseBody::Status(s))) => {
                self.set_auth(s.auth.clone());
                self.agent = Some(s);
                if !self.proxy_asked {
                    self.proxy_asked = true;
                    self.request(RequestBody::GetProxy, Pending::GetProxy);
                }
                if !self.speed_asked {
                    self.speed_asked = true;
                    self.request(RequestBody::GetSpeedLimits, Pending::SpeedLimits);
                }
            }
            // an older agent refuses the request, and then there is nothing to show
            (Pending::GetProxy, r) => {
                if let Ok(ResponseBody::Proxy { proxy }) = r {
                    if proxy.enabled {
                        self.telegram_unreachable = false;
                    }
                    self.proxy = Some(proxy);
                    self.check_telegram();
                }
            }
            (Pending::SetProxy, r) => {
                match r {
                    Ok(_) => {
                        self.telegram_unreachable = false;
                        // give the new connections a moment before asking again
                        self.telegram_checked = Some(self.now);
                        self.toast(ToastKind::Success, "Proxy settings saved.".to_owned());
                        // a sign-in code asked for over the old connection is of no use
                        if self.screen() == Screen::Login(LoginStep::Qr) {
                            self.login.error = None;
                            self.start_qr();
                        }
                    }
                    Err(e) => self.toast(ToastKind::Error, e.message().to_owned()),
                }
                self.request(RequestBody::GetProxy, Pending::GetProxy);
            }
            (Pending::TestProxy, r) => match r {
                Ok(ResponseBody::ProxyChecked { result }) => self.proxy_test = Some(result),
                Ok(_) => {}
                Err(e) => self.toast(ToastKind::Error, e.message().to_owned()),
            },
            (Pending::CheckTelegram, r) => {
                // one asked before the proxy was switched on no longer counts
                if let Ok(ResponseBody::TelegramReach { unreachable }) = r {
                    self.telegram_unreachable =
                        unreachable && self.proxy.as_ref().is_some_and(|proxy| !proxy.enabled);
                }
            }
            // an older agent refuses the request, and then there is nothing to show
            (Pending::SpeedLimits, r) => {
                if let Ok(ResponseBody::SpeedLimits { limits }) = r {
                    self.set_speed(Some(limits));
                }
            }
            (Pending::SetSpeedLimits, r) => {
                if let Err(e) = r {
                    self.toast(ToastKind::Error, e.message().to_owned());
                    self.request(RequestBody::GetSpeedLimits, Pending::SpeedLimits);
                }
            }
            (Pending::ListDrives, Ok(ResponseBody::Drives { drives })) => {
                let drives: Vec<_> = drives.into_iter().map(as_shown).collect();
                let gone: Vec<_> = drives
                    .iter()
                    .filter(|d| self.lost_its_password(d))
                    .map(|d| d.id.clone())
                    .collect();
                self.drives = drives;
                self.forget_stopped_sync();
                for id in gone {
                    self.password_gone(&id);
                }
                self.report_unanswered_removals();
                if self.mark_first_drive_created_if_needed() {
                    self.save_prefs();
                }
            }
            (Pending::Transfers, r) => {
                self.busy.remove(&Busy::Refresh);
                if let Ok(ResponseBody::Transfers { transfers }) = r {
                    for t in &transfers {
                        self.note_failed_uploads(&t.drive, t.stats.failed);
                    }
                    self.transfers = transfers.into_iter().map(|t| (t.drive, t.stats)).collect();
                }
            }
            (Pending::UploadProgress, Ok(ResponseBody::UploadProgress { drives })) => {
                self.uploads
                    .update(drives, self.unix_now.saturating_mul(1_000));
                self.load_pack_files();
            }
            (
                Pending::UploadPackFiles(drive),
                Ok(ResponseBody::UploadPackFiles {
                    pack,
                    offset,
                    total,
                    files,
                }),
            ) => {
                match &mut self.uploads.open_pack {
                    Some(open)
                        if open.drive == drive && open.pack == pack && open.offset == offset =>
                    {
                        open.total = total;
                        open.files = files;
                    }
                    // another page was asked for meanwhile
                    _ => self.load_pack_files(),
                }
            }
            (Pending::CancelUpload(drive, node, publication_id), result) => {
                self.uploads.canceling.remove(&(drive.clone(), node));
                match result {
                    Ok(ResponseBody::Ack) => self.uploads.mark_cancelled_if_current(
                        &drive,
                        node,
                        publication_id,
                        self.unix_now.saturating_mul(1_000),
                    ),
                    Ok(ResponseBody::UploadCancelled {
                        node: cancelled_node,
                        publication_id: cancelled_publication,
                    }) if cancelled_node == node && cancelled_publication == publication_id => {
                        self.uploads.mark_cancelled_if_current(
                            &drive,
                            node,
                            publication_id,
                            self.unix_now.saturating_mul(1_000),
                        )
                    }
                    Err(error) => self.toast(ToastKind::Error, error.message().to_owned()),
                    Ok(_) => {}
                }
            }
            (Pending::SetUploadPaused(drive, node, publication_id, paused), result) => match result
            {
                Ok(ResponseBody::Ack) => {
                    self.uploads
                        .mark_paused_if_current(&drive, node, publication_id, paused);
                    self.load_upload_progress();
                }
                Err(error) => {
                    self.uploads.pausing.remove(&(drive, node));
                    self.toast(ToastKind::Error, error.message().to_owned());
                }
                Ok(_) => {
                    self.uploads.pausing.remove(&(drive, node));
                }
            },
            (Pending::PauseAllUploads(_) | Pending::ResumeUploads, result) => match result {
                Ok(ResponseBody::Ack) => self.load_upload_progress(),
                Err(error) => self.toast(ToastKind::Error, error.message().to_owned()),
                Ok(_) => {}
            },
            (Pending::CancelAllUploads, result) => match result {
                Ok(_) => self.load_upload_progress(),
                Err(error) => self.toast(ToastKind::Error, error.message().to_owned()),
            },
            (Pending::WriteMode(mode, buffer_limit_mb), r) => {
                self.busy.remove(&Busy::WriteMode);
                match r {
                    Ok(ResponseBody::Ack) => {
                        self.prefs.write_mode = mode;
                        self.prefs.write_buffer_mb = buffer_limit_mb;
                        self.save_prefs();
                    }
                    Err(error) => self.toast(ToastKind::Error, error.message().to_owned()),
                    Ok(_) => {}
                }
            }
            (Pending::AuthStatus | Pending::StartQr, Ok(ResponseBody::Auth(a))) => self.set_auth(a),
            (Pending::StartQr, Err(e)) => {
                self.login.error = Some(login_error(&e));
                self.login.qr_started = false;
            }
            (Pending::CodeDelivery, Ok(ResponseBody::CodeDelivery { delivery })) => {
                self.set_code_delivery(delivery);
            }
            (Pending::Login, r) => {
                self.busy.remove(&Busy::Login);
                match r {
                    Ok(ResponseBody::CodeDelivery { delivery }) => {
                        self.set_code_delivery(delivery);
                    }
                    Ok(ResponseBody::Auth(a)) => {
                        self.login.error = None;
                        self.set_auth(a);
                    }
                    Ok(_) => {}
                    Err(e) => self.login.error = Some(login_error(&e)),
                }
            }
            (Pending::AddDrive, r) => {
                self.busy.remove(&Busy::AddDrive);
                match r {
                    Ok(ResponseBody::Drive(d)) => {
                        let text = tf!("{} is ready. Mount it to use it.", d.name);
                        self.upsert(d);
                        if matches!(self.dialog, Some(Dialog::AddDrive(_))) {
                            self.dialog = None;
                        }
                        self.toast(ToastKind::Success, text);
                    }
                    Ok(_) => {}
                    Err(e) => match &mut self.dialog {
                        Some(Dialog::AddDrive(form)) => form.error = Some(e.message().to_owned()),
                        _ => self.toast(ToastKind::Error, e.message().to_owned()),
                    },
                }
            }
            (
                p @ (Pending::Mount(_)
                | Pending::Unmount(_)
                | Pending::UnmountForRestore(_)
                | Pending::Remove(_)
                | Pending::Delete(_)
                | Pending::ClearCache(_)
                | Pending::SetStorage(..)
                | Pending::Unlock(_)
                | Pending::SetEncryption(..)
                | Pending::ChangePassword(_)
                | Pending::Recover(_)),
                r,
            ) => self.on_drive_reply(p, r),
            (Pending::RemovePassword(id), r) => self.on_password_removal(id, r),
            (Pending::RecoveryStatus(id), r) => self.on_recovery_status(id, r),
            (Pending::SetRecovery(id), r) => self.on_recovery_change(id, r),
            (Pending::KeyConfirmed, _) => {}
            (Pending::DeleteInfo(id), r) => {
                let unlock_at = self.now + DELETE_UNLOCK_AFTER;
                if let Some(Dialog::DeleteDrive {
                    drive,
                    info,
                    ready_at,
                    error,
                    ..
                }) = &mut self.dialog
                    && *drive == id
                {
                    match r {
                        Ok(ResponseBody::DeleteDriveInfo {
                            synced,
                            unsent,
                            linked_folders,
                            ..
                        }) => {
                            *info = Some(DeleteInfo {
                                synced,
                                unsent,
                                linked_folders,
                            });
                            // the 3 seconds start when the warnings are on the screen
                            *ready_at = Some(unlock_at);
                        }
                        Ok(_) => {}
                        Err(e) => {
                            // an older agent does not know the request
                            *error = Some(match e {
                                ReplyError::Server(e) if e.code == ErrorCode::BadRequest => {
                                    "The running TeleFS is older than this window. Restart TeleFS and try again.".to_owned()
                                }
                                e => e.message().to_owned(),
                            });
                        }
                    }
                }
            }
            (Pending::DriveWriteBuffer(id, mb), r) => match r {
                Ok(_) => {
                    if let Some(d) = self.drives.iter_mut().find(|d| d.id == id) {
                        d.options.write_buffer_mb = mb;
                    }
                }
                Err(e) => self.fail(&id, &e),
            },
            (Pending::RememberPassword(id, on), r) => match r {
                Ok(_) => {
                    if let Some(d) = self.drives.iter_mut().find(|d| d.id == id) {
                        d.options.remember_password = on;
                    }
                }
                Err(e) => self.fail(&id, &e),
            },
            (Pending::RenameDrive(id), r) => match r {
                Ok(ResponseBody::Drive(drive)) => self.upsert(drive),
                Ok(_) => {}
                Err(e) => self.fail(&id, &e),
            },
            (Pending::WatchFolder(id, changed), r) => match r {
                Ok(ResponseBody::WatchFolder { folder }) => {
                    let Some(Dialog::WatchFolder {
                        drive,
                        path,
                        remove,
                        watching,
                        ..
                    }) = &mut self.dialog
                    else {
                        return;
                    };
                    if *drive != id {
                        return;
                    }
                    if changed {
                        self.dialog = None;
                    } else if let Some(folder) = folder {
                        *path = folder.path;
                        *remove = folder.remove_originals;
                        *watching = true;
                    }
                }
                Ok(_) => {}
                Err(e) => self.fail(&id, &e),
            },
            (Pending::KeepOffline(id, sent), r) => match r {
                Ok(ResponseBody::KeepOffline {
                    paths,
                    short_bytes,
                    compress,
                }) => {
                    self.show_compress_offline(&id, compress);
                    if short_bytes > 0 {
                        self.toast(
                            ToastKind::Error,
                            tf!(
                                "Not enough room on the cache disk: {} more needed.",
                                crate::format::bytes(short_bytes)
                            ),
                        );
                    }
                    // accepted: empty the field, unless something else was typed meanwhile
                    if let Some(Dialog::KeepOffline { drive, path, .. }) = &mut self.dialog
                        && *drive == id
                        && sent.as_ref() == Some(path)
                    {
                        path.clear();
                    }
                    self.keep_offline.insert(id, paths);
                }
                Ok(_) => {}
                Err(e) => self.fail(&id, &e),
            },
            (Pending::CompressOffline(id, on), r) => match r {
                Ok(ResponseBody::KeepOffline {
                    paths, compress, ..
                }) => {
                    self.show_compress_offline(&id, compress);
                    self.keep_offline.insert(id, paths);
                }
                Ok(_) => {}
                Err(e) => {
                    self.show_compress_offline(&id, !on);
                    self.fail(&id, &e);
                }
            },
            (Pending::ListTrash(id), r) => {
                self.busy.remove(&Busy::Trash(id.clone()));
                match r {
                    Ok(ResponseBody::Trash { entries }) => {
                        self.trash.insert(id, entries);
                    }
                    Ok(_) => {}
                    Err(e) => {
                        self.close_unlisted_trash();
                        self.fail(&id, &e);
                    }
                }
            }
            (Pending::RestoreTrash(drive, id), r) => {
                self.busy.remove(&Busy::Trash(drive.clone()));
                match r {
                    Ok(_) => {
                        if let Some(list) = self.trash.get_mut(&drive) {
                            let full = list.len() >= MAX_TRASH_LISTED;
                            list.retain(|e| e.id != id);
                            // a full listing has older files waiting behind it
                            if full {
                                self.busy.insert(Busy::Trash(drive.clone()));
                                self.request(
                                    RequestBody::ListTrash {
                                        drive: drive.clone(),
                                    },
                                    Pending::ListTrash(drive),
                                );
                            }
                        }
                        self.toast(
                            ToastKind::Success,
                            tr("The file was restored.").into_owned(),
                        );
                    }
                    Err(e) => self.fail(&drive, &e),
                }
            }
            (Pending::EmptyTrash(id), r) => {
                self.busy.remove(&Busy::Trash(id.clone()));
                match r {
                    Ok(_) => {
                        self.trash.insert(id, Vec::new());
                        self.toast(
                            ToastKind::Success,
                            tr("The recycle bin was emptied.").into_owned(),
                        );
                    }
                    Err(e) => self.fail(&id, &e),
                }
            }
            (Pending::VersionSettings(id), r) => self.on_version_settings(id, r),
            (Pending::SaveVersionSettings(id, settings), r) => {
                self.on_version_settings_saved(id, settings, r);
            }
            (Pending::ListVersions(id, offset), r) => self.on_version_list(id, offset, r),
            (Pending::ChangeVersion(id, restored), r) => self.on_version_changed(id, restored, r),
            (Pending::ListUnverified(id), r) => {
                self.busy.remove(&Busy::Unverified(id.clone()));
                match r {
                    Ok(ResponseBody::Unverified { paths }) => {
                        self.unverified.insert(id, paths);
                    }
                    Ok(_) => {}
                    Err(e) => self.fail(&id, &e),
                }
            }
            (Pending::Resolve(id, path, keep), r) => match r {
                Ok(_) => {
                    if let Some(list) = self.unverified.get_mut(&id) {
                        list.retain(|p| *p != path);
                    }
                    let text = if keep {
                        tf!("{} will be uploaded.", path)
                    } else {
                        tf!("{} went back to its last uploaded version.", path)
                    };
                    self.toast(ToastKind::Success, text);
                }
                Err(e) => self.fail(&id, &e),
            },
            (Pending::AvailableChats, r) => {
                self.busy.remove(&Busy::AvailableChats);
                match r {
                    Ok(ResponseBody::AvailableChats { chats }) => {
                        self.available_chats = chats;
                        self.available_chats_error = None;
                        self.available_chats_loaded = true;
                    }
                    Err(e) => {
                        let message = e.message().to_owned();
                        self.available_chats_error = Some(message.clone());
                        self.toast(ToastKind::Error, message);
                    }
                    Ok(_) => {}
                }
            }
            (Pending::ImportedChats, r) => {
                self.busy.remove(&Busy::ImportedChats);
                match r {
                    Ok(ResponseBody::ImportedChats { drives }) => {
                        self.imported_chats = drives;
                        self.imported_chats_loaded = true;
                    }
                    Err(e) => self.toast(ToastKind::Error, e.message().to_owned()),
                    Ok(_) => {}
                }
            }
            (Pending::FolderChannels(id), r) => {
                self.busy.remove(&Busy::FolderChannels(id.clone()));
                match r {
                    Ok(ResponseBody::FolderChannels { mappings, .. }) => {
                        self.folder_channels.insert(id, mappings);
                    }
                    Err(e) => self.fail(&id, &e),
                    Ok(_) => {}
                }
            }
            (Pending::ImportChat(id), r) => {
                self.busy.remove(&Busy::ChatImport(id));
                match r {
                    Ok(ResponseBody::ImportedChat(chat)) => {
                        self.selected_import_chats.remove(&chat.id);
                        if let Some(existing) =
                            self.imported_chats.iter_mut().find(|c| c.id == chat.id)
                        {
                            *existing = chat;
                        } else {
                            self.imported_chats.push(chat);
                            self.imported_chats.sort_by(|a, b| a.title.cmp(&b.title));
                        }
                    }
                    Err(e) => self.toast(ToastKind::Error, e.message().to_owned()),
                    Ok(_) => {}
                }
            }
            (Pending::RemoveImportedChat(id), r) => {
                self.busy.remove(&Busy::ChatRemoval(id));
                match r {
                    Ok(ResponseBody::Ack) => {
                        self.imported_chats.retain(|chat| chat.id != id);
                        self.chat_documents.remove(&id);
                        self.chat_documents_truncated.remove(&id);
                        self.chat_documents_error.remove(&id);
                        self.selected_import_chats.remove(&id);
                    }
                    Err(error) => self.toast(ToastKind::Error, error.message().to_owned()),
                    Ok(_) => {}
                }
            }
            (Pending::ChatDocuments(id), r) => {
                self.busy.remove(&Busy::ChatDocuments(id));
                // Signed out (or the chat removed) while the listing ran: nothing to show it on.
                if !self.imported_chats.iter().any(|chat| chat.id == id) {
                    return;
                }
                match r {
                    Ok(ResponseBody::ChatDocuments {
                        documents,
                        truncated,
                    }) => {
                        self.chat_documents_error.remove(&id);
                        if truncated {
                            self.chat_documents_truncated.insert(id);
                        } else {
                            self.chat_documents_truncated.remove(&id);
                        }
                        self.chat_documents.insert(id, documents);
                    }
                    Err(e) => {
                        // The card keeps the reason on screen; a toast alone is gone in seconds.
                        let message = e.message().to_owned();
                        self.toast(ToastKind::Error, message.clone());
                        self.chat_documents_error.insert(id, message);
                    }
                    Ok(_) => {
                        self.chat_documents_error.insert(
                            id,
                            "The agent sent an answer this window does not understand. Update TeleFS and try again."
                                .to_owned(),
                        );
                    }
                }
            }
            (Pending::ForgetSyncDevice(id), r) => {
                if let Err(e) = r {
                    self.card_errors.insert(id, e.message().to_owned());
                }
            }
            (Pending::SetDriveSync(id, enabled), r) => match r {
                Ok(body) => {
                    // the reply is the drive as it is now: a damaged setting is gone
                    if let ResponseBody::Drive(drive) = body {
                        self.upsert(drive);
                    }
                    if let Some(status) = self.sync.get_mut(&id) {
                        // what was checked while it was off says nothing about the other PCs
                        if enabled && !status.on {
                            status.remote_check_succeeded = false;
                            self.sync_unchecked.insert(id);
                        }
                        status.on = enabled;
                    }
                }
                Err(e) => {
                    self.card_errors.insert(id, e.message().to_owned());
                }
            },
            (Pending::SetSnapshotInterval(id, interval_secs), r) => {
                self.busy.remove(&Busy::SnapshotInterval(id.clone()));
                match r {
                    Ok(ResponseBody::Drive(drive)) => {
                        let schedule = match drive.snapshot_daily_at {
                            Some(minute) => tf!("daily at {}", format::time_of_day(minute)),
                            None => format::duration_secs(interval_secs),
                        };
                        let drive_is_daily = drive.snapshot_daily_at.is_some();
                        self.upsert(drive);
                        self.toast(
                            ToastKind::Success,
                            if drive_is_daily {
                                tf!("Snapshot schedule set to {}.", schedule)
                            } else {
                                tf!("Automatic backup frequency set to {}.", schedule)
                            },
                        );
                    }
                    Err(e) => self.fail(&id, &e),
                    Ok(_) => {}
                }
            }
            (Pending::SetFolderChannel(id), r) => {
                self.busy.remove(&Busy::FolderRoute(id.clone()));
                match r {
                    Ok(ResponseBody::FolderChannels { mappings, .. }) => {
                        self.folder_channels.insert(id.clone(), mappings);
                        if matches!(&self.dialog, Some(Dialog::FolderMapping { drive, .. }) if *drive == id)
                        {
                            self.dialog = None;
                        }
                    }
                    Err(e) => {
                        if let Some(Dialog::FolderMapping {
                            drive: dialog_drive,
                            error,
                            ..
                        }) = &mut self.dialog
                            && *dialog_drive == id
                        {
                            *error = Some(e.message().to_owned());
                        }
                        self.fail(&id, &e);
                    }
                    Ok(_) => {}
                }
            }
            (Pending::Snapshot(id), r) => {
                self.busy.remove(&Busy::Snapshot(id.clone()));
                match r {
                    Ok(ResponseBody::Snapshot(s)) => {
                        let text = tf!(
                            "Backup of {} saved to Telegram ({}).",
                            self.drive_name(&id),
                            format::bytes(s.size)
                        );
                        if let Some(drive) = self.drives.iter_mut().find(|drive| drive.id == id) {
                            drive.last_snapshot_at_ms = Some(s.published_at_ms);
                        }
                        self.snapshots.insert(id, s);
                        self.toast(ToastKind::Success, text);
                    }
                    Ok(_) => {}
                    Err(e) => {
                        self.fail(&id, &e);
                        if let Some(error) = self.card_errors.get(&id) {
                            self.backup_errors.insert(id, error.clone());
                        }
                    }
                }
            }
            (Pending::Restore(id), r) => {
                self.busy.remove(&Busy::Restore(id.clone()));
                let outcome_unknown = matches!(&r, Err(ReplyError::Transport(_)));
                if outcome_unknown {
                    self.restore_uncertain.insert(id.clone());
                } else {
                    self.restore_uncertain.remove(&id);
                }
                if !outcome_unknown
                    && matches!(&self.dialog, Some(Dialog::Restore { drive, .. }) if *drive == id)
                {
                    self.dialog = None;
                }
                match r {
                    Ok(_) => {
                        let text = tf!(
                            "{} was restored from its latest backup.",
                            self.drive_name(&id)
                        );
                        self.toast(ToastKind::Success, text);
                    }
                    Err(ReplyError::Transport(_)) => self.toast(
                        ToastKind::Error,
                        tf!(
                            "The result of restoring {} is unknown. Check the drive before trying again.",
                            self.drive_name(&id)
                        ),
                    ),
                    Err(e) => self.fail(&id, &e),
                }
            }
            (Pending::Logs, r) => {
                self.busy.remove(&Busy::Logs);
                match r {
                    Ok(ResponseBody::Logs { lines }) => self.show_logs(lines),
                    Ok(_) => {}
                    Err(e) => self.toast(ToastKind::Error, e.message().to_owned()),
                }
            }
            (Pending::LogsPoll, r) => {
                self.busy.remove(&Busy::LogsPoll);
                // nobody asked for it: a failure says nothing, and the next one tries again
                if let Ok(ResponseBody::Logs { lines }) = r
                    && !self.logs_held
                {
                    self.show_logs(lines);
                }
            }
            (Pending::Logout, r) => {
                self.busy.remove(&Busy::Logout);
                if self.dialog == Some(Dialog::Logout) {
                    self.dialog = None;
                }
                match r {
                    Ok(ResponseBody::Auth(a)) => self.set_auth(a),
                    Ok(_) => {}
                    Err(e) => self.toast(ToastKind::Error, e.message().to_owned()),
                }
            }
            (Pending::Shutdown, r) => {
                self.busy.remove(&Busy::Shutdown);
                match r {
                    Ok(_) => {
                        self.quitting = true;
                        self.effects.push(Effect::Quit);
                    }
                    Err(e) => self.toast(ToastKind::Error, e.message().to_owned()),
                }
            }
            (_, Err(ReplyError::Transport(m))) => self.toast(
                ToastKind::Error,
                tf!("The agent did not answer: {}", tr(&m)),
            ),
            // Other errors of background refreshes are not worth a popup.
            (_, _) => {}
        }
    }

    fn on_drive_reply(&mut self, p: Pending, r: Result<ResponseBody, ReplyError>) {
        let id = match &p {
            Pending::Mount(id)
            | Pending::Unmount(id)
            | Pending::UnmountForRestore(id)
            | Pending::Remove(id)
            | Pending::Delete(id)
            | Pending::ClearCache(id)
            | Pending::SetStorage(id, ..)
            | Pending::Unlock(id)
            | Pending::SetEncryption(id, _)
            | Pending::ChangePassword(id)
            | Pending::Recover(id) => id.clone(),
            _ => return,
        };
        self.busy.remove(&Busy::Drive(id.clone()));
        let name = self.drive_name(&id);
        let err = match r {
            Ok(body) => {
                let mut freed = 0;
                let encryption = matches!(p, Pending::SetEncryption(..));
                match body {
                    ResponseBody::Drive(d) => self.upsert(d),
                    ResponseBody::CacheCleared { freed_bytes } => freed = freed_bytes,
                    _ => {}
                }
                self.card_errors.remove(&id);
                if matches!(&p, Pending::UnmountForRestore(_)) {
                    self.dialog = Some(Dialog::Restore {
                        drive: id.clone(),
                        name: name.clone(),
                    });
                    self.toast(
                        ToastKind::Success,
                        tf!(
                            "{} is unmounted. Review the restore details to continue.",
                            name
                        ),
                    );
                    return;
                }
                let text = match p {
                    Pending::Mount(_) => match self.drive(&id).and_then(|d| d.mounted_at.clone()) {
                        Some(at) => tf!("{} is mounted at {}.", name, at),
                        None => tf!("{} is mounted.", name),
                    },
                    Pending::Unmount(_) => tf!("{} was unmounted.", name),
                    Pending::UnmountForRestore(_) => String::new(),
                    Pending::Remove(_) => {
                        self.forget_drive(&id);
                        tf!("{} was removed from this PC.", name)
                    }
                    Pending::Delete(_) => {
                        self.forget_drive(&id);
                        tf!("{} was deleted.", name)
                    }
                    Pending::SetStorage(_, options) => {
                        if let Some(d) = self.drives.iter_mut().find(|d| d.id == id) {
                            // saved by its own request, which may have been refused
                            let write_buffer_mb = d.options.write_buffer_mb;
                            let remember = d.options.remember_password;
                            let label = std::mem::take(&mut d.options.label);
                            d.options = *options;
                            d.options.label = label;
                            d.options.write_buffer_mb = write_buffer_mb;
                            d.options.remember_password = remember;
                        }
                        tr("Drive settings saved.").into_owned()
                    }
                    Pending::ClearCache(_) => tf!("Freed {}", crate::format::bytes(freed)),
                    Pending::Unlock(_) => tf!("{} is unlocked.", name),
                    Pending::SetEncryption(_, true) => {
                        tf!("New files on {} will be encrypted.", name)
                    }
                    Pending::SetEncryption(_, false) => tf!(
                        "New files on {} will not be encrypted. Encrypted files stay readable.",
                        name
                    ),
                    Pending::ChangePassword(_) => tf!("The password of {} was changed.", name),
                    Pending::Recover(_) => tf!(
                        "{} has its new password. Telegram gets it with the drive's next backup.",
                        name
                    ),
                    _ => String::new(),
                };
                self.close_drive_dialog(&id);
                if encryption {
                    // one message per drive: the newer state replaces the older one
                    let older = [
                        tf!("New files on {} will be encrypted.", name),
                        tf!(
                            "New files on {} will not be encrypted. Encrypted files stay readable.",
                            name
                        ),
                    ];
                    self.toasts.retain(|t| !older.contains(&t.text));
                }
                self.toast(ToastKind::Success, text);
                return;
            }
            Err(e) => e,
        };
        // Errors of a dialog's request stay in the dialog; others go to the card and a toast.
        let in_dialog = match (&p, &mut self.dialog) {
            (Pending::Delete(_), Some(Dialog::DeleteDrive { error, .. })) => {
                *error = Some(err.message().to_owned());
                true
            }
            (Pending::Unlock(_), Some(Dialog::Unlock { error, .. })) => {
                *error = Some(locked_or(&err, "Wrong password. Try again."));
                true
            }
            (Pending::SetEncryption(..), Some(Dialog::EnableEncryption { error, .. })) => {
                *error = Some(locked_or(
                    &err,
                    "That password does not open this drive's key.",
                ));
                true
            }
            (Pending::SetEncryption(_, false), Some(Dialog::DisableEncryption { .. }))
                if ENCRYPTED_FILES
                    .split_once("{}")
                    .is_some_and(|(start, _)| err.message().starts_with(start)) =>
            {
                self.encrypted_files_note = Some(localized_message(err.message()));
                true
            }
            (Pending::ChangePassword(_), Some(Dialog::ChangePassword { error, .. })) => {
                *error = Some(locked_or(&err, "The current password is not right."));
                true
            }
            (Pending::Recover(_), Some(Dialog::Recover { error, .. })) => {
                *error = Some(err.message().to_owned());
                true
            }
            (Pending::SetStorage(..), Some(Dialog::DriveSettings { error, .. })) => {
                *error = Some(err.message().to_owned());
                true
            }
            (
                Pending::UnmountForRestore(id),
                Some(Dialog::UnmountBeforeRestore { drive, error, .. }),
            ) if id == drive => {
                *error = Some(err.message().to_owned());
                true
            }
            _ => false,
        };
        // The password of a drive added from another device did not open it: it may be recovered.
        if in_dialog
            && matches!(p, Pending::SetEncryption(_, true))
            && matches!(&err, ReplyError::Server(b) if b.code == ErrorCode::Locked)
        {
            self.ask_recovery(id.clone());
        }
        if !in_dialog {
            self.close_drive_dialog(&id);
            self.fail(&id, &err);
            if err.message().to_ascii_lowercase().contains("winfsp") {
                self.effects.push(Effect::CheckEnvironment);
            }
        }
    }

    fn close_drive_dialog(&mut self, id: &str) {
        let matches = match &self.dialog {
            Some(
                Dialog::RemoveDrive { drive, .. }
                | Dialog::DeleteDrive { drive, .. }
                | Dialog::ClearCache { drive, .. }
                | Dialog::Trash { drive, .. }
                | Dialog::KeepOffline { drive, .. }
                | Dialog::WatchFolder { drive, .. }
                | Dialog::DriveSettings { drive, .. }
                | Dialog::Unlock { drive, .. }
                | Dialog::EnableEncryption { drive, .. }
                | Dialog::DisableEncryption { drive }
                | Dialog::ChangePassword { drive, .. }
                | Dialog::RemovePassword { drive, .. }
                | Dialog::Recover { drive, .. },
            ) => drive == id,
            Some(Dialog::Versions(view)) => view.drive == id,
            _ => false,
        };
        if matches {
            self.dialog = None;
        }
    }

    /// An action on a drive failed: keep the reason on its card and show it.
    fn fail(&mut self, id: &str, e: &ReplyError) {
        let msg = match e {
            ReplyError::Server(b) => localized_message(&b.message),
            ReplyError::Transport(m) => tf!("The agent did not answer: {}", tr(m)),
        };
        let text = tf!("{}: {}", self.drive_name(id), msg);
        self.card_errors.insert(id.to_owned(), msg);
        self.toast(ToastKind::Error, text);
    }
}

const HINT_REVEALS: &str = "The hint cannot contain the password.";

fn chosen_hint(typed: &mut SecretText) -> Option<Secret> {
    let text = typed.0.trim().to_owned();
    typed.clear();
    (!text.is_empty()).then(|| Secret::new(text))
}

/// `Locked` means a wrong password: say it plainly. Other errors keep the agent's words.
fn locked_or(e: &ReplyError, wrong_password: &str) -> String {
    match e {
        ReplyError::Server(b) if b.code == ErrorCode::Locked => tr(wrong_password).into_owned(),
        _ => e.message().to_owned(),
    }
}

/// Telegram's error names, in words people understand.
fn login_error(e: &ReplyError) -> String {
    let raw = e.message();
    let known = [
        (
            "PHONE_CODE_INVALID",
            "That code is not right. Use the latest code Telegram sent.",
        ),
        (
            "PHONE_CODE_EXPIRED",
            "That code expired. Start over to get a new one.",
        ),
        ("PASSWORD_HASH_INVALID", "Wrong password. Try again."),
        // the login e-mail and "send again"; after the PHONE_CODE_ names, which contain these
        (
            "EMAIL_VERIFY_EXPIRED",
            "That code expired. Start over to get a new one.",
        ),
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
            "SEND_CODE_UNAVAILABLE",
            "Telegram has no other way to send the code. Start over to try again.",
        ),
        (
            "PHONE_NUMBER_INVALID",
            "Telegram does not accept that phone number.",
        ),
        (
            "PHONE_NUMBER_BANNED",
            "Telegram has banned this phone number.",
        ),
        (
            "PHONE_NUMBER_UNOCCUPIED",
            "No Telegram account uses this number. Create one in the Telegram app first.",
        ),
        (
            "FLOOD",
            "Too many attempts. Wait a while before trying again.",
        ),
        (
            "API_ID",
            "This copy of TeleFS has no valid Telegram API key.",
        ),
    ];
    known
        .iter()
        .find(|(k, _)| raw.contains(k))
        .map_or_else(|| tr(raw).into_owned(), |(_, v)| tr(v).into_owned())
}

fn chat_kind_name(kind: telefs_ipc::protocol::ChatKind) -> &'static str {
    match kind {
        telefs_ipc::protocol::ChatKind::SavedMessages => "saved messages",
        telefs_ipc::protocol::ChatKind::Group => "group",
        telefs_ipc::protocol::ChatKind::Channel => "channel",
    }
}

/// A model wired to a backend: what the window runs every frame, and what tests drive.
pub struct Controller<B: Backend> {
    pub model: Model,
    pub backend: B,
}

impl<B: Backend> Controller<B> {
    pub fn new(model: Model, backend: B) -> Self {
        Self { model, backend }
    }

    /// Deliver what the agent sent and send what the model queued.
    pub fn pump(&mut self) {
        for msg in self.backend.drain() {
            self.model.handle(msg);
        }
        for (tag, body) in self.model.take_requests() {
            self.backend.send(tag, body);
        }
    }

    pub fn act(&mut self, a: Action) {
        self.model.act(a);
        self.pump();
    }
}

#[cfg(test)]
mod session_tests;
#[cfg(test)]
mod start_error_tests;
#[cfg(test)]
mod tests;

/// The path inside the drive for what the person typed or pasted: `T:\Trip` and `Trip` are
/// both `/Trip`. `None` for nothing.
fn drive_path(typed: &str) -> Option<String> {
    let typed = typed.trim().trim_matches('"');
    if typed.is_empty() {
        return None;
    }
    let typed = match typed.split_once(':') {
        Some((letter, rest)) if letter.len() == 1 => rest,
        _ => typed,
    };
    let joined = typed.replace('\\', "/");
    Some(format!("/{}", joined.trim_matches('/')))
}
