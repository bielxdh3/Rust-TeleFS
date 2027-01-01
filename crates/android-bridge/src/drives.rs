//! The drives of this phone: which ones there are and the single open volume of each.
//!
//! A process has one [`Registry`], shared by the provider, the screens and the service, so that
//! no drive is ever open twice. Passwords and the wrapped key are the caller's: nothing here
//! keeps them. A drive without a local catalog is first restored from the channel's snapshot, as
//! on the PC, and does not open until that succeeds.

use crate::error::{BridgeError, ErrorCode};
use crate::facade::Drive;
use crate::runtime::{Cancellation, wait};
use crate::shared_channel::{OtherUse, may_be_gone, published_use, routed_into};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use telefs_core::crypto::{
    KdfParams, KeyStore, MasterKey, MemoryKeyStore, change_password, create_key, hint_is_safe,
    unlock_key,
};
use telefs_core::error::CoreError;
use telefs_core::volume::{
    DeviceResourceProfile, Volume, VolumeConfig, has_unconfirmed_local_data, try_holds_a_catalog,
};
use telefs_telegram::channel::{ChannelManager, DiscoveredVolume, VolumeMarker};
use telefs_telegram::error::TgError;
use telefs_telegram::snapshot::{
    Head, RemoteRouting, SnapshotError, SnapshotStore, install_catalog,
};
use telefs_telegram::storage::{StorageConfig, SyncSendGate, TelegramStorage, decode_dialog_ref};
use telefs_telegram::sync_log::{SyncError, SyncLog};
use telefs_telegram::transport::{ChannelRef, Transport};
use tokio_util::sync::CancellationToken;

type Result<T> = std::result::Result<T, BridgeError>;

mod recovery;
mod removal;

pub use recovery::Recovery;

const LIST_VERSION: u32 = 1;
/// A file of this name and a drive's id stands beside the list while the drive leaves the phone.
const LEAVING: &str = "leaving-";
/// What it holds when the channel is gone too.
const DELETED: &str = "delete";
const REMOVED: &str = "remove";
const DEFAULT_READ_CACHE: u64 = 2 << 30;

/// What the app reads from the phone before opening drives.
#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct Device {
    pub total_memory_bytes: u64,
    /// Free on the disk that holds the app's files.
    pub free_storage_bytes: u64,
    /// `Settings.Global.BOOT_COUNT`, used when the kernel's boot id cannot be read.
    pub boot_count: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct DriveRecord {
    /// Also the name of the drive's folder: letters, digits, `-` and `_`.
    pub id: String,
    pub name: String,
    pub channel_id: i64,
    pub access_hash: i64,
    pub encrypted: bool,
    /// The password was removed: the drive opens without one, `encrypted` stays true.
    #[serde(default)]
    #[uniffi(default = false)]
    pub password_removed: bool,
}

/// A drive channel of the signed-in account, as [`Registry::discover`] sees it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FoundDrive {
    pub channel_id: i64,
    pub name: String,
    /// `false` when a newer version wrote the drive.
    pub supported: bool,
    /// Already in this phone's list.
    pub added: bool,
}

#[derive(Serialize, Deserialize)]
struct DriveList {
    version: u32,
    drives: Vec<DriveRecord>,
}

/// Chunks of one part sent side by side, as on the PC. Each holds its 1 MiB of the phone's shared
/// RAM budget while on the wire, so a smaller budget simply sends fewer.
const UPLOAD_PARALLELISM: usize = 32;

/// How a drive's Telegram storage is set up: uploads draw on the same RAM as the volume's buffer.
pub fn storage_config(config: &VolumeConfig) -> StorageConfig {
    StorageConfig {
        upload_parallelism: UPLOAD_PARALLELISM,
        upload_ram_budget: config.ram_budget.clone(),
        speed_limits: Some(crate::speed::limits()),
        ..StorageConfig::default()
    }
}

struct Opened<T: Transport> {
    volume: Volume<TelegramStorage<T>>,
    storage: TelegramStorage<T>,
    key: Option<MasterKey>,
    /// The password-wrapped key, published with every encrypted snapshot.
    envelope: Option<Vec<u8>>,
    read_only: bool,
    /// Cancels what its storage is doing.
    stop: CancellationToken,
}

impl<T: Transport> Opened<T> {
    fn drive(&self) -> Drive<TelegramStorage<T>> {
        let storage = self.storage.clone();
        Drive::new(self.volume.clone())
            .read_only(self.read_only)
            .held_while(move || storage.newer_list() == Some(true))
    }
}

type OpenVolumes<T> = HashMap<String, Opened<T>>;

/// Where a drive's file list stands after [`Registry::sync`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SyncState {
    /// Everything changed here is in the drive's channel, and what the PC changed is here.
    UpToDate,
    /// Something is still uploading, or the channel changed meanwhile: sync again later.
    Waiting,
    /// The PC publishes this drive without sync, so the phone only reads it.
    ReadOnly,
}

/// The head message this phone last posted, so that it never replaces anyone else's.
const PUBLISHED_FILE: &str = "published";
/// The head being posted, by [`posting`]. With the answer lost, or the call cut short, the channel
/// has it and [`PUBLISHED_FILE`] does not say so.
const PUBLISHING_FILE: &str = "publishing";
/// What that head's catalog held.
const FINGERPRINT_FILE: &str = "fingerprint";
/// The drive password's hint chosen here; empty once taken away.
const HINT_FILE: &str = "hint.txt";
/// This installation's name in the sync log.
const DEVICE_FILE: &str = "device";
/// The catalog is an untouched copy of the PC's: it may be thrown away and restored anew.
const MIRROR_FILE: &str = "mirror";

/// What names a head before it has a message id: its catalog's time and the head it goes over.
fn posting(taken_ms: i64, over: Option<i32>) -> String {
    format!("{taken_ms} {}", over.unwrap_or_default())
}

fn posted_here(folder: &Path) -> Option<i32> {
    let id = std::fs::read_to_string(folder.join(PUBLISHED_FILE)).ok()?;
    id.parse().ok()
}

fn head_is_ours(folder: &Path, latest: Option<&(i32, Head)>) -> bool {
    let Some((id, head)) = latest else {
        return true;
    };
    let noted = |name: &str| std::fs::read_to_string(folder.join(name)).ok();
    let over = head.prev.as_ref().map(|(id, _)| *id);
    posted_here(folder) == Some(*id)
        || noted(PUBLISHING_FILE) == Some(posting(head.snapshot.taken_ms, over))
}

/// The phone may change a drive whose head is its own, or one the PC keeps in sync.
fn may_change(folder: &Path, latest: Option<&(i32, Head)>) -> bool {
    head_is_ours(folder, latest) || latest.is_some_and(|(_, head)| head.sync_position.is_some())
}

pub struct Registry<T: Transport> {
    dir: PathBuf,
    transport: Arc<T>,
    /// One for all drives, so they share one RAM budget.
    profile: DeviceResourceProfile,
    free_bytes: u64,
    boot_id: Option<String>,
    /// Held only to look a volume up or to add one, never across a restore.
    open: Mutex<OpenVolumes<T>>,
    /// One lock per drive, held while it opens.
    opening: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Held while the list changes.
    list: Mutex<()>,
    /// Only one password is derived at a time (Argon2id takes 64 MiB).
    deriving: Mutex<()>,
    /// Drives whose recovery is being set up: until then only the set-up publishes their head.
    setting_up: Mutex<HashSet<String>>,
    verify_uploads: AtomicBool,
    read_cache_limit: AtomicU64,
}

impl<T: Transport> Registry<T> {
    /// `dir` is private to the app and excluded from backups.
    pub fn new(dir: impl Into<PathBuf>, transport: Arc<T>, device: Device) -> Self {
        Self {
            dir: dir.into(),
            transport,
            profile: DeviceResourceProfile::from_snapshot(
                device.total_memory_bytes,
                device.free_storage_bytes,
            ),
            free_bytes: device.free_storage_bytes,
            boot_id: telefs_boot::android_boot_id(
                telefs_boot::current_boot_id().as_deref(),
                device.boot_count,
            ),
            open: Mutex::default(),
            opening: Mutex::default(),
            list: Mutex::default(),
            deriving: Mutex::default(),
            setting_up: Mutex::default(),
            verify_uploads: AtomicBool::new(true),
            read_cache_limit: AtomicU64::new(DEFAULT_READ_CACHE),
        }
    }

    pub fn drives(&self) -> Result<Vec<DriveRecord>> {
        let bytes = match std::fs::read(self.list_file()) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(CoreError::Io(e).into()),
        };
        let list: DriveList = serde_json::from_slice(&bytes).map_err(|_| ErrorCode::Integrity)?;
        if list.version != LIST_VERSION {
            return Err(ErrorCode::UnsupportedSchema.into());
        }
        let mut drives = list.drives;
        for drive in &mut drives {
            drive.password_removed = self
                .folder(&drive.id)
                .join(removal::OPEN_KEY_FILE)
                .is_file();
        }
        Ok(drives)
    }

    pub fn add(&self, record: DriveRecord) -> Result<()> {
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        if record.id.is_empty() || !record.id.chars().all(plain) {
            return Err(ErrorCode::InvalidName.into());
        }
        let _turn = lock(&self.list);
        let mut drives = self.drives()?;
        if drives.iter().any(|drive| drive.id == record.id) {
            return Err(ErrorCode::AlreadyExists.into());
        }
        // Added again: a removal of it that failed is not to be finished later.
        let _ = std::fs::remove_file(self.leaving_file(&record.id));
        drives.push(record);
        self.save(drives).map_err(|e| CoreError::Io(e).into())
    }

    /// Make a new, unencrypted drive: a private channel of the account, added to this phone.
    pub fn create(&self, name: &str, cancel: &Cancellation) -> Result<DriveRecord> {
        let name = name.trim();
        if name.is_empty() {
            return Err(ErrorCode::InvalidName.into());
        }
        let manager = ChannelManager::new(self.transport.clone());
        let (channel, marker) = wait(cancellable(&cancel.token(), manager.create(name)))??;
        let record = DriveRecord {
            id: marker.volume_id,
            name: name.to_owned(),
            channel_id: channel.channel.id,
            access_hash: channel.channel.access_hash,
            encrypted: false,
            password_removed: false,
        };
        self.add(record.clone())?;
        // Its first file list, so that the PC or a new install can find it. Without the
        // network now, the next sync posts it.
        let _ = self
            .open(&record.id, None, cancel)
            .and_then(|_| self.sync(&record.id, cancel));
        Ok(record)
    }

    /// Rename a drive of this phone's list, and its channel, as the PC does.
    pub fn rename(&self, id: &str, name: &str, cancel: &Cancellation) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            return Err(ErrorCode::InvalidName.into());
        }
        let record = self
            .drives()?
            .into_iter()
            .find(|drive| drive.id == id)
            .ok_or(ErrorCode::NotFound)?;
        let channel = ChannelRef {
            id: record.channel_id,
            access_hash: record.access_hash,
        };
        wait(cancellable(
            &cancel.token(),
            self.transport.set_title(channel, name),
        ))??;
        let _turn = lock(&self.list);
        let mut drives = self.drives()?;
        for drive in drives.iter_mut().filter(|drive| drive.id == id) {
            drive.name = name.to_owned();
        }
        self.save(drives).map_err(|e| CoreError::Io(e).into())
    }

    /// Give an unencrypted drive a password: new files are encrypted, older ones stay as they
    /// are. Only for a drive whose file list this phone publishes, and with nothing left to send:
    /// another device's log could not be read once the key is in use.
    pub fn enable_encryption(
        &self,
        id: &str,
        store: &dyn KeyStore,
        password: &str,
        cancel: &Cancellation,
    ) -> Result<()> {
        let record = self.record(id)?;
        if record.password_removed {
            return Err(ErrorCode::PasswordRemoved.into());
        }
        if record.encrypted {
            return Err(ErrorCode::AlreadyExists.into());
        }
        // A new key each time: what a failed try left behind protects nothing.
        let held = MemoryKeyStore::new();
        {
            let _one = lock(&self.deriving);
            create_key(&held, password, KdfParams::default())?;
        }
        self.open(id, None, cancel)?;
        if self.sync(id, cancel)? != SyncState::UpToDate {
            return Err(ErrorCode::WrongState.into());
        }
        // The sync may have found one removed on another device.
        if self.record(id)?.password_removed {
            return Err(ErrorCode::PasswordRemoved.into());
        }
        self.require_ours(&record, cancel)?;
        store.save(&held.load()?.ok_or(ErrorCode::KeyUnavailable)?)?;
        self.update(id, |drive| drive.encrypted = true)?;
        lock(&self.open).remove(id);
        self.open(id, Some((store, password)), cancel)?;
        // The drive is encrypted now: a list that did not go is posted by the next sync.
        let _ = self.sync(id, cancel);
        Ok(())
    }

    /// Wrap the drive's key under a new password and publish it. Only for a drive whose file
    /// list this phone publishes; the computer changes the password of its own.
    pub fn change_password(
        &self,
        id: &str,
        store: &dyn KeyStore,
        old: &str,
        new: &str,
        cancel: &Cancellation,
    ) -> Result<()> {
        let record = self.record(id)?;
        if !record.encrypted || record.password_removed {
            return Err(ErrorCode::WrongState.into());
        }
        // Also fetches the wrapped key, and checks the old password.
        self.open(id, Some((store, old)), cancel)?;
        if self.record(id)?.password_removed {
            return Err(ErrorCode::WrongState.into());
        }
        self.require_ours(&record, cancel)?;
        {
            let _one = lock(&self.deriving);
            change_password(store, old, new, KdfParams::default())?;
        }
        // The old password's hint goes with it: a new one is set after this.
        self.keep_hint(id, "")?;
        let envelope = store.load()?;
        if let Some(opened) = lock(&self.open).get_mut(id) {
            opened.envelope = envelope;
        }
        // The new password is in use now: a list that did not go is posted by the next sync.
        let _ = self.sync(id, cancel);
        Ok(())
    }

    fn keep_hint(&self, id: &str, hint: &str) -> Result<()> {
        let folder = self.dir.join("drives").join(id);
        std::fs::create_dir_all(&folder)
            .and_then(|()| write_atomic(&folder, HINT_FILE, hint.as_bytes()))
            .map_err(|e| CoreError::Io(e).into())
    }

    /// What the person wrote to remember the drive's password by, to show where it is asked.
    /// The channel's, when somebody else posted its list; else what was chosen here.
    pub fn password_hint(&self, id: &str, cancel: &Cancellation) -> Result<Option<String>> {
        let record = self.record(id)?;
        if record.password_removed {
            return Ok(None);
        }
        let channel = ChannelRef {
            id: record.channel_id,
            access_hash: record.access_hash,
        };
        let folder = self.dir.join("drives").join(&record.id);
        let local = std::fs::read_to_string(folder.join(HINT_FILE)).ok();
        // Out of reach, what is here is shown.
        let latest = self.head(channel, &cancel.token()).ok().flatten();
        let ours = latest.is_none() || head_is_ours(&folder, latest.as_ref());
        let posted = latest.and_then(|(_, head)| head.password_hint);
        let hint = if ours {
            local.or(posted)
        } else {
            posted.or(local)
        };
        Ok(hint.filter(|hint| !hint.is_empty()))
    }

    /// Keep and publish the hint of the drive's `password`, which it may not contain. An empty
    /// one takes the hint away. Only for a drive whose file list this phone publishes.
    pub fn set_password_hint(
        &self,
        id: &str,
        store: &dyn KeyStore,
        password: &str,
        hint: &str,
        cancel: &Cancellation,
    ) -> Result<()> {
        let record = self.record(id)?;
        if !record.encrypted || record.password_removed {
            return Err(ErrorCode::WrongState.into());
        }
        let hint = hint.trim();
        if !hint_is_safe(password, hint) {
            return Err(ErrorCode::InvalidName.into());
        }
        {
            let _one = lock(&self.deriving);
            unlock_key(store, password)?;
        }
        self.require_ours(&record, cancel)?;
        self.keep_hint(id, hint)?;
        // Kept: a list that did not go is posted by the next sync.
        let _ = self.sync(id, cancel);
        Ok(())
    }

    /// Whether other devices have this drive too: somebody else posted its file list.
    pub fn shared(&self, id: &str, cancel: &Cancellation) -> Result<bool> {
        let record = self.record(id)?;
        let folder = self.folder(id);
        if folder.join(MIRROR_FILE).exists() {
            return Ok(true);
        }
        let latest = self.head(channel_of(&record), &cancel.token())?;
        Ok(!head_is_ours(&folder, latest.as_ref()))
    }

    /// Take a drive off this phone; Telegram keeps it. Refused while this phone has files or
    /// changes that Telegram does not. `forget` drops what the app keeps of it elsewhere.
    pub fn remove_from_phone(
        &self,
        id: &str,
        forget: &dyn Fn() -> Result<()>,
        cancel: &Cancellation,
    ) -> Result<()> {
        self.record(id)?;
        let root = self.folder(id).join("vol");
        let holds = try_holds_a_catalog(&root).map_err(|e| BridgeError::from(CoreError::Io(e)))?;
        if holds {
            // An encrypted drive has to be open already, as the one on the screen is.
            self.open(id, None, cancel)?;
            if self.sync(id, cancel)? == SyncState::Waiting {
                return Err(ErrorCode::Unsent.into());
            }
        }
        let gate = self.gate(id);
        let _turn = wait(cancellable(&cancel.token(), gate.lock()))?;
        // A file may have been saved meanwhile, and a drive the phone only reads is not synced.
        if holds && has_unconfirmed_local_data(&root)? {
            return Err(ErrorCode::Unsent.into());
        }
        self.drop_local(id, REMOVED, forget)
    }

    /// Delete the drive's channel, then everything of it here. There is no undo. Telegram first:
    /// if it refuses or cannot be reached, nothing here is touched. The record goes last, so that
    /// trying again finishes a deletion the app died in.
    pub fn delete_everywhere(
        &self,
        id: &str,
        forget: &dyn Fn() -> Result<()>,
        cancel: &Cancellation,
    ) -> Result<()> {
        let record = self.record(id)?;
        let token = cancel.token();
        let gate = self.gate(id);
        let _turn = wait(cancellable(&token, gate.lock()))?;
        match self.used_by_another(&record, &token)? {
            OtherUse::Used => return Err(ErrorCode::InUse.into()),
            // Not known is let through: a warning about it belongs here.
            OtherUse::Unknown => {}
            OtherUse::Unused => {}
        }
        self.delete_channel(channel_of(&record), &token)?;
        self.drop_local(id, DELETED, forget)
    }

    /// Finish the removals the app died in: part of such a drive may be gone, so that it can no
    /// longer be opened to be removed from its settings. Call it before the drives are listed.
    pub fn finish_removals(&self, forget: &dyn Fn(&str) -> Result<()>) {
        let Ok(files) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for file in files.flatten() {
            let name = file.file_name();
            // A name with a dot is what `write_atomic` was cut off writing.
            let Some(id) = (name.to_str())
                .and_then(|name| name.strip_prefix(LEAVING))
                .filter(|id| !id.contains('.'))
            else {
                continue;
            };
            let gate = self.gate(id);
            // Held: that removal is still running.
            let Ok(_turn) = gate.try_lock() else {
                continue;
            };
            let Ok(how) = std::fs::read_to_string(file.path()) else {
                continue;
            };
            let root = self.folder(id).join("vol");
            // Removing only from the phone failed, and the drive was used since: it stays.
            if how != DELETED && matches!(has_unconfirmed_local_data(&root), Ok(true)) {
                let _ = std::fs::remove_file(file.path());
                continue;
            }
            // What fails stays marked, for the next start.
            let _ = self.drop_local(id, &how, &|| forget(id));
        }
    }

    fn leaving_file(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{LEAVING}{id}"))
    }

    fn delete_channel(&self, channel: ChannelRef, token: &CancellationToken) -> Result<()> {
        let deleting = self.transport.delete_channel(channel);
        let Err(error) = wait(cancellable(token, deleting))? else {
            return Ok(());
        };
        if self.gone(channel, &error, token)? {
            return Ok(());
        }
        Err(error.into())
    }

    /// Whether `error` came from a channel that is gone: see [`may_be_gone`].
    fn gone(
        &self,
        channel: ChannelRef,
        error: &TgError,
        token: &CancellationToken,
    ) -> Result<bool> {
        if !may_be_gone(error) {
            return Ok(false);
        }
        let own = wait(cancellable(token, self.transport.owned_channels()))??;
        Ok(own.iter().all(|info| info.channel.id != channel.id))
    }

    /// Whether another drive here keeps folder files in `record`'s channel, now or before: the PC
    /// can set that up, and deleting the channel would take them. A drive's routes are here once it
    /// was opened; its latest file list has them too, unless it is encrypted. A drive whose own
    /// channel is gone has no list left to read; one that cannot be read refuses with why.
    pub(crate) fn used_by_another(
        &self,
        record: &DriveRecord,
        token: &CancellationToken,
    ) -> Result<OtherUse> {
        let mut others = self.drives()?;
        others.retain(|other| other.id != record.id);
        for other in &others {
            if routed_into(&load_routing(&self.folder(&other.id))?, record.channel_id) {
                return Ok(OtherUse::Used);
            }
        }
        let mut answer = OtherUse::Unused;
        for other in &others {
            let channel = channel_of(other);
            let store = self.lists(channel);
            match wait(cancellable(token, store.latest_unless_newer()))? {
                Ok(latest) => {
                    let folder = self.folder(&other.id);
                    let opened = try_holds_a_catalog(&folder.join("vol")).map_err(CoreError::Io)?;
                    // A list posted after this phone's own may route where its record does not.
                    let newer = (posted_here(&folder).zip(latest.as_ref()))
                        .is_some_and(|(posted, (id, _))| *id > posted);
                    let head = latest.as_ref().map(|(_, head)| head);
                    match published_use(head, opened && !newer, record.channel_id) {
                        OtherUse::Used => return Ok(OtherUse::Used),
                        OtherUse::Unknown => answer = OtherUse::Unknown,
                        OtherUse::Unused => {}
                    }
                }
                Err(SnapshotError::Transport(error)) => {
                    if !self.gone(channel, &error, token)? {
                        return Err(error.into());
                    }
                }
                Err(error) => return Err(restore_error(error)),
            }
        }
        Ok(answer)
    }

    /// Stop the drive's uploads, close it and delete what is here. The caller holds its gate.
    fn drop_local(&self, id: &str, how: &str, forget: &dyn Fn() -> Result<()>) -> Result<()> {
        write_atomic(&self.dir, &format!("{LEAVING}{id}"), how.as_bytes())
            .map_err(CoreError::Io)?;
        let closed = {
            let mut open = lock(&self.open);
            let closed = open.remove(id);
            self.share_read_cache(&open)?;
            closed
        };
        if let Some(opened) = closed {
            // Also ends what a handle still held elsewhere is sending.
            opened.stop.cancel();
            wait(opened.volume.stop_part_uploads(Duration::ZERO));
        }
        forget()?;
        match std::fs::remove_dir_all(self.folder(id)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(CoreError::Io(e).into());
            }
            _ => {}
        }
        let _turn = lock(&self.list);
        let mut drives = self.drives()?;
        drives.retain(|drive| drive.id != id);
        self.save(drives).map_err(CoreError::Io)?;
        // Left over, the next start only finds nothing more to do.
        let _ = std::fs::remove_file(self.leaving_file(id));
        Ok(())
    }

    fn folder(&self, id: &str) -> PathBuf {
        self.dir.join("drives").join(id)
    }

    /// The lock a drive is opened, synced and deleted under.
    fn gate(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        lock(&self.opening)
            .entry(id.to_owned())
            .or_default()
            .clone()
    }

    fn record(&self, id: &str) -> Result<DriveRecord> {
        let drive = self.drives()?.into_iter().find(|drive| drive.id == id);
        Ok(drive.ok_or(ErrorCode::NotFound)?)
    }

    fn update(&self, id: &str, change: impl Fn(&mut DriveRecord)) -> Result<()> {
        let _turn = lock(&self.list);
        let mut drives = self.drives()?;
        drives
            .iter_mut()
            .filter(|drive| drive.id == id)
            .for_each(change);
        self.save(drives).map_err(|e| CoreError::Io(e).into())
    }

    fn require_ours(&self, record: &DriveRecord, cancel: &Cancellation) -> Result<()> {
        let channel = ChannelRef {
            id: record.channel_id,
            access_hash: record.access_hash,
        };
        let latest = self.head(channel, &cancel.token())?;
        if !head_is_ours(&self.dir.join("drives").join(&record.id), latest.as_ref()) {
            return Err(ErrorCode::ReadOnly.into());
        }
        Ok(())
    }

    /// Whether what is sent is read back before it counts, on open drives and later ones.
    pub fn set_verify_uploads(&self, on: bool) {
        let open = lock(&self.open);
        self.verify_uploads.store(on, Ordering::SeqCst);
        for opened in open.values() {
            opened.volume.set_verify_uploads(on);
        }
    }

    /// The most the open drives keep of files already sent, to open them again, all together.
    /// It applies at once.
    pub fn set_read_cache_limit(&self, bytes: u64) -> Result<()> {
        let open = lock(&self.open);
        self.read_cache_limit.store(bytes, Ordering::SeqCst);
        self.share_read_cache(&open)
    }

    /// Give each open drive an equal part of what was chosen, but never of more than half of
    /// what was free: clean files are held by this alone, not by the disk reserve.
    /// shortcut: equal parts, so an idle drive's part goes unused.
    fn share_read_cache(&self, open: &HashMap<String, Opened<T>>) -> Result<()> {
        let chosen = self.read_cache_limit.load(Ordering::SeqCst);
        let each = chosen.min(self.free_bytes / 2) / open.len().max(1) as u64;
        for opened in open.values() {
            opened.volume.set_read_cache_limit(each)?;
        }
        Ok(())
    }

    /// Drop what the open drives keep to open files again; returns the bytes freed.
    /// shortcut: a drive not opened since the app started keeps its cache until it is.
    pub fn clear_read_cache(&self) -> Result<u64> {
        let mut freed = 0;
        for opened in lock(&self.open).values() {
            freed += opened.volume.clear_read_cache()?;
        }
        Ok(freed)
    }

    /// Forget which drives this phone has, for whoever signs in next. Their folders stay: the
    /// same account finds each again, with what had not been uploaded yet.
    pub fn forget(&self) -> Result<()> {
        let _turn = lock(&self.list);
        match std::fs::remove_file(self.list_file()) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(CoreError::Io(e).into()),
            _ => Ok(()),
        }
    }

    /// The drive channels of the signed-in account. Read-only.
    pub fn discover(&self, cancel: &Cancellation) -> Result<Vec<FoundDrive>> {
        let listed = self.drives()?;
        Ok(self
            .volumes(cancel)?
            .into_iter()
            .map(|volume| FoundDrive {
                channel_id: volume.channel.channel.id,
                added: listed
                    .iter()
                    .any(|drive| drive.channel_id == volume.channel.channel.id),
                name: volume.channel.title,
                supported: !volume.unsupported,
            })
            .collect())
    }

    /// Add a drive found by [`Registry::discover`] to this phone's list. Its snapshot says
    /// whether it is encrypted, so a drive that has published none is not found yet: opened now,
    /// it would keep an empty catalog for good.
    pub fn adopt(&self, channel_id: i64, cancel: &Cancellation) -> Result<DriveRecord> {
        let volume = self
            .volumes(cancel)?
            .into_iter()
            .find(|volume| volume.channel.channel.id == channel_id)
            .ok_or(ErrorCode::NotFound)?;
        if volume.unsupported {
            return Err(ErrorCode::UnsupportedSchema.into());
        }
        if self.drives()?.iter().any(|d| d.channel_id == channel_id) {
            return Err(ErrorCode::AlreadyExists.into());
        }
        let channel = volume.channel.channel;
        let token = cancel.token();
        let storage = self.storage(channel, &self.volume_config(), CancellationToken::new());
        let (latest, clear) = head_through(storage.clone(), &token)?;
        let head = latest.ok_or(ErrorCode::NotFound)?.1;
        let mut record = DriveRecord {
            id: volume.marker.volume_id,
            name: volume.channel.title,
            channel_id,
            access_hash: channel.access_hash,
            encrypted: head.encrypted,
            password_removed: false,
        };
        if let Some(clear) = clear {
            let learned = self.learn_removal(&record.id, &storage, &head, clear, None, &token)?;
            record.password_removed = learned.is_some();
        }
        self.add(record.clone())?;
        Ok(record)
    }

    fn volumes(&self, cancel: &Cancellation) -> Result<Vec<DiscoveredVolume>> {
        let manager = ChannelManager::new(self.transport.clone());
        Ok(wait(cancellable(&cancel.token(), manager.discover()))??)
    }

    fn storage(
        &self,
        channel: ChannelRef,
        config: &VolumeConfig,
        stop: CancellationToken,
    ) -> TelegramStorage<T> {
        TelegramStorage::new(
            self.transport.clone(),
            channel,
            storage_config(config),
            stop,
        )
    }

    fn head(&self, channel: ChannelRef, cancel: &CancellationToken) -> Result<Option<(i32, Head)>> {
        let store = self.lists(channel);
        wait(cancellable(cancel, store.latest()))?.map_err(restore_error)
    }

    /// The channel's file lists, as far as they can be read without a key.
    fn lists(&self, channel: ChannelRef) -> SnapshotStore<T> {
        let storage = self.storage(channel, &self.volume_config(), CancellationToken::new());
        SnapshotStore::new(storage, None)
    }

    /// A new phone has no wrapped key yet: the PC publishes it with each encrypted snapshot.
    /// It is stored only once the password has opened it.
    fn unlock(
        &self,
        id: &str,
        channel: ChannelRef,
        store: &dyn KeyStore,
        password: &str,
        cancel: &CancellationToken,
    ) -> Result<MasterKey> {
        let local = store.load()?;
        let is_new = local.is_none();
        let blob = match local {
            Some(blob) => blob,
            None => self
                .head(channel, cancel)?
                .and_then(|(_, head)| head.key_envelope)
                .ok_or(ErrorCode::KeyUnavailable)?,
        };
        let open = |blob: &[u8]| -> telefs_core::error::Result<MasterKey> {
            let held = MemoryKeyStore::new();
            held.save(blob)?;
            let _one = lock(&self.deriving);
            unlock_key(&held, password)
        };
        match open(&blob) {
            Ok(key) => {
                if is_new {
                    store.save(&blob)?;
                }
                Ok(key)
            }
            // Its password was changed on the PC: the channel has the key under the new one.
            // Never from a head of this phone's, which may be older than the key kept here.
            Err(CoreError::BadPassword) if !is_new => {
                let folder = self.dir.join("drives").join(id);
                let head = match self.head(channel, cancel) {
                    // A newer TeleFS may have changed the password: say that, not that it is wrong.
                    Err(error) if error.code == ErrorCode::UnsupportedSchema => return Err(error),
                    head => head.ok().flatten(),
                };
                let newer = head
                    .filter(|head| !head_is_ours(&folder, Some(head)))
                    .and_then(|(_, head)| head.key_envelope)
                    .filter(|newer| *newer != blob)
                    .ok_or(CoreError::BadPassword)?;
                let key = open(&newer)?;
                store.save(&newer)?;
                Ok(key)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// The limits every drive of this phone opens with.
    pub fn volume_config(&self) -> VolumeConfig {
        let mut config = VolumeConfig {
            boot_id: self.boot_id.clone(),
            ..VolumeConfig::default()
        };
        self.profile.apply_to(&mut config);
        // The upload buffer is on the disk, within the same limit: Android can kill the process
        // at any time, and what was only in RAM would be lost.
        config.memory_staging = false;
        config
    }

    /// What a drive's volume opens with: the app copies a file whole when it takes at most half
    /// of what is free, so its upload buffer holds that much.
    pub fn drive_config(&self) -> VolumeConfig {
        let mut config = self.volume_config();
        config.staging_limit = config.staging_limit.max(Some(self.free_bytes / 2));
        // Unsent data is held by the staging limit and sent files by the read cache's size,
        // which can be changed while the drive is open: the shared limit must not cut either.
        config.cache_limit = config.cache_limit.max(self.free_bytes);
        config
    }

    /// An encrypted drive needs `unlock` (where its wrapped key is, and the password) the first
    /// time in this process. Once open it stays open, and later calls share its volume.
    ///
    /// Opening waits only for another call opening the same drive. `cancel` ends that wait and
    /// the restore from the channel; a later call starts the restore over.
    pub fn open(
        &self,
        id: &str,
        unlock: Option<(&dyn KeyStore, &str)>,
        cancel: &Cancellation,
    ) -> Result<Drive<TelegramStorage<T>>> {
        // The list first: a drive left open by whoever was signed in before is not to be reached.
        let record = self
            .drives()?
            .into_iter()
            .find(|drive| drive.id == id)
            .ok_or(ErrorCode::NotFound)?;
        if let Some(opened) = lock(&self.open).get(id) {
            return Ok(opened.drive());
        }
        let gate = self.gate(id);
        let token = cancel.token();
        let _turn = wait(cancellable(&token, gate.lock()))?;
        // Whoever held the lock may have deleted the drive, or opened it.
        self.record(id)?;
        if let Some(opened) = lock(&self.open).get(id) {
            return Ok(opened.drive());
        }
        let channel = ChannelRef {
            id: record.channel_id,
            access_hash: record.access_hash,
        };
        let config = self.drive_config();
        let stop = CancellationToken::new();
        let storage = self.storage(channel, &config, stop.clone());
        let folder = self.dir.join("drives").join(&record.id);
        let root = folder.join("vol");
        let io = |e: std::io::Error| BridgeError::from(CoreError::Io(e));
        let mirror = folder.join(MIRROR_FILE);
        // Asked through the drive's own storage, which then knows whether it may send. Read
        // first, as the head may say that the password is gone; a failure is dealt with below.
        let read = head_through(storage.clone(), &token);
        let mut clear = removal::open_key(&folder)?;
        if clear.is_none()
            && let Ok((Some((_, head)), Some(open))) = &read
        {
            let routing = load_routing(&folder)?;
            storage.configure_routes(&routing.folder_channels, &routing.known_channels);
            // The drive's key, when the password given opens it.
            let known = unlock.and_then(|(store, password)| {
                self.unlock(id, channel, store, password, &token).ok()
            });
            let open = open.clone();
            clear = self.learn_removal(id, &storage, head, open, known.as_ref(), &token)?;
        }
        let removed = clear.is_some();
        let key = match clear {
            Some(key) => Some(key),
            None if record.encrypted => {
                let (store, password) = unlock.ok_or(ErrorCode::KeyUnavailable)?;
                Some(self.unlock(id, channel, store, password, &token)?)
            }
            None => None,
        };
        // Without the password's envelope here, the head's is published again as it is.
        let envelope = match unlock {
            Some((store, _)) if record.encrypted && !removed => store.load()?,
            _ => None,
        };
        // Out of reach, or saved by a newer TeleFS, the drive opens as it was left.
        let latest = match read {
            Ok((latest, _)) => Some(latest),
            Err(_) if try_holds_a_catalog(&root).map_err(io)? => None,
            Err(error) => return Err(error),
        };
        let read_only = match &latest {
            Some(latest) => !may_change(&folder, latest.as_ref()),
            None => mirror.exists(),
        };
        // An untouched copy is restored anew, which is how the PC's changes reach it.
        let refresh = latest.is_some() && mirror.exists();
        let fresh = !try_holds_a_catalog(&root).map_err(io)?;
        recover_catalog(
            &folder,
            &root,
            &storage,
            key.as_ref(),
            latest,
            refresh,
            &token,
        )?;
        if refresh && !read_only {
            std::fs::remove_file(&mirror).map_err(io)?;
        }
        if fresh && read_only {
            std::fs::write(&mirror, b"").map_err(io)?;
        }
        let routing = load_routing(&folder)?;
        storage.configure_routes(&routing.folder_channels, &routing.known_channels);
        let drive = Drive::open_drive(&root, Arc::new(storage.clone()), config, key.as_ref())?;
        // As on the PC: the routed folders' dialogs, and the chats whose files were imported,
        // which only the catalog names here.
        let mut dialogs: Vec<i64> = (routing.folder_channels.values())
            .map(|route| route.dialog_id)
            .collect();
        let imported = drive.volume.remote_view_refs()?;
        dialogs.extend(imported.iter().filter_map(decode_dialog_ref).map(|r| r.0));
        storage.configure_dialog_views(&dialogs);
        // This phone publishes no snapshot, so it cannot tell which remote parts the ones in the
        // channel still refer to: none may be deleted.
        drive.volume.set_snapshot_floor(Some(0))?;
        if removed {
            drive.volume.set_sealing(false);
        }
        if !read_only {
            // Before anything is changed here: what a restored list holds is not this phone's.
            drive.volume.sync_enroll(&device_name(&folder)?)?;
        }
        let opened = Opened {
            volume: drive.volume,
            storage,
            key,
            envelope,
            read_only,
            stop,
        };
        let drive = opened.drive();
        let mut open = lock(&self.open);
        // Under the lock, so that a switch changed meanwhile is not missed.
        opened
            .volume
            .set_verify_uploads(self.verify_uploads.load(Ordering::SeqCst));
        open.insert(record.id, opened);
        self.share_read_cache(&open)?;
        Ok(drive)
    }

    /// Bring an open drive's file list and the channel's in step: the PC's changes are applied
    /// here and this phone's are posted to the drive's change log. A drive whose head is this
    /// phone's also gets a new one, so that the files are found after a reinstall. A head
    /// somebody else posted is never replaced.
    pub fn sync(&self, id: &str, cancel: &Cancellation) -> Result<SyncState> {
        self.sync_with(id, None, false, cancel)
    }

    /// [`Registry::sync`]; `replacement` is a recovery envelope to publish in place of the one
    /// kept here (empty for none), whether or not anything else changed. `removing` publishes
    /// the drive's key in the clear, which takes its password off.
    fn sync_with(
        &self,
        id: &str,
        replacement: Option<&[u8]>,
        removing: bool,
        cancel: &Cancellation,
    ) -> Result<SyncState> {
        let (volume, storage, key, envelope, read_only) = {
            let open = lock(&self.open);
            let opened = open.get(id).ok_or(ErrorCode::NotFound)?;
            (
                opened.volume.clone(),
                opened.storage.clone(),
                opened.key.clone(),
                opened.envelope.clone(),
                opened.read_only,
            )
        };
        let token = cancel.token();
        let store = SnapshotStore::new(storage.clone(), key.clone());
        let folder = self.folder(id);
        let mut removed = removing || removal::open_key(&folder)?.is_some();
        if read_only {
            // Found to be newer, the list is looked at again: to say so, or to let the drive go.
            if storage.newer_list() == Some(true) {
                wait(cancellable(&token, store.latest()))?.map_err(restore_error)?;
            } else if !removed && key.is_some() {
                // The computer may have removed the password meanwhile.
                let latest = wait(cancellable(&token, store.latest()))?;
                if let Ok(Some((_, head))) = latest
                    && let Some(open) = store.open_key_seen()
                {
                    self.learn_removal(id, &storage, &head, open, key.as_ref(), &token)?;
                }
            }
            return Ok(SyncState::ReadOnly);
        }
        let gate = self.gate(id);
        let _turn = wait(cancellable(&token, gate.lock()))?;
        self.record(id)?;
        // It would put back the envelope that the set-up is replacing.
        if replacement.is_none() && !removing && lock(&self.setting_up).contains(id) {
            return Ok(SyncState::Waiting);
        }
        let latest = wait(cancellable(&token, store.latest_with_recovery()))?;
        let (latest, posted) = (latest.map_err(restore_error)?)
            .map_or((None, None), |(head, envelope)| (Some(head), envelope));
        // A release that does not know the field dropped it: put it back, as below.
        let lost = removed && store.open_key_seen().is_none();
        if !removed
            && key.is_some()
            && let Some((_, head)) = &latest
            && let Some(open) = store.open_key_seen()
        {
            let learned = self.learn_removal(id, &storage, head, open, key.as_ref(), &token)?;
            removed = learned.is_some();
        }
        if !may_change(&folder, latest.as_ref()) {
            return Ok(SyncState::ReadOnly);
        }
        let device = device_name(&folder)?;
        let log = SyncLog::new(storage.clone(), key.clone(), SyncSendGate::new(true));
        wait(log.sync_once(&volume, || Some(device.clone()), &token)).map_err(
            |error| match error {
                SyncError::Log(error) => restore_error(error),
                SyncError::Drive(error) => error.into(),
            },
        )?;
        if token.is_cancelled() {
            return Err(ErrorCode::Cancelled.into());
        }
        let stats = volume.stats()?;
        let (records, waiting) = volume.sync_unsent()?;
        if !records.is_empty()
            || waiting != 0
            || stats.queue.pending_bytes != 0
            || stats.queue.failed_bytes != 0
            || stats.queue.unverified != 0
        {
            return Ok(SyncState::Waiting);
        }
        if !head_is_ours(&folder, latest.as_ref()) {
            return Ok(SyncState::UpToDate);
        }
        let position = volume.sync_seen_position()?;
        let export = folder.join("publish.db");
        let io = |e: std::io::Error| BridgeError::from(CoreError::Io(e));
        let _ = std::fs::remove_file(&export);
        let (taken_ms, fingerprint) = volume.export_catalog_with_fingerprint(&export)?;
        let bytes = std::fs::read(&export).map_err(io)?;
        std::fs::remove_file(&export).map_err(io)?;
        // An encrypted head carries the wrapped key, as the PC's does, for a new device to open.
        // Ours first: after a password change the channel's head still has the old one.
        let envelope = envelope.or_else(|| latest.as_ref()?.1.key_envelope.clone());
        let chosen = std::fs::read_to_string(folder.join(HINT_FILE)).ok();
        let hint = (chosen.clone())
            .or_else(|| latest.as_ref()?.1.password_hint.clone())
            .unwrap_or_default();
        // With the key and its hint: either is published although no file changed.
        let fingerprint: String = (fingerprint.iter())
            .chain(envelope.iter().flatten())
            .chain(hint.as_bytes())
            .map(|b| format!("{b:02x}"))
            .collect();
        let last = std::fs::read_to_string(folder.join(FINGERPRINT_FILE)).ok();
        let wanted = match replacement {
            Some(envelope) => Some(envelope.to_vec()),
            None => recovery::kept(&folder)?,
        };
        // A release that does not know the field dropped it: put it back.
        let dropped =
            lost || (wanted.as_ref()).is_some_and(|wanted| *wanted != posted.unwrap_or_default());
        let unchanged = latest.is_some() && last.as_deref() == Some(&fingerprint);
        if unchanged && !dropped && !removing && replacement.is_none() {
            return Ok(SyncState::UpToDate);
        }
        let routing = RemoteRouting {
            known_channels: storage.synced_channels(),
            ..load_routing(&folder)?
        };
        let store = store
            .with_key_envelope(envelope)
            .with_password_hint(chosen)
            .with_recovery(wanted)
            .with_password_removed(removed)
            .with_sync_position(Some(position));
        let expected = latest.map(|(id, _)| id);
        // The head there is this phone's: say so by its id before the note moves to the next.
        if let Some(id) = expected {
            write_atomic(&folder, PUBLISHED_FILE, id.to_string().as_bytes()).map_err(io)?;
        }
        let note = posting(taken_ms, expected);
        write_atomic(&folder, PUBLISHING_FILE, note.as_bytes()).map_err(io)?;
        let publishing = store.publish_if_head(&bytes, taken_ms, routing, expected);
        let head = match wait(cancellable(&token, publishing))? {
            Ok(head) => head,
            Err(SnapshotError::HeadChanged) => return Ok(SyncState::Waiting),
            Err(error) => return Err(restore_error(error)),
        };
        match wait(cancellable(&token, store.latest()))?.map_err(restore_error)? {
            Some((id, posted)) if posted.snapshot.msg == head.snapshot.msg => {
                write_atomic(&folder, PUBLISHED_FILE, id.to_string().as_bytes()).map_err(io)?;
                write_atomic(&folder, FINGERPRINT_FILE, fingerprint.as_bytes()).map_err(io)?;
                Ok(SyncState::UpToDate)
            }
            _ => Ok(SyncState::Waiting),
        }
    }

    fn list_file(&self) -> PathBuf {
        self.dir.join("drives.json")
    }

    /// Written aside and renamed: a crash never leaves half a list.
    fn save(&self, drives: Vec<DriveRecord>) -> std::io::Result<()> {
        let list = DriveList {
            version: LIST_VERSION,
            drives,
        };
        write_atomic(&self.dir, "drives.json", &serde_json::to_vec(&list)?)
    }
}

/// The newest file list, and the drive's key when the channel has it in the clear.
type Seen = (Option<(i32, Head)>, Option<MasterKey>);

/// The channel's file list, as `storage` sees it.
fn head_through<T: Transport>(
    storage: TelegramStorage<T>,
    cancel: &CancellationToken,
) -> Result<Seen> {
    let store = SnapshotStore::new(storage, None);
    let latest = wait(cancellable(cancel, store.latest()))?.map_err(restore_error)?;
    Ok((latest, store.open_key_seen()))
}

/// Made once per installation: a reinstalled phone reads its old records as another's.
fn device_name(folder: &Path) -> Result<String> {
    let file = folder.join(DEVICE_FILE);
    if let Ok(name) = std::fs::read_to_string(&file) {
        return Ok(name);
    }
    let random = VolumeMarker::new_random()
        .map_err(|_| ErrorCode::Io)?
        .volume_id;
    let name = format!("phone-{}", &random[..8]);
    write_atomic(folder, DEVICE_FILE, name.as_bytes()).map_err(CoreError::Io)?;
    Ok(name)
}

fn channel_of(record: &DriveRecord) -> ChannelRef {
    ChannelRef {
        id: record.channel_id,
        access_hash: record.access_hash,
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Drop `operation` if the caller gives up before it ends.
async fn cancellable<F: Future>(token: &CancellationToken, operation: F) -> Result<F::Output> {
    tokio::select! {
        biased;
        () = token.cancelled() => Err(ErrorCode::Cancelled.into()),
        output = operation => Ok(output),
    }
}

const ROUTING_FILE: &str = "routes.json";

/// A missing catalog is restored from the channel before a volume may be created over it: an
/// empty one would hide what another device saved. A channel without a snapshot starts empty.
/// With `refresh`, the catalog here is an untouched copy, replaced only once the new one is whole.
#[allow(clippy::too_many_arguments)]
fn recover_catalog<T: Transport>(
    folder: &Path,
    root: &Path,
    storage: &TelegramStorage<T>,
    key: Option<&MasterKey>,
    head: Option<Option<(i32, Head)>>,
    refresh: bool,
    cancel: &CancellationToken,
) -> Result<()> {
    let io = |e: std::io::Error| BridgeError::from(CoreError::Io(e));
    // A power loss can keep the name of a catalog and lose its contents.
    let catalog = root.join("catalog.db");
    let catalog_exists = catalog.try_exists().map_err(io)?;
    if !refresh
        && catalog_exists
        && (!catalog.is_file() || try_holds_a_catalog(root).map_err(io)?)
    {
        return Ok(());
    }
    std::fs::create_dir_all(root).map_err(io)?;
    // A cache directory and SQLite sidecars are expected around a catalog. Preserve them when a
    // remote snapshot can replace the empty database, and refuse to create an empty drive if it
    // is all that remains locally.
    let mut cache_exists = false;
    let mut has_recovery_data = false;
    // A copy to be replaced holds nothing of this phone's to look after.
    let looked_at = if refresh { 0 } else { usize::MAX };
    for entry in std::fs::read_dir(root).map_err(io)?.take(looked_at) {
        let entry = entry.map_err(io)?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return Err(ErrorCode::Integrity.into());
        };
        let kind = entry.file_type().map_err(io)?;
        match name {
            "catalog.db" if kind.is_file() && entry.metadata().map_err(io)?.len() == 0 => {}
            "catalog.db-wal" | "catalog.db-shm" | "catalog.db-journal" if kind.is_file() => {
                has_recovery_data = true;
            }
            "cache" if kind.is_dir() => {
                cache_exists = true;
                let cache_has_entries = std::fs::read_dir(entry.path())
                    .map_err(io)?
                    .next()
                    .is_some();
                has_recovery_data |= cache_has_entries;
            }
            _ if is_before_restore(name, "cache") && kind.is_dir() => {
                has_recovery_data = true;
            }
            _ if is_catalog_backup(name) && kind.is_file() => {
                has_recovery_data = true;
            }
            _ => return Err(ErrorCode::Integrity.into()),
        }
    }
    let staged = folder.join("catalog.restore.db");
    // What an interrupted restore left: SQLite would apply an old journal to the new file.
    for end in ["", "-wal", "-shm", "-journal"] {
        match std::fs::remove_file(folder.join(format!("catalog.restore.db{end}"))) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(e)),
            _ => {}
        }
    }
    let store = SnapshotStore::new(storage.clone(), key.cloned());
    // The head was already asked for; `None` only when it could not be and a catalog is here.
    let restoring = async {
        match head.flatten() {
            Some(head) => store.restore_head_to_with_routing(&staged, head).await,
            None => Err(SnapshotError::NoSnapshot),
        }
    };
    let routing = match wait(cancellable(cancel, restoring))? {
        Ok((_, routing, _)) => routing,
        Err(SnapshotError::NoSnapshot) if refresh => return Ok(()),
        Err(SnapshotError::NoSnapshot) => {
            if has_recovery_data {
                return Err(ErrorCode::Integrity.into());
            }
            if catalog_exists {
                std::fs::remove_file(&catalog).map_err(io)?;
            }
            return Ok(());
        }
        Err(error) => return Err(restore_error(error)),
    };
    // The routes first: once the catalog is in place nothing restores them again.
    let json = serde_json::to_vec(&routing).map_err(|_| ErrorCode::Integrity)?;
    write_atomic(folder, ROUTING_FILE, &json).map_err(io)?;
    if refresh {
        remove_copy(root).map_err(io)?;
    } else {
        if cache_exists {
            move_before_restore(root, "cache").map_err(io)?;
        }
        for name in [
            "catalog.db",
            "catalog.db-wal",
            "catalog.db-shm",
            "catalog.db-journal",
        ] {
            move_before_restore(root, name).map_err(io)?;
        }
    }
    install_catalog(root, &staged).map_err(io)
}

/// Everything of an untouched copy, but not what an earlier recovery set aside.
fn remove_copy(root: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if is_catalog_backup(&name) || is_before_restore(&name, "cache") {
            continue;
        }
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(entry.path())?;
        } else {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

fn is_before_restore(name: &str, original: &str) -> bool {
    let base = format!("{original}.before-restore");
    name == base
        || name
            .strip_prefix(&format!("{base}."))
            .is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()))
}

fn is_catalog_backup(name: &str) -> bool {
    [
        "catalog.db",
        "catalog.db-wal",
        "catalog.db-shm",
        "catalog.db-journal",
    ]
    .into_iter()
    .any(|original| is_before_restore(name, original))
}

fn next_before_restore(root: &Path, name: &str) -> std::io::Result<PathBuf> {
    let mut generation = 0u64;
    loop {
        let suffix = if generation == 0 {
            format!("{name}.before-restore")
        } else {
            format!("{name}.before-restore.{generation}")
        };
        let path = root.join(suffix);
        match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(path),
            Err(e) => return Err(e),
            Ok(_) => {
                generation = generation.checked_add(1).ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::AlreadyExists,
                        "no catalog recovery backup name available",
                    )
                })?;
            }
        }
    }
}

fn move_before_restore(root: &Path, name: &str) -> std::io::Result<()> {
    let from = root.join(name);
    match std::fs::symlink_metadata(&from) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
        Ok(_) => {}
    }
    let to = next_before_restore(root, name)?;
    std::fs::rename(&from, &to)?;
    Ok(())
}

fn load_routing(folder: &Path) -> Result<RemoteRouting> {
    match std::fs::read(folder.join(ROUTING_FILE)) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).map_err(|_| ErrorCode::Integrity)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(RemoteRouting::default()),
        Err(e) => Err(CoreError::Io(e).into()),
    }
}

fn restore_error(error: SnapshotError) -> BridgeError {
    match error {
        SnapshotError::Transport(error) => error.into(),
        SnapshotError::Storage(error) => CoreError::Storage(error).into(),
        SnapshotError::Io(error) => CoreError::Io(error).into(),
        SnapshotError::KeyRequired => ErrorCode::KeyUnavailable.into(),
        SnapshotError::Decrypt => ErrorCode::BadPassword.into(),
        SnapshotError::UnsupportedVersion(_) | SnapshotError::UnsupportedCatalogSchema { .. } => {
            ErrorCode::UnsupportedSchema.into()
        }
        SnapshotError::HeadChanged => ErrorCode::StorageTransient.into(),
        _ => ErrorCode::Integrity.into(),
    }
}

/// Written aside and renamed: a crash never leaves half a file.
fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let temp = dir.join(format!("{name}.tmp"));
    let mut file = std::fs::File::create(&temp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    std::fs::rename(&temp, dir.join(name))
}
