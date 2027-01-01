//! Messages. A request carries the protocol `v` and a client-chosen `id`; the response echoes
//! the id. Events are pushed on connections that sent `Subscribe`.

use serde::{Deserialize, Serialize};
use std::fmt;
use zeroize::{Zeroize, ZeroizeOnDrop};

pub const PROTOCOL_VERSION: u16 = 2;
/// How long the agent may spend asking for the latest release; a client waits a little longer.
pub const UPDATE_CHECK_BUDGET: std::time::Duration = std::time::Duration::from_secs(90);
/// How long the agent may spend preparing an update: release details, checksums and the
/// installer download. A client waits a little longer, so the agent's answer reaches it.
pub const UPDATE_PREPARE_BUDGET: std::time::Duration = std::time::Duration::from_secs(4 * 60);

/// Longest accepted string field (paths, names, messages).
pub const MAX_STRING: usize = 4096;
/// Why a backup of a synced drive was not made; the window knows its notice by this text.
pub const BACKUP_POSTPONED: &str = "backup postponed until this PC's changes are uploaded and sent to the other PCs; check Uploads for paused or failed files";
/// Longest accepted secret (phone, code, password).
pub const MAX_SECRET: usize = 256;
/// Most entries in any list.
pub const MAX_LIST: usize = 512;
/// Most log lines a client may ask for.
pub const MAX_LOG_LINES: u32 = 1000;
/// The most cleared ranges of the log that are remembered.
pub const MAX_CLEARED_RANGES: usize = 200;

/// The time a log line starts with, if it has one.
pub fn line_stamp(line: &str) -> Option<&str> {
    let first = line.split_whitespace().next()?;
    (first.len() == "2000-01-01T00:00:00.000000Z".len()
        && first.ends_with('Z')
        && first.contains('T'))
    .then_some(first)
}

/// The lines outside every `cleared` time range (both ends included). A line without a time of
/// its own goes with the one before.
pub fn uncleared<'a>(
    lines: impl IntoIterator<Item = &'a str>,
    cleared: &[(String, String)],
) -> Vec<&'a str> {
    let mut hidden = false;
    lines
        .into_iter()
        .filter(|line| {
            if let Some(at) = line_stamp(line) {
                hidden = cleared
                    .iter()
                    .any(|(from, to)| from.as_str() <= at && at <= to.as_str());
            }
            !hidden
        })
        .collect()
}
/// Size a drive shows in Windows, in binary units (what Explorer displays). It is only what the
/// system reports: the storage itself has no total limit.
pub const MIN_DRIVE_SIZE_BYTES: u64 = 1 << 30;
pub const MAX_DRIVE_SIZE_BYTES: u64 = 8 << 50;
pub const DEFAULT_DRIVE_SIZE_BYTES: u64 = 100 << 40;
/// Thumbnail and icon cache of a drive: 0 (off) up to 10 GB.
pub const MAX_PREVIEW_BYTES: u64 = 10_000_000_000;
/// Off until the user turns it on: preloading downloads from Telegram in the background.
pub const DEFAULT_PREVIEW_BYTES: u64 = 0;
pub const MIN_CACHE_LIMIT_BYTES: u64 = 1_000_000_000;
pub const MAX_CACHE_LIMIT_BYTES: u64 = 500_000_000_000;
pub const MIN_SNAPSHOT_INTERVAL_SECS: u64 = 3_600;
pub const MAX_SNAPSHOT_INTERVAL_SECS: u64 = 2_419_200;
pub const DEFAULT_SNAPSHOT_INTERVAL_SECS: u64 = 86_400;
pub const MIN_WRITE_BUFFER_MB: u16 = 8;
/// The wire's own bound; what a PC really allows is its physical memory (see `write_buffer`).
pub const MAX_WRITE_BUFFER_MB: u16 = u16::MAX;
pub const DEFAULT_WRITE_BUFFER_MB: u16 = 1024;
pub const UPLOAD_PART_SIZE_MB: u16 = 32;

/// How writes from the mounted filesystem are held until the remote confirms them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WriteMode {
    /// Keep the current disk-backed staging queue so a power loss can be recovered. Only when the
    /// person picks it: nothing else writes staged data to disk.
    SaferPowerLoss,
    /// Keep staged write blocks in a bounded RAM queue and stream them to storage. The default:
    /// edits not uploaded yet stay in RAM and are never written to disk.
    #[default]
    SaveSsd,
}

/// A value that must never be printed: `Debug` hides it, and it is wiped when dropped. It
/// serialises as a plain string.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

impl Zeroize for Secret {
    fn zeroize(&mut self) {
        self.0.zeroize();
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.zeroize();
    }
}

impl ZeroizeOnDrop for Secret {}

/// What of a drive can set a new password without the old one, as its channel and this PC have
/// it now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryInfo {
    /// A recovery key does.
    pub key: bool,
    /// This PC does, or takes part.
    pub this_pc: bool,
    /// Only the two together do.
    pub both: bool,
    /// The key in use was never confirmed as written down: its answer may have been lost.
    #[serde(default)]
    pub unconfirmed: bool,
}

/// A change to how a drive's password can be recovered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryChange {
    /// Make a recovery key, in place of any before.
    NewKey,
    RemoveKey,
    TrustThisPc(bool),
    /// Require the recovery key and this PC together, or either alone.
    RequireBoth(bool),
}

/// Setting or turning off encryption on a drive whose password was removed.
pub const PASSWORD_REMOVED: &str = "this drive's password was removed and cannot be set again";
/// A call that needs a password, on a drive that has none to change or remove.
pub const NO_PASSWORD: &str = "the drive has no password";

/// Opaque drive identifier chosen by the agent: 1..=64 of `[a-z0-9-]`.
pub type DriveId = String;

pub fn valid_drive_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn valid_folder_component(name: &str) -> bool {
    if name.is_empty()
        || name.encode_utf16().count() > 255
        || name.chars().any(|c| c < ' ' || "<>:\"/\\|?*".contains(c))
        || name.ends_with('.')
        || name.ends_with(' ')
    {
        return false;
    }
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let upper = stem.to_uppercase();
    if matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return false;
    }
    let mut chars = upper.chars();
    let prefix: String = chars.by_ref().take(3).collect();
    !(matches!(prefix.as_str(), "COM" | "LPT")
        && matches!(
            chars.next(),
            Some('1'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}')
        )
        && chars.next().is_none())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub v: u16,
    pub id: u64,
    pub body: RequestBody,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetentionUnit {
    Days,
    Weeks,
    /// 30 days.
    Months,
}

/// Cached files not opened for this long are dropped from the read cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheRetention {
    pub amount: u16,
    pub unit: RetentionUnit,
}

pub const MAX_RETENTION_AMOUNT: u16 = 999;

impl Default for CacheRetention {
    fn default() -> Self {
        Self {
            amount: 30,
            unit: RetentionUnit::Days,
        }
    }
}

impl CacheRetention {
    pub fn duration(self) -> std::time::Duration {
        let days = match self.unit {
            RetentionUnit::Days => 1,
            RetentionUnit::Weeks => 7,
            RetentionUnit::Months => 30,
        };
        std::time::Duration::from_secs(u64::from(self.amount) * days * 24 * 3600)
    }

    fn validate(self) -> Result<(), String> {
        if (1..=MAX_RETENTION_AMOUNT).contains(&self.amount) {
            Ok(())
        } else {
            Err(format!(
                "Cache retention must be between 1 and {MAX_RETENTION_AMOUNT}."
            ))
        }
    }
}

/// Mount options of a drive (a drive = volume + mount point + options).
fn default_read_cache() -> bool {
    true
}

fn default_drive_size_bytes() -> u64 {
    DEFAULT_DRIVE_SIZE_BYTES
}

fn default_preview_limit() -> u64 {
    DEFAULT_PREVIEW_BYTES
}

fn check_preview_limit(bytes: u64) -> Result<(), String> {
    if bytes <= MAX_PREVIEW_BYTES {
        Ok(())
    } else {
        Err("The thumbnail cache can use at most 10 GB.".into())
    }
}

fn check_drive_size(bytes: u64) -> Result<(), String> {
    if (MIN_DRIVE_SIZE_BYTES..=MAX_DRIVE_SIZE_BYTES).contains(&bytes) {
        Ok(())
    } else {
        Err("The drive size must be between 1 GB and 8 PB.".into())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveOptions {
    /// `"X:"` or an empty directory path.
    pub mount_point: String,
    pub label: String,
    /// Local cache limit in bytes.
    pub cache_limit: u64,
    /// No size limit: only the disk's free-space reserve bounds the cache. `cache_limit` is
    /// kept for when a limit is chosen again.
    #[serde(default)]
    pub cache_unlimited: bool,
    #[serde(default)]
    pub cache_retention: CacheRetention,
    /// Keep downloaded blocks for later reads.
    #[serde(default = "default_read_cache")]
    pub read_cache: bool,
    /// Optional base folder for this drive's local cache; the agent uses a drive-specific child.
    #[serde(default)]
    pub cache_dir: Option<String>,
    /// Mount automatically when the agent starts.
    pub auto_mount: bool,
    /// Size shown by Windows; see [`DEFAULT_DRIVE_SIZE_BYTES`].
    #[serde(default = "default_drive_size_bytes")]
    pub size_bytes: u64,
    /// Thumbnail and icon cache limit in bytes; 0 is off.
    #[serde(default = "default_preview_limit")]
    pub preview_limit: u64,
    /// This drive's RAM write buffer in MiB; `None` follows the setting for all drives.
    #[serde(default)]
    pub write_buffer_mb: Option<u16>,
    /// Keep this encrypted drive's password in the PC's secret store, so it opens after a
    /// restart without asking. Off by default.
    #[serde(default)]
    pub remember_password: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddDrive {
    pub name: String,
    /// Where the remote volume lives: `Some(channel id)` to adopt an existing marked channel, `None` to create one.
    pub channel: Option<i64>,
    pub options: DriveOptions,
}

/// Longest Explorer volume label, in bytes.
pub const MAX_LABEL_BYTES: usize = 32;

/// A drive name as an Explorer volume label: cut to [`MAX_LABEL_BYTES`] between characters.
pub fn volume_label(name: &str) -> String {
    let mut end = name.len().min(MAX_LABEL_BYTES);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name[..end].trim_end().to_owned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatKind {
    SavedMessages,
    Group,
    Channel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatInfo {
    /// Opaque identifier returned by the Telegram adapter.
    pub id: i64,
    pub title: String,
    pub kind: ChatKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedChatInfo {
    pub id: i64,
    pub title: String,
    pub kind: ChatKind,
    /// What was chosen when importing; chats imported before there was a choice bring everything.
    #[serde(default)]
    pub options: ChatImportOptions,
}

/// Which files of a chat are brought in, and from when.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatImportOptions {
    pub photos: bool,
    pub videos: bool,
    pub other: bool,
    /// Unix seconds: older messages are left out. Fixed at import time.
    pub since: Option<i64>,
}

impl Default for ChatImportOptions {
    fn default() -> Self {
        Self {
            photos: true,
            videos: true,
            other: true,
            since: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatDocumentInfo {
    pub message_id: i32,
    pub name: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderChannelInfo {
    pub folder: String,
    pub chat_id: i64,
    pub channel_id: i64,
    #[serde(default)]
    pub remote_file_count: u64,
    #[serde(default)]
    pub sync_state: FolderSyncState,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderSyncState {
    #[default]
    Syncing,
    Synced,
    Error,
}

/// A folder of this PC whose new and changed files are sent to a drive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchFolder {
    pub path: String,
    /// Delete each original once the drive holds it and its file list is backed up.
    #[serde(default)]
    pub remove_originals: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum RequestBody {
    Status,
    /// Manually query the latest stable GitHub release for TeleFS.
    CheckForUpdates,
    /// Download and checksum the installer for a release already shown to the person.
    PrepareUpdate {
        version: String,
    },
    ListDrives,
    AddDrive(AddDrive),
    RemoveDrive {
        drive: DriveId,
    },
    /// What the confirmation of [`RequestBody::DeleteDrive`] has to say.
    DeleteDriveInfo {
        drive: DriveId,
    },
    /// Delete the drive's own channel on Telegram, then this PC's copy. There is no undo.
    DeleteDrive {
        drive: DriveId,
        /// The drive's name as the person typed it; the agent checks it again.
        name: String,
    },
    /// Give a drive another name: in the app, as its Explorer label and on its Telegram channel.
    RenameDrive {
        drive: DriveId,
        name: String,
    },
    Mount {
        drive: DriveId,
    },
    Unmount {
        drive: DriveId,
    },
    AuthStatus,
    AuthStartQr,
    AuthRequestCode {
        phone: Secret,
    },
    AuthSubmitCode {
        code: Secret,
    },
    AuthSubmitPassword {
        password: Secret,
    },
    AuthLogout,
    /// How the login code being waited for was sent.
    AuthCodeInfo,
    /// Send the login code again, the next way Telegram offers.
    AuthResendCode,
    /// The e-mail to set up when Telegram requires one to sign in.
    AuthLoginEmail {
        email: Secret,
    },
    /// The code Telegram sent to that e-mail.
    AuthConfirmLoginEmail {
        code: Secret,
    },
    Transfers {
        drive: Option<DriveId>,
    },
    /// Read the upload jobs and part-level progress for mounted drives.
    UploadProgress {
        drive: Option<DriveId>,
    },
    /// One page of the files of a package of small files, in the order they were copied.
    UploadPackFiles {
        drive: DriveId,
        pack: u64,
        offset: u64,
    },
    /// Cancel a queued or active upload by deleting its drive entry.
    CancelUpload {
        drive: DriveId,
        path: String,
    },
    /// Cancel a queued or active upload only when its node and publication still match.
    CancelUploadExact {
        drive: DriveId,
        path: String,
        node: u64,
        publication_id: [u8; 16],
    },
    /// Pause or resume one upload only while the selected publication still matches.
    SetUploadPaused {
        drive: DriveId,
        path: String,
        node: u64,
        publication_id: [u8; 16],
        paused: bool,
    },
    /// Pause all active uploads on one drive, or across all mounted drives.
    PauseAllUploads {
        drive: Option<DriveId>,
    },
    /// Resume all paused uploads on one drive, or across all mounted drives.
    /// The user has seen the list of lost files.
    DismissLostFiles {
        drive: DriveId,
    },
    ResumeAllUploads {
        drive: Option<DriveId>,
    },
    /// Resume every paused file of one package of small files.
    ResumeUploadPack {
        drive: DriveId,
        pack: u64,
    },
    /// Cancel everything not sent yet on one drive, or across all mounted drives.
    CancelAllUploads {
        drive: Option<DriveId>,
    },
    ListUnverified {
        drive: DriveId,
    },
    ResolveUnverified {
        drive: DriveId,
        path: String,
        keep: bool,
    },
    /// The files in a mounted drive's recycle bin.
    ListTrash {
        drive: DriveId,
    },
    /// Put one of them back where it was; nothing there is replaced.
    RestoreTrash {
        drive: DriveId,
        id: u64,
    },
    /// Delete everything in the recycle bin for good.
    EmptyTrash {
        drive: DriveId,
    },
    /// What a mounted drive keeps when a file's content changes.
    GetVersionSettings {
        drive: DriveId,
    },
    SetVersionSettings {
        drive: DriveId,
        settings: VersionSettings,
    },
    /// Earlier versions on a mounted drive, newest first, [`VERSIONS_PAGE`] from `offset` on.
    ListVersions {
        drive: DriveId,
        offset: u64,
    },
    /// Give a file the content of a version again; what it holds now becomes a version.
    RestoreVersion {
        drive: DriveId,
        id: u64,
    },
    /// Delete one version for good.
    DeleteVersion {
        drive: DriveId,
        id: u64,
    },
    GetCacheOptions {
        drive: DriveId,
    },
    /// Drop the drive's clean read cache (mounted drives only). Pending uploads are kept.
    ClearCache {
        drive: DriveId,
    },
    /// Mark (or unmark) a file or folder of a mounted drive to stay downloaded.
    SetKeepOffline {
        drive: DriveId,
        path: String,
        keep: bool,
    },
    ListKeepOffline {
        drive: DriveId,
    },
    /// Store the drive's offline copies compressed on disk, or not.
    SetOfflineCompression {
        drive: DriveId,
        on: bool,
    },
    /// Watch a folder of this PC into a drive, or (`None`) stop.
    SetWatchFolder {
        drive: DriveId,
        folder: Option<WatchFolder>,
    },
    GetWatchFolder {
        drive: DriveId,
    },
    SetCacheOptions {
        drive: DriveId,
        cache_limit: u64,
    },
    SetStorageOptions {
        drive: DriveId,
        cache_limit: u64,
        read_cache: bool,
        cache_dir: Option<String>,
        #[serde(default)]
        cache_unlimited: bool,
        #[serde(default)]
        cache_retention: CacheRetention,
        /// `None` keeps the drive's size.
        #[serde(default)]
        size_bytes: Option<u64>,
        /// `None` keeps the drive's thumbnail cache limit.
        #[serde(default)]
        preview_limit: Option<u64>,
    },
    /// Set one drive's own RAM write buffer; `None` puts it back on the setting for all drives.
    SetDriveWriteBuffer {
        drive: DriveId,
        write_buffer_mb: Option<u16>,
    },
    /// The saved proxy, without its password.
    GetProxy,
    /// Keep a proxy and put every connection behind it at once.
    SetProxy {
        proxy: crate::proxy::ProxyForm,
    },
    /// Whether Telegram answers through this proxy, which is not saved.
    TestProxy {
        proxy: crate::proxy::ProxyForm,
    },
    /// Whether there is internet while Telegram does not answer, without a proxy.
    CheckTelegram,
    /// The speed limits for all drives together.
    GetSpeedLimits,
    /// Keep new speed limits; they also hold transfers already going on.
    SetSpeedLimits {
        limits: crate::speed::SpeedSettings,
    },
    SetRememberPassword {
        drive: DriveId,
        remember: bool,
    },
    SetWriteMode {
        mode: WriteMode,
        buffer_limit_mb: u16,
        /// Sent by older windows. Ignored: parts are always [`UPLOAD_PART_SIZE_MB`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        upload_part_size_mb: Option<u16>,
    },
    /// Turn block encryption on (creates the key under `password`) or off for new uploads.
    SetEncryption {
        drive: DriveId,
        enabled: bool,
        password: Secret,
        /// Kept in the clear to remember the password by; may not contain it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hint: Option<Secret>,
    },
    /// Delete the files only the drive's key can read, then turn encryption off.
    RemoveEncryptedFiles {
        drive: DriveId,
    },
    ChangePassword {
        drive: DriveId,
        old: Secret,
        new: Secret,
        /// The new password's hint; without one the old hint is taken away.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hint: Option<Secret>,
    },
    /// Take the password off the drive: old files stay sealed and open without it, new ones
    /// are not encrypted. Needs the current password, whether or not the drive is unlocked.
    RemovePassword {
        drive: DriveId,
        password: Secret,
    },
    /// Unlock an encrypted drive so it can be mounted.
    UnlockDrive {
        drive: DriveId,
        password: Secret,
    },
    /// What of the drive can set a new password without the old one.
    GetRecovery {
        drive: DriveId,
    },
    /// Every set-up needs the current password.
    SetRecovery {
        drive: DriveId,
        password: Secret,
        change: RecoveryChange,
    },
    /// The person wrote down the key a change made.
    ConfirmRecoveryKey {
        drive: DriveId,
    },
    /// Whether this PC holds half of a required pair, as it knows without the channel: asked
    /// before the drive is removed.
    RecoveryHeld {
        drive: DriveId,
    },
    /// Set a new password without the old one and unlock the drive: with the recovery key, with
    /// this PC (`key` is `None`), or both.
    RecoverDrive {
        drive: DriveId,
        key: Option<Secret>,
        new: Secret,
    },
    /// Publish a catalog snapshot to the remote now.
    SnapshotNow {
        drive: DriveId,
    },
    /// Restore the newest remote catalog snapshot into a stopped drive.
    RestoreCatalog {
        drive: DriveId,
    },
    /// Set the interval for automatic remote catalog snapshots.
    SetSnapshotInterval {
        drive: DriveId,
        interval_secs: u64,
        /// Minutes after local midnight: sync once a day at that time instead of on the
        /// interval.
        #[serde(default)]
        daily_at: Option<u16>,
    },
    /// Keep this drive in step with the other PCs that mount it (they all need this on).
    SetDriveSync {
        drive: DriveId,
        enabled: bool,
    },
    /// Stop waiting for a PC that will not come back to a synced drive.
    ForgetSyncDevice {
        drive: DriveId,
        device: String,
    },
    /// Bind a first-level folder to an existing selected Telegram channel; `null` removes the binding.
    SetFolderChannel {
        drive: DriveId,
        folder: String,
        chat_id: Option<i64>,
    },
    /// Current folder-to-channel bindings for one drive.
    ListFolderChannels {
        drive: DriveId,
    },
    /// Explicitly list dialogs the user may choose to import as read-only drives.
    ListAvailableChats,
    /// Explicitly import one selected dialog as a local read-only drive listing.
    ImportChat {
        chat_id: i64,
        #[serde(default)]
        options: ChatImportOptions,
    },
    /// Remove one selected chat from this PC and hide its local read-only folder views.
    RemoveImportedChat {
        chat_id: i64,
    },
    /// List selected dialogs already imported on this PC.
    ListImportedChats,
    /// Read-only listing of documents in one explicitly imported dialog.
    ListImportedChatDocuments {
        chat_id: i64,
    },
    /// The last `max_lines` log lines outside the `cleared` time ranges.
    Diagnostics {
        max_lines: u32,
        #[serde(default)]
        cleared: Vec<(String, String)>,
    },
    /// Upload a file or folder of this PC straight into a drive, without copying it to the
    /// local cache first. Returns at once; follow it with `ImportStatus`.
    ImportPath {
        drive: DriveId,
        /// A file or folder on this PC.
        source: String,
        /// Where it goes in the drive, e.g. `/Backups/film.mkv`.
        dest: String,
        /// Replace a file of the same name that has no unconfirmed changes.
        replace: bool,
    },
    ImportStatus {
        id: u64,
    },
    /// Stop an import between parts; nothing of it is published.
    CancelImport {
        id: u64,
    },
    Subscribe,
    Shutdown,
}

impl RequestBody {
    /// Field limits. Called by the server before anything is acted upon.
    pub fn validate(&self) -> Result<(), String> {
        use RequestBody::*;
        let s = |name: &str, v: &str, max: usize| {
            if v.len() > max {
                Err(format!("{name} is longer than {max} bytes"))
            } else {
                Ok(())
            }
        };
        let d = |v: &str| {
            if valid_drive_id(v) {
                Ok(())
            } else {
                Err("invalid drive id".to_string())
            }
        };
        match self {
            AddDrive(a) => {
                s("name", &a.name, 128)?;
                s("mount_point", &a.options.mount_point, MAX_STRING)?;
                s("label", &a.options.label, 32)?;
                if !(MIN_CACHE_LIMIT_BYTES..=MAX_CACHE_LIMIT_BYTES).contains(&a.options.cache_limit)
                {
                    return Err("Cache limit must be between 1 and 500 GB.".into());
                }
                a.options.cache_retention.validate()?;
                check_drive_size(a.options.size_bytes)?;
                check_preview_limit(a.options.preview_limit)?;
                if let Some(path) = &a.options.cache_dir {
                    s("cache folder", path, MAX_STRING)?;
                    if path.trim().is_empty() {
                        return Err("cache folder is empty".into());
                    }
                }
                if a.name.trim().is_empty() {
                    return Err("name is empty".into());
                }
                if a.options.mount_point.trim().is_empty() {
                    return Err("mount_point is empty".into());
                }
                Ok(())
            }
            RemoveDrive { drive }
            | DeleteDriveInfo { drive }
            | SetRememberPassword { drive, .. }
            | Mount { drive }
            | Unmount { drive }
            | ListUnverified { drive }
            | ListTrash { drive }
            | RestoreTrash { drive, .. }
            | EmptyTrash { drive }
            | GetVersionSettings { drive }
            | SetVersionSettings { drive, .. }
            | ListVersions { drive, .. }
            | RestoreVersion { drive, .. }
            | DeleteVersion { drive, .. }
            | GetCacheOptions { drive }
            | ClearCache { drive }
            | ListKeepOffline { drive }
            | SetOfflineCompression { drive, .. }
            | GetWatchFolder { drive }
            | SnapshotNow { drive }
            | RestoreCatalog { drive } => d(drive),
            ImportChat { options, .. } if !(options.photos || options.videos || options.other) => {
                Err("nothing was chosen to import".into())
            }
            ImportChat { chat_id, .. }
            | RemoveImportedChat { chat_id }
            | ListImportedChatDocuments { chat_id } => {
                if *chat_id == 0 {
                    Err("chat_id is zero".into())
                } else {
                    Ok(())
                }
            }
            RenameDrive { drive, name } => {
                d(drive)?;
                s("name", name, 128)?;
                if name.trim().is_empty() {
                    return Err("name is empty".into());
                }
                Ok(())
            }
            SetDriveSync { drive, .. } => d(drive),
            DeleteDrive { drive, name } => {
                d(drive)?;
                s("name", name, 128)
            }
            ForgetSyncDevice { drive, device } => {
                d(drive)?;
                s("device", device, 128)
            }
            SetSnapshotInterval {
                drive,
                interval_secs,
                daily_at,
            } => {
                d(drive)?;
                if daily_at.is_some_and(|minute| minute >= 24 * 60) {
                    return Err("the sync time must be within one day".into());
                }
                if !(MIN_SNAPSHOT_INTERVAL_SECS..=MAX_SNAPSHOT_INTERVAL_SECS)
                    .contains(interval_secs)
                {
                    Err(format!(
                        "snapshot interval must be between {MIN_SNAPSHOT_INTERVAL_SECS} and {MAX_SNAPSHOT_INTERVAL_SECS} seconds"
                    ))
                } else {
                    Ok(())
                }
            }
            ListFolderChannels { drive } => d(drive),
            SetFolderChannel { drive, folder, .. } => {
                d(drive)?;
                s("folder", folder, MAX_STRING)?;
                let first = folder.strip_prefix('/').unwrap_or_default();
                if !folder.starts_with('/')
                    || first.is_empty()
                    || first.contains('/')
                    || first == "."
                    || first == ".."
                    || first.eq_ignore_ascii_case("Telegram")
                    || !valid_folder_component(first)
                {
                    Err("folder must be one top-level directory outside /Telegram".into())
                } else {
                    Ok(())
                }
            }
            SetWatchFolder { drive, folder } => {
                d(drive)?;
                match folder {
                    Some(folder) => s("folder", &folder.path, MAX_STRING),
                    None => Ok(()),
                }
            }
            SetKeepOffline { drive, path, .. } => {
                d(drive)?;
                s("path", path, MAX_STRING)
            }
            SetCacheOptions { drive, cache_limit } => {
                d(drive)?;
                if !(MIN_CACHE_LIMIT_BYTES..=MAX_CACHE_LIMIT_BYTES).contains(cache_limit) {
                    return Err("Cache limit must be between 1 and 500 GB.".into());
                }
                Ok(())
            }
            SetStorageOptions {
                drive,
                cache_limit,
                cache_dir,
                cache_retention,
                size_bytes,
                preview_limit,
                ..
            } => {
                d(drive)?;
                cache_retention.validate()?;
                if let Some(bytes) = size_bytes {
                    check_drive_size(*bytes)?;
                }
                if let Some(bytes) = preview_limit {
                    check_preview_limit(*bytes)?;
                }
                if !(MIN_CACHE_LIMIT_BYTES..=MAX_CACHE_LIMIT_BYTES).contains(cache_limit) {
                    return Err("Cache limit must be between 1 and 500 GB.".into());
                }
                if let Some(path) = cache_dir {
                    s("cache folder", path, MAX_STRING)?;
                    if path.trim().is_empty() {
                        return Err("cache folder is empty".into());
                    }
                }
                Ok(())
            }
            SetDriveWriteBuffer {
                drive,
                write_buffer_mb,
            } => {
                d(drive)?;
                if write_buffer_mb.is_some_and(|mb| mb < MIN_WRITE_BUFFER_MB) {
                    return Err(format!(
                        "RAM write buffer must be at least {MIN_WRITE_BUFFER_MB} MB."
                    ));
                }
                Ok(())
            }
            SetProxy { proxy } => proxy.validate(proxy.enabled).map_err(Into::into),
            TestProxy { proxy } => proxy.validate(true).map_err(Into::into),
            SetSpeedLimits { limits } => limits.validate(),
            SetWriteMode {
                buffer_limit_mb, ..
            } => {
                if !(MIN_WRITE_BUFFER_MB..=MAX_WRITE_BUFFER_MB).contains(buffer_limit_mb) {
                    Err(format!(
                        "RAM write buffer must be between {MIN_WRITE_BUFFER_MB} and {MAX_WRITE_BUFFER_MB} MB."
                    ))
                } else {
                    Ok(())
                }
            }
            Transfers { drive }
            | UploadProgress { drive }
            | PauseAllUploads { drive }
            | ResumeAllUploads { drive }
            | CancelAllUploads { drive } => drive.as_deref().map_or(Ok(()), d),
            UploadPackFiles { drive, .. }
            | ResumeUploadPack { drive, .. }
            | DismissLostFiles { drive } => d(drive),
            CancelUpload { drive, path } => {
                d(drive)?;
                s("path", path, MAX_STRING)?;
                let mut components = path.split('/');
                if !path.starts_with('/')
                    || path == "/"
                    || components.next() != Some("")
                    || components.any(|part| part.is_empty() || part == "." || part == "..")
                {
                    Err(
                        "upload path must be a non-root absolute path without dot components"
                            .into(),
                    )
                } else {
                    Ok(())
                }
            }
            CancelUploadExact {
                drive, path, node, ..
            } => {
                d(drive)?;
                s("path", path, MAX_STRING)?;
                if *node == 0 {
                    return Err("upload node must be nonzero".into());
                }
                let mut components = path.split('/');
                if !path.starts_with('/')
                    || path == "/"
                    || components.next() != Some("")
                    || components.any(|part| part.is_empty() || part == "." || part == "..")
                {
                    Err(
                        "upload path must be a non-root absolute path without dot components"
                            .into(),
                    )
                } else {
                    Ok(())
                }
            }
            SetUploadPaused {
                drive, path, node, ..
            } => {
                d(drive)?;
                s("path", path, MAX_STRING)?;
                if *node == 0 {
                    return Err("upload node must be nonzero".into());
                }
                let mut components = path.split('/');
                if !path.starts_with('/')
                    || path == "/"
                    || components.next() != Some("")
                    || components.any(|part| part.is_empty() || part == "." || part == "..")
                {
                    Err(
                        "upload path must be a non-root absolute path without dot components"
                            .into(),
                    )
                } else {
                    Ok(())
                }
            }
            ResolveUnverified { drive, path, .. } => {
                d(drive)?;
                s("path", path, MAX_STRING)
            }
            AuthRequestCode { phone } => s("phone", phone.expose(), 32),
            AuthSubmitCode { code } => s("code", code.expose(), 16),
            AuthSubmitPassword { password } => s("password", password.expose(), MAX_SECRET),
            AuthLoginEmail { email } => s("email", email.expose(), 254),
            AuthConfirmLoginEmail { code } => s("code", code.expose(), 16),
            SetEncryption {
                drive,
                password,
                hint,
                ..
            } => {
                d(drive)?;
                s("password", password.expose(), MAX_SECRET)?;
                s("hint", hint.as_ref().map_or("", |h| h.expose()), MAX_SECRET)
            }
            UnlockDrive { drive, password } | RemovePassword { drive, password } => {
                d(drive)?;
                s("password", password.expose(), MAX_SECRET)
            }
            RemoveEncryptedFiles { drive }
            | GetRecovery { drive }
            | ConfirmRecoveryKey { drive }
            | RecoveryHeld { drive } => d(drive),
            SetRecovery {
                drive, password, ..
            } => {
                d(drive)?;
                s("password", password.expose(), MAX_SECRET)
            }
            RecoverDrive { drive, key, new } => {
                d(drive)?;
                s("key", key.as_ref().map_or("", |k| k.expose()), MAX_SECRET)?;
                s("new", new.expose(), MAX_SECRET)
            }
            ChangePassword {
                drive,
                old,
                new,
                hint,
            } => {
                d(drive)?;
                s("hint", hint.as_ref().map_or("", |h| h.expose()), MAX_SECRET)?;
                s("old", old.expose(), MAX_SECRET)?;
                s("new", new.expose(), MAX_SECRET)
            }
            Diagnostics { max_lines, .. } if *max_lines > MAX_LOG_LINES => {
                Err(format!("max_lines is above {MAX_LOG_LINES}"))
            }
            Diagnostics { cleared, .. }
                if cleared.len() > MAX_CLEARED_RANGES
                    || cleared.iter().any(|(a, b)| a.len().max(b.len()) > 32) =>
            {
                Err("cleared is too large".into())
            }
            ImportPath {
                drive,
                source,
                dest,
                ..
            } => {
                d(drive)?;
                s("source", source, MAX_STRING)?;
                s("dest", dest, MAX_STRING)?;
                if source.is_empty() || !dest.starts_with('/') {
                    Err("an import needs a source path and a destination starting with /".into())
                } else {
                    Ok(())
                }
            }
            ImportStatus { .. } | CancelImport { .. } => Ok(()),
            PrepareUpdate { version } => {
                s("version", version, 32)?;
                if version.is_empty() {
                    Err("A release version is required.".into())
                } else {
                    Ok(())
                }
            }
            Status
            | GetProxy
            | CheckTelegram
            | GetSpeedLimits
            | CheckForUpdates
            | ListDrives
            | AuthStatus
            | AuthStartQr
            | AuthLogout
            | AuthCodeInfo
            | AuthResendCode
            | ListAvailableChats
            | ListImportedChats
            | Diagnostics { .. }
            | Subscribe
            | Shutdown => Ok(()),
        }
    }

    /// Validation for requests crossing the IPC boundary. The old path-only cancel remains
    /// decodable for diagnostics, but it cannot authorize deletion of a drive entry.
    pub fn validate_for_wire(&self) -> Result<(), String> {
        self.validate()?;
        if matches!(self, Self::CancelUpload { .. }) {
            return Err("upload cancellation requires a node and publication identity".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    BadRequest,
    VersionMismatch,
    NotFound,
    Conflict,
    /// Not logged in to Telegram.
    Unauthenticated,
    /// Encrypted drive that is not unlocked, or a wrong password.
    Locked,
    Unsupported,
    TooLarge,
    Internal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
}

impl ErrorBody {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        let mut message: String = message.into();
        if message.len() > MAX_STRING {
            let mut end = MAX_STRING;
            while !message.is_char_boundary(end) {
                end -= 1;
            }
            message.truncate(end);
        }
        Self { code, message }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Response {
    pub v: u16,
    pub id: u64,
    pub body: Result<ResponseBody, ErrorBody>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriveState {
    Stopped,
    /// Encrypted and waiting for its password.
    Locked,
    Mounted,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveInfo {
    pub id: DriveId,
    pub name: String,
    pub state: DriveState,
    pub options: DriveOptions,
    pub encrypted: bool,
    pub snapshot_interval_secs: u64,
    #[serde(default)]
    pub snapshot_daily_at: Option<u16>,
    /// Unix milliseconds of the most recently published catalog snapshot, if known locally.
    #[serde(default)]
    pub last_snapshot_at_ms: Option<i64>,
    /// Mount point actually in use while mounted (`*:` resolves to a letter).
    pub mounted_at: Option<String>,
    pub last_error: Option<String>,
    /// An unmount was refused or is unfinished: the drive's background work (sync and
    /// backups) has stopped, and unmounting again is what finishes it.
    #[serde(default)]
    pub partly_unmounted: bool,
    /// The saved sync setting holds no setting: the drive does not mount and sync does not run.
    /// Turning sync off removes the file.
    #[serde(default)]
    pub sync_setting_damaged: bool,
    /// What the person wrote to remember the drive's password by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password_hint: Option<String>,
    /// The drive's password was removed: it opens without one, `encrypted` stays true.
    #[serde(default)]
    pub password_removed: bool,
    /// Files a restart lost because they were only in memory, until the user dismisses them.
    #[serde(default)]
    pub lost: Box<LostFiles>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LostFiles {
    /// The first of them; `total` counts them all.
    pub paths: Vec<String>,
    pub total: u64,
}

/// Where Telegram sends a login code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodeVia {
    App,
    Sms,
    Call,
    Email,
    EmailSetup,
    EmailSetupSent,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeDelivery {
    pub via: CodeVia,
    /// What sending it again would use; `None` when it cannot be sent again.
    pub next: Option<CodeVia>,
    /// Seconds after sending before it may be sent again.
    pub wait_secs: u32,
}

/// Login state. The QR url carries a login token: it is a `Secret`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AuthInfo {
    LoggedOut,
    QrPending {
        url: Secret,
        expires: i64,
    },
    CodeSent,
    PasswordRequired {
        hint: Option<String>,
    },
    LoggedIn,
    /// A saved login exists but could not be checked yet (Telegram is unreachable); the agent
    /// keeps trying. Not a signed-out state: nothing should ask for a login.
    Checking,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusInfo {
    pub protocol: u16,
    pub agent_version: String,
    pub uptime_secs: u64,
    pub auth: AuthInfo,
    pub drives: u32,
    pub mounted: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TransferInfo {
    pub staged: u64,
    pub queued: u64,
    pub uploading: u64,
    pub failed: u64,
    pub unverified: u64,
    /// Staged, queued or uploading files the user paused.
    #[serde(default)]
    pub paused: u64,
    pub pending_bytes: u64,
    pub failed_bytes: u64,
    pub confirmed_bytes: u64,
    pub retries: u64,
    pub obsolete_parts: u64,
    pub cache_used: u64,
    pub cache_limit: u64,
    pub cache_dirty_bytes: u64,
    /// Bytes of downloaded blocks kept for later reads.
    #[serde(default)]
    pub read_cache_bytes: u64,
    /// Unconfirmed bytes held locally, waiting for upload.
    #[serde(default)]
    pub upload_queue_bytes: u64,
    /// Bytes of parts being sent right now.
    #[serde(default)]
    pub pending_confirmation_bytes: u64,
    /// Bytes the remote confirmed whose file version is not published yet.
    #[serde(default)]
    pub staged_remote_bytes: u64,
    /// Cumulative bytes TeleFS wrote locally for the read cache. An estimate made by the app
    /// (data it asked the OS to write), not a measure of NAND wear.
    #[serde(default)]
    pub local_write_read_cache_bytes: u64,
    /// Cumulative bytes TeleFS wrote locally for the upload queue (same caveat).
    #[serde(default)]
    pub local_write_staging_bytes: u64,
    /// Unpublished files whose bytes exist only in RAM: stopping the agent loses them.
    #[serde(default)]
    pub ram_only_files: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportState {
    Running,
    Done,
    Failed,
    Cancelled,
}

/// Progress of a direct import (see `RequestBody::ImportPath`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportInfo {
    pub id: u64,
    pub state: ImportState,
    /// Files fully uploaded so far.
    pub files: u64,
    /// Bytes uploaded and confirmed so far.
    pub bytes: u64,
    /// Total bytes to upload.
    pub total_bytes: u64,
    /// Why it failed (a source that changed or went away is said so), or a note.
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveTransfers {
    pub drive: DriveId,
    pub stats: TransferInfo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadFileState {
    Queued,
    Sending,
    Paused,
    /// Paused, while a large part already on the wire is still being sent.
    Pausing,
    Confirmed,
    Failed,
    Cancelled,
    /// Recovered data that is not sent until the user decides.
    Unverified,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadFileProgress {
    /// Stable catalog node id, unique for the lifetime of the catalog.
    pub node: u64,
    /// Stable identity of this upload publication; retries keep it, new publications change it.
    #[serde(default)]
    pub publication_id: [u8; 16],
    pub path: String,
    pub name: String,
    pub size: u64,
    pub part_size_bytes: u64,
    pub total_parts: u32,
    pub confirmed_parts: u32,
    pub in_flight_parts: u32,
    /// The last upload-job transition time; for an active job this is its claim time.
    pub started_at_ms: Option<i64>,
    /// Time the job was confirmed, when known from the catalog.
    pub finished_at_ms: Option<i64>,
    /// Confirmed and dispatched in-flight part bytes, capped at `size`.
    pub bytes_sent: u64,
    pub state: UploadFileState,
    pub retries: u32,
    /// Why a `Failed` upload failed, in the engine's words.
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadThroughputSample {
    pub sampled_at_ms: i64,
    pub bytes_per_sec: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveUploadProgress {
    pub drive: DriveId,
    pub stats: TransferInfo,
    pub files: Vec<UploadFileProgress>,
    pub sample: UploadThroughputSample,
    pub confirmed_today: u64,
    /// Seconds left of a wait Telegram asked for, rounded up; 0 when there is none.
    #[serde(default)]
    pub telegram_wait_secs: u64,
    /// Totals of the rows left out of `files` to fit one frame.
    #[serde(default)]
    pub omitted: UploadTotals,
    /// While the drive has unsent files: uploads confirmed since this time are part of the
    /// transfer still going on and stay in its totals.
    #[serde(default)]
    pub transfer_since_ms: Option<i64>,
    /// The small files grouped in packages: they are not in `files`, but count in `omitted`.
    #[serde(default)]
    pub packs: Vec<UploadPack>,
}

/// Files in one page of [`RequestBody::UploadPackFiles`].
pub const UPLOAD_PACK_PAGE: usize = 100;

/// A package of small files, as the upload list shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadPack {
    pub pack: u64,
    /// "Package `number` of `of`" among the packages of the same copy.
    pub number: u64,
    pub of: u64,
    pub files: u64,
    pub bytes: u64,
    pub sent_files: u64,
    pub sent_bytes: u64,
    /// Files queued or being sent: what "Pause all" acts on.
    pub sending: u64,
    pub paused: u64,
    /// Files of the package that have a row of their own too (failed or waiting for the user).
    #[serde(default)]
    pub rows: u64,
}

/// How long a confirmed upload stays in the window's overall figures.
pub const RECENT_FINISHED_MS: i64 = 10 * 60 * 1_000;

/// What a set of upload rows adds to the window's overall figures.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadTotals {
    pub files: u64,
    pub active: u64,
    pub total_bytes: u64,
    pub sent_bytes: u64,
    pub finished_files: u64,
    pub finished_bytes: u64,
    pub queued_parts: u64,
    pub in_flight_parts: u64,
    pub retrying: u64,
}

impl UploadTotals {
    pub fn add(&mut self, file: &UploadFileProgress, now_ms: i64) {
        self.add_since(file, now_ms, None);
    }

    /// [`UploadTotals::add`], also counting what was confirmed since `since_ms`, when the
    /// transfer still going on began.
    pub fn add_since(&mut self, file: &UploadFileProgress, now_ms: i64, since_ms: Option<i64>) {
        use UploadFileState as State;
        let mut one = Self {
            files: 1,
            in_flight_parts: u64::from(file.in_flight_parts),
            ..Self::default()
        };
        if matches!(file.state, State::Queued | State::Sending | State::Pausing) {
            one.queued_parts = u64::from(
                file.total_parts
                    .saturating_sub(file.confirmed_parts.saturating_add(file.in_flight_parts)),
            );
            one.retrying = u64::from(file.retries > 0);
        }
        match file.state {
            State::Queued | State::Sending | State::Pausing | State::Paused | State::Unverified => {
                one.active = 1;
                one.total_bytes = file.size;
                one.sent_bytes = file.bytes_sent.min(file.size);
            }
            State::Confirmed
                if file.finished_at_ms.is_some_and(|at| {
                    now_ms.saturating_sub(at) <= RECENT_FINISHED_MS
                        || since_ms.is_some_and(|since| at >= since)
                }) =>
            {
                one.finished_files = 1;
                one.finished_bytes = file.size;
                one.total_bytes = file.size;
                one.sent_bytes = file.size;
            }
            _ => {}
        }
        self.merge(&one);
    }

    pub fn merge(&mut self, other: &Self) {
        let add = |to: &mut u64, from: u64| *to = to.saturating_add(from);
        add(&mut self.files, other.files);
        add(&mut self.active, other.active);
        add(&mut self.total_bytes, other.total_bytes);
        add(&mut self.sent_bytes, other.sent_bytes);
        add(&mut self.finished_files, other.finished_files);
        add(&mut self.finished_bytes, other.finished_bytes);
        add(&mut self.queued_parts, other.queued_parts);
        add(&mut self.in_flight_parts, other.in_flight_parts);
        add(&mut self.retrying, other.retrying);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheInfo {
    pub cache_limit: u64,
    pub cache_used: u64,
    pub dirty_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotInfo {
    pub message_id: i32,
    pub size: u64,
    /// Unix milliseconds when the catalog included in this snapshot was exported.
    #[serde(default)]
    pub published_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AvailableUpdate {
    pub version: String,
    pub release_notes: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateInfo {
    pub current_version: String,
    pub available: Option<AvailableUpdate>,
}

/// Most files one [`ResponseBody::Trash`] lists, the most recently deleted ones: more would not
/// fit in one IPC frame.
pub const MAX_TRASH_LISTED: usize = 1000;

/// One file in a drive's recycle bin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashItem {
    pub id: u64,
    /// Where it was deleted from, relative to the drive.
    pub path: String,
    pub size: u64,
    /// Milliseconds since the Unix epoch.
    pub deleted_ms: i64,
}

/// How the reply to a request an agent cannot read begins: an older one, to a newer window.
pub const UNREADABLE_REQUEST: &str = "bad request:";

/// Most versions one [`ResponseBody::Versions`] holds.
pub const VERSIONS_PAGE: usize = 100;

/// A drive's choices about earlier versions of files. What else the engine keeps with them (the
/// folders, the size limit, renames) has no control here and is left as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VersionSettings {
    pub on: bool,
    /// Versions kept for one file (0: no limit).
    pub per_file: u32,
    /// A change this soon after the last version makes none.
    pub minutes_apart: u32,
    /// How long a version is kept (0: no limit).
    pub days: u32,
    /// Keep versions of `.log` files too.
    pub include_log: bool,
    /// Keep versions of `.tmp` and `.temp` files too.
    pub include_temp: bool,
}

impl Default for VersionSettings {
    fn default() -> Self {
        Self {
            on: false,
            per_file: 20,
            minutes_apart: 5,
            days: 30,
            include_log: false,
            include_temp: false,
        }
    }
}

/// One earlier content of a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionItem {
    pub id: u64,
    /// The file's path on the drive when it had this content.
    pub path: String,
    pub size: u64,
    /// When it was kept, in milliseconds since the Unix epoch.
    pub saved_ms: i64,
    /// Bytes more or fewer than the version before it; none for the first.
    pub change: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResponseBody {
    Ack,
    DeleteDriveInfo {
        drive: DriveId,
        /// Sync is on: the other devices lose the drive too.
        synced: bool,
        /// Some files are only on this PC.
        unsent: bool,
        /// Folders linked to channels of their own, which are not deleted.
        linked_folders: Vec<String>,
    },
    Status(StatusInfo),
    Proxy {
        proxy: crate::proxy::ProxyInfo,
    },
    ProxyChecked {
        result: crate::proxy::ProxyCheck,
    },
    TelegramReach {
        unreachable: bool,
    },
    SpeedLimits {
        limits: crate::speed::SpeedSettings,
    },
    Drives {
        drives: Vec<DriveInfo>,
    },
    Drive(DriveInfo),
    /// A drive's recovery, and the recovery key a change has just made, to be shown once.
    Recovery {
        info: RecoveryInfo,
        key: Option<Secret>,
    },
    Auth(AuthInfo),
    CodeDelivery {
        delivery: Option<CodeDelivery>,
    },
    Transfers {
        transfers: Vec<DriveTransfers>,
    },
    UploadProgress {
        drives: Vec<DriveUploadProgress>,
    },
    UploadPackFiles {
        pack: u64,
        offset: u64,
        /// Files of the package, all pages.
        total: u64,
        files: Vec<UploadFileProgress>,
    },
    UploadCancelled {
        node: u64,
        publication_id: [u8; 16],
    },
    Unverified {
        paths: Vec<String>,
    },
    Trash {
        entries: Vec<TrashItem>,
    },
    VersionSettings(VersionSettings),
    Versions {
        entries: Vec<VersionItem>,
        /// Versions on the drive, all pages.
        total: u64,
    },
    Cache(CacheInfo),
    CacheCleared {
        freed_bytes: u64,
    },
    /// The marked paths, and how many bytes the cache disk is short of holding them all.
    KeepOffline {
        paths: Vec<String>,
        short_bytes: u64,
        compress: bool,
    },
    WatchFolder {
        folder: Option<WatchFolder>,
    },
    Import(ImportInfo),
    Snapshot(SnapshotInfo),
    UpdateCheck(UpdateInfo),
    UpdatePrepared {
        version: String,
        installer_path: String,
    },
    AvailableChats {
        chats: Vec<ChatInfo>,
    },
    ImportedChats {
        drives: Vec<ImportedChatInfo>,
    },
    ImportedChat(ImportedChatInfo),
    ChatDocuments {
        documents: Vec<ChatDocumentInfo>,
        /// Older files exist that were not listed (the newest ones are shown).
        #[serde(default)]
        truncated: bool,
    },
    FolderChannels {
        drive: DriveId,
        mappings: Vec<FolderChannelInfo>,
    },
    Logs {
        lines: Vec<String>,
    },
    Subscribed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Auth(AuthInfo),
    Drive(DriveInfo),
    Transfers(DriveTransfers),
    Sync(SyncStatus),
    /// A drive had a problem worth showing (message carries no secrets).
    Notice {
        drive: Option<DriveId>,
        message: String,
    },
    /// What an earlier `Notice` of this drive reported is over.
    NoticeCleared {
        drive: DriveId,
        message: String,
    },
    /// A backup of this drive was published: what said one was postponed or had failed is over.
    BackupPublished {
        drive: DriveId,
    },
}

/// Where a mounted drive stands in being kept in step with other PCs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncStatus {
    pub drive: DriveId,
    pub on: bool,
    /// Whether the latest remote sync check completed successfully.
    #[serde(default)]
    pub remote_check_succeeded: bool,
    /// Changes made here that the other PCs have not been told about.
    pub pending: u32,
    /// Files still to be uploaded before the other PCs can be told about them.
    #[serde(default)]
    pub waiting: u32,
    /// Files and folders kept beside an original that another PC changed too.
    pub conflicts: u32,
    /// The other PCs deletions wait for.
    #[serde(default)]
    pub devices: Vec<String>,
}

/// What the server writes: a response to a request, or an unsolicited event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ServerFrame {
    Response(Response),
    Event(Event),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_messages_cross_the_wire_and_keep_their_secrets() {
        let set = RequestBody::SetRecovery {
            drive: "d1".into(),
            password: Secret::new("pw-secret"),
            change: RecoveryChange::RequireBoth(true),
        };
        let recover = RequestBody::RecoverDrive {
            drive: "d1".into(),
            key: Some(Secret::new("KEY-SECRET")),
            new: Secret::new("new-secret"),
        };
        for body in [
            RequestBody::GetRecovery { drive: "d1".into() },
            set,
            recover,
        ] {
            let wire = serde_json::to_string(&body).unwrap();
            assert_eq!(serde_json::from_str::<RequestBody>(&wire).unwrap(), body);
            assert!(body.validate().is_ok(), "{body:?}");
            let shown = format!("{body:?}");
            assert!(
                !shown.contains("secret") && !shown.contains("SECRET"),
                "{shown}"
            );
        }
        let long = Secret::new("x".repeat(MAX_SECRET + 1));
        let refused = RequestBody::RecoverDrive {
            drive: "d1".into(),
            key: Some(long.clone()),
            new: Secret::new("new-password"),
        };
        assert!(refused.validate().is_err());
        let reply = ResponseBody::Recovery {
            info: RecoveryInfo::default(),
            key: Some(Secret::new("KEY-SECRET")),
        };
        assert!(!format!("{reply:?}").contains("KEY-SECRET"));
    }

    #[test]
    fn a_secret_is_wiped_when_it_goes() {
        fn wipes_on_drop<T: zeroize::ZeroizeOnDrop>() {}
        wipes_on_drop::<Secret>();
        let mut secret = Secret::new("pw-secret");
        zeroize::Zeroize::zeroize(&mut secret);
        assert_eq!(secret.expose(), "");
    }

    #[test]
    fn debug_never_shows_secrets() {
        let r = Request {
            v: PROTOCOL_VERSION,
            id: 7,
            body: RequestBody::ChangePassword {
                drive: "d1".into(),
                old: Secret::new("hunter2"),
                new: Secret::new("correct horse"),
                hint: None,
            },
        };
        let s = format!("{r:?}");
        assert!(
            !s.contains("hunter2") && !s.contains("correct horse"),
            "{s}"
        );
        let a = format!(
            "{:?}",
            AuthInfo::QrPending {
                url: Secret::new("tg://login?token=SECRET"),
                expires: 1
            }
        );
        assert!(!a.contains("SECRET"), "{a}");
        for body in [
            RequestBody::AuthRequestCode {
                phone: Secret::new("+5511999990000"),
            },
            RequestBody::AuthSubmitCode {
                code: Secret::new("12345"),
            },
            RequestBody::AuthSubmitPassword {
                password: Secret::new("pw-secret"),
            },
            RequestBody::UnlockDrive {
                drive: "d".into(),
                password: Secret::new("pw-secret"),
            },
            RequestBody::SetEncryption {
                drive: "d".into(),
                enabled: true,
                password: Secret::new("pw-secret"),
                hint: None,
            },
        ] {
            let s = format!("{body:?}");
            assert!(
                !s.contains("5511") && !s.contains("12345") && !s.contains("pw-secret"),
                "{s}"
            );
        }
    }

    #[test]
    fn secrets_still_serialize_as_plain_strings() {
        let j = serde_json::to_string(&RequestBody::AuthSubmitCode {
            code: Secret::new("123"),
        })
        .unwrap();
        assert_eq!(j, r#"{"type":"auth_submit_code","code":"123"}"#);
        let back: RequestBody = serde_json::from_str(&j).unwrap();
        assert_eq!(
            back,
            RequestBody::AuthSubmitCode {
                code: Secret::new("123")
            }
        );
    }

    #[test]
    fn field_limits() {
        assert!(RequestBody::Status.validate().is_ok());
        assert!(
            RequestBody::Mount {
                drive: "ok-1".into()
            }
            .validate()
            .is_ok()
        );
        assert!(
            RequestBody::Mount {
                drive: "Bad Id".into()
            }
            .validate()
            .is_err()
        );
        assert!(
            RequestBody::Mount {
                drive: "x".repeat(65)
            }
            .validate()
            .is_err()
        );
        assert!(
            RequestBody::AuthSubmitPassword {
                password: Secret::new("x".repeat(MAX_SECRET + 1))
            }
            .validate()
            .is_err()
        );
        assert!(
            RequestBody::AuthSubmitCode {
                code: Secret::new("1".repeat(17))
            }
            .validate()
            .is_err()
        );
        assert!(
            RequestBody::Diagnostics {
                max_lines: MAX_LOG_LINES + 1,
                cleared: Vec::new(),
            }
            .validate()
            .is_err()
        );
        assert!(
            RequestBody::ResolveUnverified {
                drive: "d".into(),
                path: "p".repeat(MAX_STRING + 1),
                keep: true
            }
            .validate()
            .is_err()
        );
        let add = |name: &str, mp: &str| {
            RequestBody::AddDrive(AddDrive {
                name: name.into(),
                channel: None,
                options: DriveOptions {
                    mount_point: mp.into(),
                    label: "TeleFS".into(),
                    cache_limit: MIN_CACHE_LIMIT_BYTES,
                    read_cache: true,
                    cache_unlimited: false,
                    cache_retention: Default::default(),
                    cache_dir: None,
                    auto_mount: false,
                    size_bytes: DEFAULT_DRIVE_SIZE_BYTES,
                    preview_limit: DEFAULT_PREVIEW_BYTES,
                    write_buffer_mb: None,
                    remember_password: false,
                },
            })
        };
        assert!(add("n", "X:").validate().is_ok());
        assert!(add(" ", "X:").validate().is_err());
        assert!(add("n", "").validate().is_err());
        assert!(add(&"n".repeat(129), "X:").validate().is_err());
    }

    #[test]
    fn import_requests_parse_and_validate() {
        let ok: RequestBody = serde_json::from_str(
            r#"{"type":"import_path","drive":"d1","source":"C:\\Videos\\film.mkv","dest":"/Backups/film.mkv","replace":false}"#,
        )
        .unwrap();
        assert!(ok.validate().is_ok());
        let import = |source: &str, dest: &str| RequestBody::ImportPath {
            drive: "d1".into(),
            source: source.into(),
            dest: dest.into(),
            replace: false,
        };
        assert!(import("", "/x").validate().is_err());
        assert!(
            import("C:\\a", "x").validate().is_err(),
            "the destination is absolute"
        );
        assert!(
            import(&"s".repeat(MAX_STRING + 1), "/x")
                .validate()
                .is_err()
        );
        for body in [
            r#"{"type":"import_status","id":3}"#,
            r#"{"type":"cancel_import","id":3}"#,
        ] {
            serde_json::from_str::<RequestBody>(body)
                .unwrap()
                .validate()
                .unwrap();
        }
    }

    #[test]
    fn transfer_info_from_an_older_agent_still_parses() {
        let old = r#"{"staged":0,"queued":0,"uploading":0,"failed":0,"unverified":0,"pending_bytes":0,"failed_bytes":0,"confirmed_bytes":5,"retries":0,"obsolete_parts":0,"cache_used":0,"cache_limit":9,"cache_dirty_bytes":0}"#;
        let info: TransferInfo = serde_json::from_str(old).unwrap();
        assert_eq!(
            (info.confirmed_bytes, info.local_write_staging_bytes),
            (5, 0)
        );
    }

    #[test]
    fn selected_chat_drive_requests_are_supported_and_validate_ids() {
        for body in [
            r#"{"type":"list_available_chats"}"#,
            r#"{"type":"import_chat","chat_id":-7}"#,
            r#"{"type":"list_imported_chats"}"#,
            r#"{"type":"list_imported_chat_documents","chat_id":-7}"#,
        ] {
            let request =
                serde_json::from_str::<RequestBody>(body).unwrap_or_else(|e| panic!("{body}: {e}"));
            assert!(request.validate().is_ok(), "{body}");
        }
        let invalid: RequestBody =
            serde_json::from_str(r#"{"type":"import_chat","chat_id":0}"#).unwrap();
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn snapshot_interval_setting_has_safe_bounds() {
        for seconds in [3_600, 86_400, 2_419_200] {
            let request: RequestBody = serde_json::from_str(&format!(
                r#"{{"type":"set_snapshot_interval","drive":"d1","interval_secs":{seconds}}}"#
            ))
            .unwrap();
            assert!(request.validate().is_ok());
        }
        for seconds in [0, 900, 3_599, 2_419_201] {
            let request: RequestBody = serde_json::from_str(&format!(
                r#"{{"type":"set_snapshot_interval","drive":"d1","interval_secs":{seconds}}}"#
            ))
            .unwrap();
            assert!(request.validate().is_err());
        }
        assert_eq!(DEFAULT_SNAPSHOT_INTERVAL_SECS, 86_400);
    }

    #[test]
    fn ram_buffer_defaults_to_1024_mb_and_allows_more_than_4096_mb() {
        assert_eq!(DEFAULT_WRITE_BUFFER_MB, 1024);
        assert_eq!(MAX_WRITE_BUFFER_MB, u16::MAX);
    }

    #[test]
    fn the_ram_buffer_is_the_default_write_mode() {
        assert_eq!(WriteMode::default(), WriteMode::SaveSsd);
    }

    #[test]
    fn write_mode_settings_accept_only_the_supported_ram_bounds() {
        for (mode, buffer_limit_mb) in [
            ("save_ssd", 8),
            ("save_ssd", 256),
            ("save_ssd", 1024),
            ("save_ssd", 4096),
            ("save_ssd", 4097),
            ("safer_power_loss", 256),
        ] {
            let request: RequestBody = serde_json::from_str(&format!(
                r#"{{"type":"set_write_mode","mode":"{mode}","buffer_limit_mb":{buffer_limit_mb},"upload_part_size_mb":32}}"#
            ))
            .unwrap();
            assert!(request.validate().is_ok());
        }
        for buffer_limit_mb in [0, 7] {
            let request: RequestBody = serde_json::from_str(&format!(
                r#"{{"type":"set_write_mode","mode":"save_ssd","buffer_limit_mb":{buffer_limit_mb},"upload_part_size_mb":32}}"#
            ))
            .unwrap();
            assert!(request.validate().is_err());
        }
    }

    #[test]
    fn a_part_size_from_an_older_window_is_accepted_and_ignored() {
        for size in [32, 64, 128, 48] {
            let body = format!(
                r#"{{"type":"set_write_mode","mode":"save_ssd","buffer_limit_mb":256,"upload_part_size_mb":{size}}}"#
            );
            let request = serde_json::from_str::<RequestBody>(&body).unwrap();
            assert!(request.validate().is_ok(), "{body}");
        }
    }

    #[test]
    fn folder_channel_mapping_requests_accept_only_single_top_level_roots() {
        for body in [
            r#"{"type":"list_folder_channels","drive":"d1"}"#,
            r#"{"type":"set_folder_channel","drive":"d1","folder":"/Archive","chat_id":-42}"#,
            r#"{"type":"set_folder_channel","drive":"d1","folder":"/Archive","chat_id":null}"#,
        ] {
            let request =
                serde_json::from_str::<RequestBody>(body).unwrap_or_else(|e| panic!("{body}: {e}"));
            assert!(request.validate().is_ok(), "{body}");
        }
        for folder in [
            "Archive",
            "/Archive/Sub",
            "/Archive/",
            "//Archive",
            "/Telegram",
            "/../escape",
            "/CON",
        ] {
            let request: RequestBody = serde_json::from_str(&format!(
                r#"{{"type":"set_folder_channel","drive":"d1","folder":"{folder}","chat_id":-42}}"#
            ))
            .unwrap();
            assert!(request.validate().is_err(), "{folder}");
        }
    }

    #[test]
    fn unknown_fields_and_types_are_rejected() {
        assert!(
            serde_json::from_str::<Request>(r#"{"v":1,"id":1,"body":{"type":"status"},"extra":1}"#)
                .is_err()
        );
        assert!(
            serde_json::from_str::<Request>(r#"{"v":1,"id":1,"body":{"type":"format_c"}}"#)
                .is_err()
        );
        assert!(
            serde_json::from_str::<RequestBody>(r#"{"type":"mount","drive":"d","force":true}"#)
                .is_err()
        );
    }

    #[test]
    fn error_messages_are_bounded() {
        let e = ErrorBody::new(ErrorCode::Internal, "x".repeat(MAX_STRING * 2));
        assert_eq!(e.message.len(), MAX_STRING);
    }

    #[test]
    fn error_message_truncation_preserves_utf8_boundaries() {
        let mut message = "x".repeat(MAX_STRING - 1);
        message.push('€');

        let error = ErrorBody::new(ErrorCode::Internal, message);

        assert_eq!(error.message, "x".repeat(MAX_STRING - 1));
    }
}

#[cfg(test)]
mod wire_tests {
    use super::*;

    fn drive() -> DriveInfo {
        DriveInfo {
            id: "d1".into(),
            name: "n".into(),
            state: DriveState::Mounted,
            options: DriveOptions {
                mount_point: "X:".into(),
                label: "L".into(),
                cache_limit: 1,
                read_cache: true,
                cache_unlimited: false,
                cache_retention: Default::default(),
                cache_dir: None,
                auto_mount: true,
                size_bytes: DEFAULT_DRIVE_SIZE_BYTES,
                preview_limit: DEFAULT_PREVIEW_BYTES,
                write_buffer_mb: None,
                remember_password: false,
            },
            encrypted: true,
            snapshot_interval_secs: 900,
            snapshot_daily_at: None,
            last_snapshot_at_ms: Some(1_700_000_000_000),
            mounted_at: Some("X:".into()),
            last_error: None,
            partly_unmounted: false,
            sync_setting_damaged: false,
            password_hint: None,
            password_removed: false,
            lost: Default::default(),
        }
    }

    #[test]
    fn clear_cache_request_and_response_round_trip() {
        let request: RequestBody =
            serde_json::from_str(r#"{"type":"clear_cache","drive":"d1"}"#).unwrap();
        assert_eq!(request, RequestBody::ClearCache { drive: "d1".into() });
        assert!(request.validate().is_ok());
        let bad = RequestBody::ClearCache { drive: "".into() };
        assert!(bad.validate().is_err());
        let body = ResponseBody::CacheCleared { freed_bytes: 42 };
        let json = serde_json::to_string(&body).unwrap();
        assert_eq!(json, r#"{"type":"cache_cleared","freed_bytes":42}"#);
        assert_eq!(serde_json::from_str::<ResponseBody>(&json).unwrap(), body);
    }

    #[test]
    fn update_requests_round_trip_and_reject_an_oversized_version() {
        let check = RequestBody::CheckForUpdates;
        assert!(check.validate().is_ok());
        let json = serde_json::to_string(&check).unwrap();
        assert_eq!(serde_json::from_str::<RequestBody>(&json).unwrap(), check);

        let prepare = RequestBody::PrepareUpdate {
            version: "1.0.2".into(),
        };
        assert!(prepare.validate().is_ok());
        let json = serde_json::to_string(&prepare).unwrap();
        assert_eq!(serde_json::from_str::<RequestBody>(&json).unwrap(), prepare);
        assert!(
            RequestBody::PrepareUpdate {
                version: "x".repeat(33),
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn a_drive_saved_without_a_size_shows_100_tb() {
        let old: DriveOptions = serde_json::from_str(
            r#"{"mount_point":"T:","label":"TeleFS","cache_limit":10000000000,"auto_mount":true}"#,
        )
        .unwrap();
        assert_eq!(old.size_bytes, 100 << 40);
    }

    #[test]
    fn a_drive_size_outside_1_gb_to_8_pb_is_refused() {
        let request = |size_bytes| RequestBody::SetStorageOptions {
            drive: "d1".into(),
            cache_limit: MIN_CACHE_LIMIT_BYTES,
            read_cache: true,
            cache_dir: None,
            cache_unlimited: false,
            cache_retention: Default::default(),
            size_bytes,
            preview_limit: None,
        };
        for ok in [None, Some(1 << 30), Some(8 << 50)] {
            assert!(request(ok).validate().is_ok(), "{ok:?}");
        }
        for bad in [0, (1 << 30) - 1, (8 << 50) + 1] {
            assert!(request(Some(bad)).validate().is_err(), "{bad}");
            let mut options: DriveOptions = serde_json::from_str(
                r#"{"mount_point":"T:","label":"L","cache_limit":10000000000,"auto_mount":true}"#,
            )
            .unwrap();
            options.size_bytes = bad;
            let add = RequestBody::AddDrive(AddDrive {
                name: "v".into(),
                channel: None,
                options,
            });
            assert!(add.validate().is_err(), "{bad}");
        }
    }

    #[test]
    fn the_thumbnail_cache_goes_from_off_to_10_gb_and_defaults_to_off() {
        let old: DriveOptions = serde_json::from_str(
            r#"{"mount_point":"T:","label":"TeleFS","cache_limit":10000000000,"auto_mount":true}"#,
        )
        .unwrap();
        assert_eq!(old.preview_limit, 0);
        assert_eq!(DEFAULT_PREVIEW_BYTES, 0, "new drives start with it off");
        let request = |preview_limit| RequestBody::SetStorageOptions {
            drive: "d1".into(),
            cache_limit: MIN_CACHE_LIMIT_BYTES,
            read_cache: true,
            cache_dir: None,
            cache_unlimited: false,
            cache_retention: Default::default(),
            size_bytes: None,
            preview_limit,
        };
        assert!(request(Some(0)).validate().is_ok());
        assert!(request(Some(10_000_000_000)).validate().is_ok());
        assert!(request(Some(10_000_000_001)).validate().is_err());
    }

    #[test]
    fn drive_read_cache_options_are_accepted() {
        let options = serde_json::from_str::<DriveOptions>(
            r#"{"mount_point":"T:","label":"TeleFS","cache_limit":10000000000,"auto_mount":true,"read_cache":false,"cache_dir":"D:\\TeleFS\\Cache"}"#,
        );
        assert!(
            options.is_ok(),
            "read-cache settings must deserialize: {options:?}"
        );
    }

    #[test]
    fn old_drive_records_default_to_read_cache_enabled() {
        let old: DriveOptions = serde_json::from_str(
            r#"{"mount_point":"T:","label":"TeleFS","cache_limit":10000000000,"auto_mount":true}"#,
        )
        .unwrap();
        let saved = serde_json::to_value(old).unwrap();
        assert_eq!(saved["read_cache"], true);
        assert!(saved["cache_dir"].is_null());
    }

    /// Regression: serde cannot serialise a sequence inside an internally tagged newtype variant,
    /// so `Drives(Vec<..>)` and friends failed at runtime and the server dropped the connection.
    /// Every response and event variant must survive a JSON round trip.
    #[test]
    fn every_response_and_event_round_trips() {
        let t = DriveTransfers {
            drive: "d1".into(),
            stats: TransferInfo::default(),
        };
        let bodies = vec![
            ResponseBody::Ack,
            ResponseBody::Status(StatusInfo {
                protocol: 1,
                agent_version: "0".into(),
                uptime_secs: 3,
                auth: AuthInfo::QrPending {
                    url: Secret::new("tg://login?token=x"),
                    expires: 5,
                },
                drives: 1,
                mounted: 1,
            }),
            ResponseBody::Drives {
                drives: vec![drive()],
            },
            ResponseBody::Drives { drives: vec![] },
            ResponseBody::Drive(drive()),
            ResponseBody::Auth(AuthInfo::LoggedIn),
            ResponseBody::Auth(AuthInfo::Checking),
            ResponseBody::Auth(AuthInfo::PasswordRequired {
                hint: Some("h".into()),
            }),
            ResponseBody::Transfers {
                transfers: vec![t.clone()],
            },
            ResponseBody::Unverified {
                paths: vec!["/a".into()],
            },
            ResponseBody::Cache(CacheInfo {
                cache_limit: 1,
                cache_used: 2,
                dirty_bytes: 3,
            }),
            ResponseBody::Import(ImportInfo {
                id: 9,
                state: ImportState::Failed,
                files: 1,
                bytes: 2,
                total_bytes: 3,
                message: Some("the file was modified while it was being copied".into()),
            }),
            ResponseBody::Snapshot(SnapshotInfo {
                message_id: 4,
                size: 5,
                published_at_ms: 6,
            }),
            ResponseBody::UpdateCheck(UpdateInfo {
                current_version: "1.0.1".into(),
                available: Some(AvailableUpdate {
                    version: "1.0.2".into(),
                    release_notes: "notes".into(),
                }),
            }),
            ResponseBody::UpdatePrepared {
                version: "1.0.2".into(),
                installer_path: r"D:\Temp\TeleFS-Setup.exe".into(),
            },
            ResponseBody::AvailableChats {
                chats: vec![ChatInfo {
                    id: -7,
                    title: "Archive".into(),
                    kind: ChatKind::Group,
                }],
            },
            ResponseBody::ImportedChats {
                drives: vec![ImportedChatInfo {
                    id: -7,
                    title: "Archive".into(),
                    kind: ChatKind::Group,
                    options: Default::default(),
                }],
            },
            ResponseBody::ImportedChat(ImportedChatInfo {
                id: -7,
                title: "Archive".into(),
                kind: ChatKind::Group,
                options: Default::default(),
            }),
            ResponseBody::ChatDocuments {
                documents: vec![ChatDocumentInfo {
                    message_id: 8,
                    name: "notes.txt".into(),
                    size: 12,
                }],
                truncated: true,
            },
            ResponseBody::FolderChannels {
                drive: "d1".into(),
                mappings: vec![FolderChannelInfo {
                    folder: "/Archive".into(),
                    chat_id: -7,
                    channel_id: 9,
                    remote_file_count: 5,
                    sync_state: FolderSyncState::Synced,
                }],
            },
            ResponseBody::Logs {
                lines: vec!["l".into()],
            },
            ResponseBody::Subscribed,
        ];
        for b in bodies {
            let frame = ServerFrame::Response(Response {
                v: PROTOCOL_VERSION,
                id: 1,
                body: Ok(b.clone()),
            });
            let json = serde_json::to_vec(&frame)
                .unwrap_or_else(|e| panic!("{b:?} does not serialise: {e}"));
            assert_eq!(
                serde_json::from_slice::<ServerFrame>(&json).unwrap(),
                frame,
                "{b:?}"
            );
        }
        let err = ServerFrame::Response(Response {
            v: 1,
            id: 2,
            body: Err(ErrorBody::new(ErrorCode::Locked, "x")),
        });
        assert_eq!(
            serde_json::from_slice::<ServerFrame>(&serde_json::to_vec(&err).unwrap()).unwrap(),
            err
        );
        for e in [
            Event::Auth(AuthInfo::CodeSent),
            Event::Drive(drive()),
            Event::Transfers(t),
            Event::Notice {
                drive: None,
                message: "m".into(),
            },
        ] {
            let f = ServerFrame::Event(e.clone());
            let json = serde_json::to_vec(&f)
                .unwrap_or_else(|er| panic!("{e:?} does not serialise: {er}"));
            assert_eq!(
                serde_json::from_slice::<ServerFrame>(&json).unwrap(),
                f,
                "{e:?}"
            );
        }
    }
}

#[cfg(test)]
mod upload_protocol_tests {
    use super::*;

    #[test]
    fn upload_progress_and_cancel_upload_messages_round_trip() {
        let progress: RequestBody =
            serde_json::from_str(r#"{"type":"upload_progress","drive":"d1"}"#).unwrap();
        assert!(progress.validate().is_ok());
        assert_eq!(
            serde_json::from_str::<RequestBody>(&serde_json::to_string(&progress).unwrap())
                .unwrap(),
            progress
        );

        let cancel: RequestBody =
            serde_json::from_str(r#"{"type":"cancel_upload","drive":"d1","path":"/notes.txt"}"#)
                .unwrap();
        assert!(cancel.validate().is_ok());
        assert_eq!(
            serde_json::from_str::<RequestBody>(&serde_json::to_string(&cancel).unwrap()).unwrap(),
            cancel
        );
        assert!(
            RequestBody::CancelUpload {
                drive: "d1".into(),
                path: "/../notes.txt".into(),
            }
            .validate()
            .is_err()
        );

        let response: ResponseBody = serde_json::from_value(serde_json::json!({
            "type": "upload_progress",
            "drives": [{
                "drive": "d1",
                "stats": TransferInfo::default(),
                "files": [{
                    "node": 7,
                    "path": "/notes.txt",
                    "name": "notes.txt",
                    "size": 104,
                    "part_size_bytes": 64,
                    "total_parts": 2,
                    "confirmed_parts": 1,
                    "in_flight_parts": 1,
                    "started_at_ms": 1000,
                    "finished_at_ms": null,
                    "bytes_sent": 104,
                    "state": "sending",
                    "retries": 0,
                }],
                "sample": {"sampled_at_ms": 2000, "bytes_per_sec": 42},
                "confirmed_today": 1,
            }],
        }))
        .unwrap();
        let ResponseBody::UploadProgress { drives } = &response else {
            panic!("expected the upload progress response");
        };
        assert_eq!(drives[0].files[0].confirmed_parts, 1);
        assert_eq!(drives[0].sample.bytes_per_sec, 42);
        assert_eq!(
            serde_json::from_str::<ResponseBody>(&serde_json::to_string(&response).unwrap())
                .unwrap(),
            response
        );
    }

    #[test]
    fn upload_pause_requests_and_state_are_available_over_ipc() {
        let requests = [
            serde_json::json!({
                "type": "set_upload_paused",
                "drive": "d1",
                "path": "/notes.txt",
                "node": 7,
                "publication_id": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                "paused": true
            }),
            serde_json::json!({"type": "pause_all_uploads", "drive": null}),
        ];
        for request in requests {
            assert!(
                serde_json::from_value::<RequestBody>(request).is_ok(),
                "pause actions must have a wire representation"
            );
        }
        assert!(
            serde_json::from_str::<UploadFileState>("\"paused\"").is_ok(),
            "the agent must be able to report a paused upload"
        );
    }

    #[test]
    fn upload_cancel_wire_requests_require_the_selected_publication_identity() {
        let legacy = RequestBody::CancelUpload {
            drive: "d1".into(),
            path: "/notes.txt".into(),
        };
        assert!(legacy.validate().is_ok());
        assert!(legacy.validate_for_wire().is_err());

        let exact = RequestBody::CancelUploadExact {
            drive: "d1".into(),
            path: "/notes.txt".into(),
            node: 7,
            publication_id: [0x2A; 16],
        };
        assert!(exact.validate_for_wire().is_ok());
        assert_eq!(
            serde_json::from_str::<RequestBody>(&serde_json::to_string(&exact).unwrap()).unwrap(),
            exact
        );

        let response = ResponseBody::UploadCancelled {
            node: 7,
            publication_id: [0x2A; 16],
        };
        assert_eq!(
            serde_json::from_str::<ResponseBody>(&serde_json::to_string(&response).unwrap())
                .unwrap(),
            response
        );
    }

    #[test]
    fn importing_nothing_is_refused_and_an_old_request_means_everything() {
        let nothing = RequestBody::ImportChat {
            chat_id: -7,
            options: ChatImportOptions {
                photos: false,
                videos: false,
                other: false,
                since: None,
            },
        };
        assert!(nothing.validate().is_err());
        let old: ImportedChatInfo =
            serde_json::from_str(r#"{"id":-7,"title":"Archive","kind":"group"}"#).unwrap();
        assert_eq!(old.options, ChatImportOptions::default());
    }
}

#[cfg(test)]
mod version_wire_tests {
    use super::*;

    #[test]
    fn version_requests_cross_the_wire_with_the_owners_defaults() {
        let settings = VersionSettings::default();
        assert_eq!(
            settings,
            VersionSettings {
                on: false,
                per_file: 20,
                minutes_apart: 5,
                days: 30,
                include_log: false,
                include_temp: false,
            }
        );
        let drive = || "d1".to_owned();
        for body in [
            RequestBody::GetVersionSettings { drive: drive() },
            RequestBody::SetVersionSettings {
                drive: drive(),
                settings,
            },
            RequestBody::ListVersions {
                drive: drive(),
                offset: 100,
            },
            RequestBody::RestoreVersion {
                drive: drive(),
                id: 7,
            },
            RequestBody::DeleteVersion {
                drive: drive(),
                id: 7,
            },
        ] {
            body.validate_for_wire().unwrap();
            let sent = serde_json::to_string(&body).unwrap();
            assert_eq!(serde_json::from_str::<RequestBody>(&sent).unwrap(), body);
        }
        let bad = RequestBody::GetVersionSettings {
            drive: "../d1".into(),
        };
        assert!(bad.validate().is_err());
    }
}
