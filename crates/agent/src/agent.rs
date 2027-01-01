//! The agent proper: drive registry, mounting, background work and the IPC handler.
//!
//! The drive map and `persist` locks never cross an `.await`. Per-drive `run` and the auth-flow
//! lock serialize stateful operations for one drive or one login flow.

use crate::config::Paths;
use crate::distribution;
use crate::drive::{
    DriveRecord, FileKeyStore, WriteSettings, apply_write_settings, cache_dir_for_drive,
    cache_dirty_bytes, custom_cache_base, is_portuguese, load_drives, load_write_settings,
    local_data_dirs, new_drive_id, read_sidecar, save_drives, volume_config, write_file_atomically,
};
use crate::folder_watch;
use crate::listing::Listings;
use crate::localday::day_start_ms;
use crate::logging;
use crate::mounter::{MountHandle, Mounter};
use crate::schedule::{Clock, latest_occurrence_day};
use crate::snapshots::{self, Ledger};
use serde::{Deserialize, Serialize};
use shared_channel::{OtherUse, may_be_gone, published_use};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use telefs_core::cache::RamBudget;
use telefs_core::crypto::{
    KdfParams, KeyStore, MasterKey, MemoryKeyStore, change_password, create_key, hint_is_safe,
    unlock_key,
};
use telefs_core::error::{CoreError, ErrorKind};
use telefs_core::path::{MAX_COMPONENT_UTF16, validate_component};
use telefs_core::storage::RemoteStorage;
use telefs_core::upgrade::{
    BACKUP_CURSOR, BACKUP_LEDGER, BACKUP_PENDING, changed_by_older_release, not_upgraded,
    only_copy_elsewhere, upgrade_volume,
};
use telefs_core::volume::{
    ImportOptions, RemoteViewFile, SentPack, UnlistedFiles,
    UploadFileProgress as CoreUploadFileProgress, UploadFileState as CoreUploadFileState,
    UploadWindow, UploadWorkTimings, Volume, VolumeStats,
};
use telefs_core::volume::{
    catalog_identity, delete_encrypted_files, encrypted_files, has_stored_data,
    has_unconfirmed_local_data, sync_owner, try_holds_a_catalog,
};
use telefs_ipc::conn::Handler;
use telefs_ipc::protocol::SyncStatus;
use telefs_ipc::protocol::*;
use telefs_telegram::auth::{Auth, AuthError, AuthState};
use telefs_telegram::channel::ChannelManager;
use telefs_telegram::error::{TgError, classify};
use telefs_telegram::secrets::{ApiCreds, SecretStore};
use telefs_telegram::snapshot::{
    Head, NEWER_DRIVE, RemoteRouting, SnapshotError, SnapshotStore, install_catalog,
};
use telefs_telegram::storage::{StorageConfig, SyncSendGate, TelegramStorage, encode_dialog_ref};
use telefs_telegram::sync_log::{SyncError, SyncLog};
use telefs_telegram::transport::{
    ChannelRef, ChannelRoute, ChatDocument, DialogKind, Transport, Wanted, document_category,
};
use tokio::sync::{Mutex as AsyncMutex, broadcast, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

mod recovery;
mod removal;
mod versions;

type Vol<T> = Volume<TelegramStorage<T>>;

#[derive(Serialize, Deserialize)]
struct ImportedChatsFile {
    version: u32,
    chats: Vec<ImportedChatInfo>,
}

/// Whether a failed session check only means Telegram could not be reached right now.
fn session_error_is_transient(error: &AuthError) -> bool {
    match error {
        AuthError::FloodWait(_)
        | AuthError::TooManyRequests
        | AuthError::SessionCheckTimeout(_) => true,
        AuthError::Transport(e) => matches!(
            telefs_telegram::error::classify(e),
            telefs_telegram::error::Action::RetryNow | telefs_telegram::error::Action::Flood(_)
        ),
        _ => false,
    }
}

fn agent_version_with_suffix(package_version: &str, suffix: &str) -> String {
    format!("{package_version}-{suffix}")
}

/// The version the window shows: the commit tells builds of one version apart.
fn with_commit(version: String, commit: &str) -> String {
    format!("{version} {commit}").trim_end().to_owned()
}

fn agent_version() -> String {
    with_commit(
        agent_version_with_suffix(env!("CARGO_PKG_VERSION"), env!("TELEFS_BUILD_SUFFIX")),
        env!("TELEFS_BUILD_COMMIT"),
    )
}

fn load_imported_chats(path: &Path) -> Result<BTreeMap<i64, ImportedChatInfo>, String> {
    match std::fs::read(path) {
        Ok(bytes) => {
            let mut value: serde_json::Value =
                serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            let sidecar = read_sidecar(&path.with_file_name("imported-chat-options.json"));
            let mut wide = false;
            for chat in value["chats"].as_array_mut().into_iter().flatten() {
                let extra = chat["id"]
                    .as_i64()
                    .and_then(|id| sidecar.get(&id.to_string()));
                let Some(chat) = chat.as_object_mut() else {
                    continue;
                };
                if chat.contains_key("options") {
                    wide = true;
                } else if let Some(options) = extra {
                    chat.insert("options".into(), options.clone());
                }
            }
            let file: ImportedChatsFile =
                serde_json::from_value(value).map_err(|e| e.to_string())?;
            if file.version != 1 {
                return Err(format!(
                    "imported chats have unsupported version {}",
                    file.version
                ));
            }
            if wide {
                save_imported_chats(path, &file.chats)?;
            }
            Ok(file.chats.into_iter().map(|chat| (chat.id, chat)).collect())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e.to_string()),
    }
}

fn save_imported_chats(path: &Path, chats: &[ImportedChatInfo]) -> Result<(), String> {
    let dir = path.parent().ok_or("no parent directory")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut value = serde_json::to_value(ImportedChatsFile {
        version: 1,
        chats: chats.to_vec(),
    })
    .map_err(|e| e.to_string())?;
    let sidecar_path = path.with_file_name("imported-chat-options.json");
    let mut sidecar = read_sidecar(&sidecar_path);
    for chat in value["chats"].as_array_mut().into_iter().flatten() {
        let id = chat["id"].as_i64();
        let options = chat.as_object_mut().and_then(|chat| chat.remove("options"));
        if let (Some(id), Some(options)) = (id, options) {
            sidecar.insert(id.to_string(), options);
        }
    }
    let extra = serde_json::to_vec(&sidecar).map_err(|e| e.to_string())?;
    write_file_atomically(&sidecar_path, &extra)?;
    let bytes = serde_json::to_vec(&value).map_err(|e| e.to_string())?;
    write_file_atomically(path, &bytes)
}

/// How long renaming a mapped channel may take: the folder sync waits for it.
const CHANNEL_RENAME_DEADLINE: Duration = Duration::from_secs(30);

/// Chunks of one part sent side by side.
const UPLOAD_PARALLELISM: usize = 32;

/// Room the file rows of an upload progress reply may take, leaving the rest of the IPC frame to
/// the totals and the envelope.
const PROGRESS_ROWS_BYTES: usize = telefs_ipc::frame::MAX_FRAME - (64 << 10);

/// Rows of one kind read for a reply: a row takes over 200 bytes, so no more of them fit.
const ROWS_LISTED: usize = PROGRESS_ROWS_BYTES / 200;

/// Leave out the packages and rows that do not fit one frame, adding the rows to `omitted` (a
/// packaged file is there already). Finished packages and finished rows are the first left out,
/// then the queued ones, which show no progress.
fn fit_one_frame(drives: &mut [DriveUploadProgress], now_ms: i64) {
    fn size(item: &impl serde::Serialize) -> usize {
        serde_json::to_vec(item).map_or(0, |json| json.len() + 1)
    }
    let total: usize = drives
        .iter()
        .map(|d| d.files.iter().map(size).sum::<usize>() + d.packs.iter().map(size).sum::<usize>())
        .sum();
    if total <= PROGRESS_ROWS_BYTES {
        return;
    }
    let share = PROGRESS_ROWS_BYTES / drives.len().max(1);
    for drive in drives {
        let mut used = 0;
        drive
            .packs
            .sort_by_key(|pack| pack.sending == 0 && pack.paused == 0);
        let fits = drive.packs.iter().take_while(|pack| {
            used += size(*pack);
            used <= share
        });
        let keep = fits.count();
        drive.packs.truncate(keep);
        drive.packs.sort_by_key(|pack| pack.pack);
        drive.files.sort_by_key(|file| match file.state {
            UploadFileState::Queued => 1,
            UploadFileState::Confirmed | UploadFileState::Cancelled => 2,
            _ => 0,
        });
        let fits = drive.files.iter().take_while(|file| {
            used += size(*file);
            used <= share
        });
        let keep = fits.count();
        for file in drive.files.drain(keep..) {
            drive
                .omitted
                .add_since(&file, now_ms, drive.transfer_since_ms);
        }
    }
}

/// The rows, packages and sums of one drive's reply.
fn drive_rows(
    window: UploadWindow,
    grouping: bool,
    now_ms: i64,
    since_ms: Option<i64>,
) -> (Vec<UploadFileProgress>, Vec<UploadPack>, UploadTotals) {
    use CoreUploadFileState as State;
    let mut omitted = UploadTotals::default();
    let (files, mut packs) = if grouping {
        group_listed_packs(
            window.files,
            &window.sent,
            &window.unlisted,
            &mut omitted,
            now_ms,
            since_ms,
        )
    } else {
        (window.files, Vec::new())
    };
    for of in window.unlisted {
        let mut totals = UploadTotals {
            files: of.files,
            ..UploadTotals::default()
        };
        if of.state == State::Confirmed {
            let (files, bytes) = match since_ms {
                Some(_) => (of.since_files, of.since_bytes),
                None => (of.recent_files, of.recent_bytes),
            };
            totals.finished_files = files;
            totals.finished_bytes = bytes;
            totals.total_bytes = bytes;
            totals.sent_bytes = bytes;
        } else {
            totals.active = of.files;
            totals.total_bytes = of.bytes;
            if of.state == State::Queued {
                totals.queued_parts = of.parts;
                totals.retrying = of.retrying;
            }
        }
        omitted.merge(&totals);
        let Some((id, _)) = of.pack else {
            continue;
        };
        // group_listed_packs made it: an unsent file keeps its whole copy on screen
        let Some(pack) = packs.iter_mut().find(|pack| pack.pack == id) else {
            continue;
        };
        pack.files += of.files;
        pack.bytes += of.bytes;
        match of.state {
            State::Queued => pack.sending += of.files,
            _ => pack.paused += of.files,
        }
    }
    (
        files.into_iter().map(upload_file_info).collect(),
        packs,
        omitted,
    )
}

#[cfg(test)]
fn group_packs(
    files: Vec<CoreUploadFileProgress>,
    summed: &[SentPack],
    omitted: &mut UploadTotals,
    now_ms: i64,
    since_ms: Option<i64>,
) -> (Vec<CoreUploadFileProgress>, Vec<UploadPack>) {
    group_listed_packs(files, summed, &[], omitted, now_ms, since_ms)
}

/// Takes the small files of a drive that groups them out of the rows: a packaged one is summed
/// into its package, one still being copied is only counted. A failed one keeps its row too, for
/// its retry. What leaves the rows is added to `omitted`.
fn group_listed_packs(
    files: Vec<CoreUploadFileProgress>,
    summed: &[SentPack],
    unlisted: &[UnlistedFiles],
    omitted: &mut UploadTotals,
    now_ms: i64,
    since_ms: Option<i64>,
) -> (Vec<CoreUploadFileProgress>, Vec<UploadPack>) {
    use CoreUploadFileState as State;
    let mut rows = Vec::new();
    let mut sent = Vec::new();
    // per package: its copy, its sums and whether it is still worth showing
    let mut packs = BTreeMap::<u64, (u64, UploadPack, bool)>::new();
    for file in files {
        let small = file.size <= BUNDLE_MAX_FILE;
        let kept = matches!(file.state, State::Failed | State::Unverified);
        match file.pack {
            Some((id, first)) if small => {
                let (_, pack, recent) = packs.entry(id).or_insert_with(|| {
                    let pack = UploadPack {
                        pack: id,
                        ..UploadPack::default()
                    };
                    (first, pack, false)
                });
                let done = file.state == State::Confirmed;
                pack.files += 1;
                pack.bytes += file.size;
                pack.sent_files += u64::from(done);
                pack.sent_bytes += if done { file.size } else { file.bytes_sent };
                pack.sending += u64::from(matches!(file.state, State::Queued | State::Sending));
                pack.paused += u64::from(matches!(file.state, State::Paused | State::Pausing));
                pack.rows += u64::from(kept);
                *recent |= !done
                    || file
                        .finished_at_ms
                        .is_some_and(|at| now_ms.saturating_sub(at) <= RECENT_FINISHED_MS);
            }
            None if small && file.state == State::Queued => {}
            _ => {
                rows.push(file);
                continue;
            }
        }
        if kept {
            rows.push(file);
        } else if file.state == State::Confirmed {
            sent.push(file);
        } else {
            omitted.add_since(&upload_file_info(file), now_ms, since_ms);
        }
    }
    for of in summed {
        let (_, pack, recent) = packs.entry(of.pack).or_insert_with(|| {
            let pack = UploadPack {
                pack: of.pack,
                ..UploadPack::default()
            };
            (of.first, pack, false)
        });
        pack.files += of.files;
        pack.bytes += of.bytes;
        pack.sent_files += of.files;
        pack.sent_bytes += of.bytes;
        *recent |= now_ms.saturating_sub(of.last_finished_ms) <= RECENT_FINISHED_MS;
    }
    for of in unlisted {
        let Some((id, first)) = of.pack else {
            continue;
        };
        let (_, _, recent) = packs.entry(id).or_insert_with(|| {
            let pack = UploadPack {
                pack: id,
                ..UploadPack::default()
            };
            (first, pack, false)
        });
        *recent = true;
    }
    // a copy stays whole on screen while any of it is unsent or just sent
    let shown: BTreeSet<u64> = packs
        .values()
        .filter(|(_, _, recent)| *recent)
        .map(|(first, _, _)| *first)
        .collect();
    // the share sent is of the whole copy: what it sent long ago still counts while it is shown
    for file in sent {
        let part_of_shown = file.pack.is_some_and(|(_, first)| shown.contains(&first));
        let at = file.finished_at_ms.filter(|_| part_of_shown);
        let at = at.unwrap_or(now_ms);
        omitted.add_since(&upload_file_info(file), at, since_ms);
    }
    for of in summed {
        let (files, bytes) = if shown.contains(&of.first) {
            (of.files, of.bytes)
        } else if since_ms.is_some() {
            (of.since_files, of.since_bytes)
        } else {
            (0, 0)
        };
        omitted.merge(&UploadTotals {
            files: of.files,
            finished_files: files,
            finished_bytes: bytes,
            total_bytes: bytes,
            sent_bytes: bytes,
            ..UploadTotals::default()
        });
    }
    let mut last = BTreeMap::<u64, u64>::new();
    for (id, (first, _, _)) in &packs {
        last.insert(*first, *id);
    }
    let packs = packs
        .into_values()
        .filter(|(first, _, _)| shown.contains(first))
        .map(|(first, mut pack, _)| {
            pack.number = (pack.pack + 1).saturating_sub(first);
            pack.of = (last[&first] + 1).saturating_sub(first);
            pack
        })
        .collect();
    (rows, packs)
}

/// Since when the transfer of `drive` goes on: `None` when it has nothing unsent.
fn transfer_since(
    transfers: &mut BTreeMap<String, i64>,
    drive: &str,
    unsent: bool,
    now_ms: i64,
) -> Option<i64> {
    if !unsent {
        transfers.remove(drive);
        return None;
    }
    // what was recent when the transfer was first seen is part of it too
    let since = now_ms.saturating_sub(RECENT_FINISHED_MS);
    Some(*transfers.entry(drive.to_owned()).or_insert(since))
}

fn has_unsent(files: &[CoreUploadFileProgress]) -> bool {
    use CoreUploadFileState as State;
    files.iter().any(|file| {
        matches!(
            file.state,
            State::Queued | State::Sending | State::Pausing | State::Paused
        )
    })
}

fn window_has_unsent(window: &UploadWindow) -> bool {
    has_unsent(&window.files)
        || window
            .unlisted
            .iter()
            .any(|of| of.state != CoreUploadFileState::Confirmed)
}

/// Longest name taken from Telegram, leaving room for the " (id)" or " (id-n)" added after it.
const MAX_REMOTE_NAME_UTF16: usize = MAX_COMPONENT_UTF16 - 40;

fn safe_remote_file_name(name: &str, id: i64) -> String {
    let leaf = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let mut safe = leaf
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
            {
                '_'
            } else {
                ch
            }
        })
        .collect::<String>();
    let mut units = 0;
    safe = safe
        .trim()
        .chars()
        .take_while(|ch| {
            units += ch.len_utf16();
            units <= MAX_REMOTE_NAME_UTF16
        })
        .collect::<String>()
        .trim_end_matches([' ', '.'])
        .to_owned();
    if safe.is_empty() {
        return format!("file-{id}");
    }
    // the catalog decides what a name may be; a device name only needs a prefix
    if validate_component(&safe).is_err() {
        safe.insert(0, '_');
    }
    if validate_component(&safe).is_err() {
        return format!("file-{id}");
    }
    safe
}

/// Refreshes of an imported chat that must fail in a row before the window is told: one passing
/// server error is retried on the next pass without a word.
const FAILED_REFRESHES_BEFORE_NOTICE: u32 = 3;
/// A failure that lasts is said again every this many passes: the window keeps one box per drive
/// and is not told what happened before it connected.
const FAILED_REFRESHES_BETWEEN_NOTICES: u32 = 10;

/// The folder of imported chats: in Portuguese and in English.
const IMPORT_FOLDERS: [&str; 2] = ["Canais", "Channels"];

/// The folder of imported chats on this drive: the one holding its imports, else the one it
/// already has, whatever the language is now; a drive without one gets the name in the app's
/// language.
fn imported_folder<S: telefs_core::storage::RemoteStorage>(
    volume: &Volume<S>,
    ui_settings: &Path,
) -> &'static str {
    let is_dir = |folder: &&str| {
        volume
            .stat(&format!("/{folder}"))
            .is_ok_and(|node| node.kind == telefs_core::catalog::NodeKind::Dir)
    };
    let is_view = |node: &telefs_core::catalog::Node| volume.is_remote_view(node).unwrap_or(false);
    let holds_imports = |folder: &&str| {
        let path = format!("/{folder}");
        volume.stat(&path).is_ok_and(|node| is_view(&node))
            || volume
                .list(&path)
                .is_ok_and(|children| children.iter().any(is_view))
    };
    IMPORT_FOLDERS
        .into_iter()
        .find(holds_imports)
        .or_else(|| IMPORT_FOLDERS.into_iter().find(is_dir))
        .unwrap_or_else(|| IMPORT_FOLDERS[usize::from(!is_portuguese(ui_settings))])
}

/// Removes the folder of imported chats once it holds nothing. A folder the person made
/// themselves is left alone by the catalog.
fn drop_empty_import_folders<S: telefs_core::storage::RemoteStorage>(
    volume: &Volume<S>,
) -> telefs_core::error::Result<()> {
    for folder in IMPORT_FOLDERS {
        let path = format!("/{folder}");
        if volume.list(&path).is_ok_and(|children| children.is_empty()) {
            volume.remove_readonly_remote_tree(&path)?;
        }
    }
    Ok(())
}

/// Every place the folder of `chat` may be on a drive.
fn imported_chat_roots(chat: &ImportedChatInfo) -> [String; 2] {
    IMPORT_FOLDERS.map(|folder| imported_chat_root(folder, chat))
}

fn imported_chat_root(folder: &str, chat: &ImportedChatInfo) -> String {
    format!(
        "/{folder}/{} ({})",
        safe_remote_file_name(&chat.title, chat.id),
        chat.id
    )
}

fn remote_tree_entries(
    dialog: i64,
    documents: &[ChatDocument],
) -> (Vec<String>, Vec<RemoteViewFile>) {
    let mut names = Vec::new();
    let mut counts = BTreeMap::<(String, String), usize>::new();
    for document in documents.iter().filter(|document| !document.telefs_owned) {
        let category = document_category(&document.name, document.mime_type.as_deref()).to_owned();
        let name = safe_remote_file_name(&document.name, i64::from(document.message_id));
        *counts
            .entry((category.clone(), telefs_core::path::name_key(&name)))
            .or_default() += 1;
        names.push((category, name, document));
    }
    let mut directories = BTreeSet::new();
    let mut used = HashSet::new();
    let mut files = Vec::with_capacity(names.len());
    for (category, base_name, document) in names {
        let count = counts
            .get(&(category.clone(), telefs_core::path::name_key(&base_name)))
            .copied()
            .unwrap_or_default();
        let message_id = i64::from(document.message_id);
        let mut name = if count > 1 {
            remote_name_with_suffix(&base_name, &message_id.to_string())
        } else {
            base_name.clone()
        };
        let mut collision = 2u32;
        while !used.insert((category.clone(), telefs_core::path::name_key(&name))) {
            name = remote_name_with_suffix(&base_name, &format!("{message_id}-{collision}"));
            collision += 1;
        }
        directories.insert(category.clone());
        files.push(RemoteViewFile {
            path: format!("{category}/{name}"),
            size: document.size,
            remote: encode_dialog_ref(dialog, document.message_id),
        });
    }
    (directories.into_iter().collect(), files)
}

fn remote_name_with_suffix(name: &str, suffix: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() && !extension.is_empty() => {
            format!("{stem} ({suffix}).{extension}")
        }
        _ => format!("{name} ({suffix})"),
    }
}

async fn fetch_remote_tree<T: Transport>(
    listings: &Listings,
    transport: &T,
    dialog: i64,
    every: Duration,
    wanted: Wanted,
) -> Result<(Vec<String>, Vec<RemoteViewFile>), String> {
    let documents = listings.documents(transport, dialog, every, wanted).await?;
    Ok(remote_tree_entries(dialog, &documents))
}

fn wanted(options: ChatImportOptions) -> Wanted {
    Wanted {
        photos: options.photos,
        videos: options.videos,
        other: options.other,
        since: options.since.unwrap_or(0),
    }
}

fn apply_remote_tree<T: Transport>(
    volume: &Vol<T>,
    root: &str,
    directories: &[String],
    files: &[RemoteViewFile],
) -> Result<(), String> {
    volume
        .replace_readonly_remote_tree(root, directories, files)
        .map_err(|error| error.to_string())
}

#[derive(Debug, Clone)]
pub struct Timings {
    /// How often the upload / deletion loop wakes up.
    pub tick: Duration,
    pub snapshot_every: Duration,
    /// How often to check for a snapshot published by another PC.
    pub remote_check_every: Duration,
    pub purge_every: Duration,
    /// How often a daily sync looks at the clock.
    pub schedule_poll: Duration,
    pub clock: Clock,
    /// Total time `shutdown` may spend flushing and unmounting.
    pub shutdown_timeout: Duration,
    pub kdf: KdfParams,
}

impl Default for Timings {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(5),
            snapshot_every: Duration::from_secs(DEFAULT_SNAPSHOT_INTERVAL_SECS),
            remote_check_every: Duration::from_secs(60),
            purge_every: Duration::from_secs(3600),
            schedule_poll: Duration::from_secs(30),
            clock: Clock::default(),
            shutdown_timeout: Duration::from_secs(20),
            kdf: KdfParams::default(),
        }
    }
}

pub struct AgentDeps<T, M> {
    pub transport: Arc<T>,
    pub creds: ApiCreds,
    pub secrets: Arc<dyn SecretStore>,
    pub mounter: M,
    pub paths: Paths,
    pub timings: Timings,
}

/// Admission gate for IPC handlers. The mutex only protects the short counter update; each
/// permit can live across async handler work without holding a lock.
struct RequestGate {
    state: Mutex<RequestGateState>,
    changed: watch::Sender<()>,
}

#[derive(Default)]
struct RequestGateState {
    closed: bool,
    active: usize,
}

struct RequestPermit {
    gate: Arc<RequestGate>,
}

impl RequestGate {
    fn new() -> Self {
        let (changed, _) = watch::channel(());
        Self {
            state: Mutex::new(RequestGateState::default()),
            changed,
        }
    }

    fn enter(self: &Arc<Self>) -> Option<RequestPermit> {
        let mut state = lock(&self.state);
        if state.closed {
            return None;
        }
        state.active += 1;
        Some(RequestPermit { gate: self.clone() })
    }

    fn close(&self) {
        lock(&self.state).closed = true;
    }

    fn reopen(&self) {
        lock(&self.state).closed = false;
    }

    async fn drain(&self) {
        let mut changed = self.changed.subscribe();
        loop {
            let active = { lock(&self.state).active };
            if active == 0 {
                return;
            }
            if changed.changed().await.is_err() {
                return;
            }
        }
    }
}

impl Drop for RequestPermit {
    fn drop(&mut self) {
        let drained = {
            let mut state = lock(&self.gate.state);
            state.active -= 1;
            state.closed && state.active == 0
        };
        if drained {
            self.gate.changed.send_replace(());
        }
    }
}

fn probe_premium<T: Transport>(storage: TelegramStorage<T>) {
    tokio::spawn(async move {
        let _ = storage.detect_premium().await;
    });
}

const REMOTE_CANCELLED: &str = "the wait for Telegram was cancelled";

/// Counts one sign-out or shutdown preparation while it lives.
struct Ending<'a>(&'a AtomicUsize);

impl Drop for Ending<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// How a try at checking the saved login ended.
enum SessionCheck<'a> {
    /// Telegram (or the timeout) answered; the auth transition is still held.
    Answered(
        tokio::sync::MutexGuard<'a, ()>,
        Result<AuthState, AuthError>,
    ),
    /// An auth request needed the transition first: check again later.
    Interrupted,
    /// Signed out or logging in anew: there is no saved login to check.
    Obsolete,
}

struct Running<T: Transport> {
    volume: Option<Vol<T>>,
    storage: Option<TelegramStorage<T>>,
    sync_send_gate: Option<SyncSendGate>,
    mount: Option<Box<dyn MountHandle>>,
    /// An unmount that outlived its deadline: the mount point and the blocking task, which still
    /// owns the mount. The drive counts as mounted until the task has finished.
    unmounting: Option<(String, JoinHandle<bool>)>,
    key: Option<MasterKey>,
    cancel: Option<CancellationToken>,
    /// Given to the storage; fired only after the final flush (cancelling it earlier would refuse the flush).
    storage_cancel: Option<CancellationToken>,
    tasks: Vec<JoinHandle<()>>,
    /// Uploads the RAM-only edits of a drive whose unmount was refused, until nothing is left.
    drain: Option<(CancellationToken, JoinHandle<()>)>,
    /// Set while the drive was mounted from local data before Telegram confirmed the login:
    /// its background work has not started, and this is what starts it.
    provisional: Option<SnapCtx<T>>,
    /// Cancels the remote call under way without this lock, if any. See [`Agent::off_lock`].
    remote: Option<CancellationToken>,
    last_error: Option<String>,
    /// The volume was opened with the RAM write buffer: its unsaved edits may be saved by upload
    /// only, so a stop must never write them to disk.
    ram_buffer: bool,
    /// Set (under this lock) when the drive leaves the registry: a request that looked the drive
    /// up before that must not bring it back to life.
    removed: bool,
    /// A deletion was refused once because the channel is not in this account and files are
    /// only on this PC. Asking again goes on.
    channel_missing_told: bool,
}

struct Drive<T: Transport> {
    rec: Mutex<DriveRecord>,
    routing: Arc<Mutex<RemoteRouting>>,
    run: tokio::sync::Mutex<Running<T>>,
    /// Serializes sync toggles with each other; a stop never takes it.
    ///
    /// Lock order: `lifecycle`, then `run`, then `publishing`; `sync_config` comes before `run`.
    /// Never wait for `sync_config` or a send lease while holding `run`: a stop needs `run` to
    /// cancel the send that would release them.
    sync_config: tokio::sync::Mutex<()>,
    /// Orders mount, remove, restore and encryption changes, which may wait for Telegram. Taken
    /// before `run`; stopping a drive and reporting on it do not need it.
    lifecycle: tokio::sync::Mutex<()>,
    /// Held while a requested snapshot is published: a stop waits for it, within its budget.
    publishing: tokio::sync::Mutex<()>,
    /// A per-drive restore recovery failure blocks mounting while healthy drives continue.
    restore_error: Mutex<Option<String>>,
    /// Files an older release added after the upgrade, found when the agent started.
    older_notice: Option<String>,
    /// One catalog snapshot publication at a time (periodic and on request), so the ledger and the
    /// snapshot floor are updated in the order the head moved.
    snap: Arc<tokio::sync::Mutex<()>>,
    remote_views: Arc<RemoteViewSync>,
    schedule: watch::Sender<Schedule>,
    /// This drive's own RAM write buffer, for its volume and its uploads: what another drive
    /// holds never takes from it. Sized by [`SizeBuffers`].
    ram_budget: Arc<RamBudget>,
}

/// The marker names its daily time because it and the drive records cannot be written in one
/// step: after a crash between the two, the marker of another time counts as no history.
fn daily_marker(day: i64, at: u16) -> String {
    format!("{day} {at}")
}

fn served_day(marker: &str, at: u16) -> Option<i64> {
    let (day, minute) = marker.trim().split_once(' ')?;
    (minute.parse() == Ok(at)).then(|| day.parse().ok())?
}

/// Records `day` as served, unless the schedule changed since the caller read it: the new one
/// wrote its own marker. The borrow keeps the schedule from changing until the write is done.
fn mark_served(
    schedule: &watch::Receiver<Schedule>,
    marker: &Path,
    (day, at): (i64, u16),
    drive: &str,
) {
    let current = schedule.borrow();
    if !current.has_changed()
        && let Err(e) = std::fs::write(marker, daily_marker(day, at))
    {
        tracing::warn!("daily sync of {drive}: {e}");
    }
}

/// When a mounted drive publishes its catalog.
#[derive(Clone, Copy)]
struct Schedule {
    every: Duration,
    /// Minutes after local midnight; overrides `every`.
    daily_at: Option<u16>,
}

impl Schedule {
    fn of(rec: &DriveRecord) -> Self {
        Self {
            every: Duration::from_secs(rec.snapshot_interval_secs),
            daily_at: rec.snapshot_daily_at,
        }
    }
}

/// A failed daily run is tried again after this long.
const DAILY_RETRY_SECS: i64 = 15 * 60;

/// Holds the local day whose daily run of a drive was last served, and the daily time (minute of
/// the day) it was served for: see [`daily_marker`].
fn daily_run_file(drive_dir: &Path) -> PathBuf {
    drive_dir.join("daily-sync-day")
}

/// Holds whether a drive is kept in step with other PCs, and this PC's name in that.
fn sync_file(drive_dir: &Path) -> PathBuf {
    drive_dir.join("sync")
}

/// `(on, this PC's name)`. The name survives switching sync off: under a new one the catalog would
/// look like another PC's. Only a missing file is `None`: a failed read is neither "off" nor a PC
/// without a name.
fn saved_sync_setting(file: &Path) -> std::io::Result<Option<(bool, String)>> {
    let Some(text) = read_if_there(file)? else {
        return Ok(None);
    };
    let (on, device) = text
        .split_once('\n')
        .ok_or(std::io::ErrorKind::InvalidData)?;
    Ok(Some((on == "on", device.to_owned())))
}

/// Why a drive file that could not be read stops what needed it.
fn unreadable(file: &Path, e: &std::io::Error) -> String {
    format!("cannot read {}: {e}; try again", file.display())
}

const HINT_FILE: &str = "hint.txt";
const HINT_REVEALS: &str = "The hint cannot contain the password.";

/// What is kept of the drive's password hint: `None` when this PC never chose one, so the
/// backup's stays; empty when it was taken away.
fn saved_hint(drive_dir: &Path) -> Option<String> {
    std::fs::read_to_string(drive_dir.join(HINT_FILE)).ok()
}

fn keep_hint(drive_dir: &Path, hint: &str) -> Result<(), ErrorBody> {
    std::fs::create_dir_all(drive_dir)
        .and_then(|()| std::fs::write(drive_dir.join(HINT_FILE), hint))
        .map_err(|e| err(ErrorCode::Internal, format!("cannot save the hint: {e}")))
}

/// The hint of a request, trimmed, once none of `passwords` is found in it.
fn checked_hint(hint: Option<&Secret>, passwords: &[&Secret]) -> Result<String, ErrorBody> {
    let hint = hint.map_or("", |h| h.expose()).trim();
    if passwords.iter().all(|p| hint_is_safe(p.expose(), hint)) {
        Ok(hint.to_owned())
    } else {
        Err(err(ErrorCode::BadRequest, HINT_REVEALS))
    }
}

/// The drive's key envelope, which every backup carries; `None` for a drive without a password.
fn key_envelope(drive_dir: &Path) -> Result<Option<Vec<u8>>, ErrorBody> {
    let file = drive_dir.join("key.bin");
    match std::fs::read(&file) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(err(ErrorCode::Internal, unreadable(&file, &e))),
    }
}

fn read_if_there(file: &Path) -> std::io::Result<Option<String>> {
    match std::fs::read_to_string(file) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[derive(Debug, Clone, Copy)]
struct FolderViewStatus {
    remote_file_count: u64,
    sync_state: FolderSyncState,
}

struct RemoteViewSync {
    /// Serializes local reconciliation and removal for one mounted drive.
    lock: Arc<AsyncMutex<()>>,
    statuses: Arc<Mutex<BTreeMap<String, FolderViewStatus>>>,
}

impl Default for RemoteViewSync {
    fn default() -> Self {
        Self {
            lock: Arc::new(AsyncMutex::new(())),
            statuses: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }
}

fn folder_view_status_key(node_id: Option<u64>, folder: &str) -> String {
    node_id.map_or_else(
        || format!("name:{}", telefs_core::path::name_key(folder)),
        |node_id| format!("node:{node_id}"),
    )
}

fn set_folder_view_status(
    statuses: &Mutex<BTreeMap<String, FolderViewStatus>>,
    key: String,
    sync_state: FolderSyncState,
    remote_file_count: Option<u64>,
) {
    let mut statuses = lock(statuses);
    let count = remote_file_count
        .or_else(|| statuses.get(&key).map(|status| status.remote_file_count))
        .unwrap_or_default();
    statuses.insert(
        key,
        FolderViewStatus {
            remote_file_count: count,
            sync_state,
        },
    );
}

impl<T: Transport> Drive<T> {
    fn new(rec: DriveRecord, restore_error: Option<String>) -> Self {
        let (schedule, _) = watch::channel(Schedule::of(&rec));
        let routing = RemoteRouting {
            folder_channels: rec.folder_channels.clone(),
            known_channels: rec.known_channels.clone(),
        };
        Self {
            // The two payload copies of every chunk one part sends side by side must fit while
            // write staging is full, or a full buffer uploads one chunk at a time.
            ram_budget: RamBudget::with_upload_headroom(
                0,
                2 * UPLOAD_PARALLELISM as u64 * telefs_telegram::ranges::PART_SIZE,
            ),
            rec: Mutex::new(rec),
            routing: Arc::new(Mutex::new(routing)),
            lifecycle: tokio::sync::Mutex::new(()),
            sync_config: tokio::sync::Mutex::new(()),
            publishing: tokio::sync::Mutex::new(()),
            run: tokio::sync::Mutex::new(Running::empty()),
            restore_error: Mutex::new(restore_error),
            older_notice: None,
            snap: Arc::new(tokio::sync::Mutex::new(())),
            remote_views: Arc::new(RemoteViewSync::default()),
            schedule,
        }
    }
}

/// The only way a drive's routes are installed (after `Drive::new`): they are read from the record
/// and installed under its lock, so a copy that a later change replaced is never put back.
/// `storage` is the mounted one, or the one being mounted, and needs `run` held.
fn install_routes<T: Transport>(drive: &Drive<T>, storage: Option<&TelegramStorage<T>>) {
    let rec = lock(&drive.rec);
    *lock(&drive.routing) = RemoteRouting {
        folder_channels: rec.folder_channels.clone(),
        known_channels: rec.known_channels.clone(),
    };
    if let Some(storage) = storage {
        storage.configure_routes(&rec.folder_channels, &rec.known_channels);
    }
}

/// Install a route change: at once for the folder views, and in the storage once `run` is free.
async fn apply_routes<T: Transport>(drive: &Drive<T>) {
    install_routes(drive, None);
    let run = drive.run.lock().await;
    install_routes(drive, run.storage.as_ref());
}

/// Where the catalog stands against the sync log, for the head of a snapshot.
#[derive(PartialEq, Eq)]
enum SnapshotSync {
    Off,
    /// Everything here is in the log, up to this position, as this device.
    At(String, i64),
    Waiting,
}

/// Everything one snapshot publication needs.
#[derive(Clone, Copy)]
enum SyncPassState {
    Disabled,
    Completed,
    Interrupted,
}

struct SnapCtx<T: Transport> {
    id: String,
    secrets: Arc<dyn SecretStore>,
    volume: Vol<T>,
    storage: TelegramStorage<T>,
    sync_send_gate: SyncSendGate,
    key: Option<MasterKey>,
    /// Read at each publication: a password change rewrites the key file under a mounted drive.
    drive_dir: PathBuf,
    hint_file: PathBuf,
    tmp: PathBuf,
    ledger: PathBuf,
    cursor_file: PathBuf,
    pending_publish_file: PathBuf,
    conflicts: PathBuf,
    lock: Arc<tokio::sync::Mutex<()>>,
    routing: Arc<Mutex<RemoteRouting>>,
    sync_file: PathBuf,
    cancel: CancellationToken,
}

impl<T: Transport> SnapCtx<T> {
    /// The routes a backup carries: the drive's own, and the channels other PCs' files are in.
    fn backup_routing(&self) -> RemoteRouting {
        let mut routing = lock(&self.routing).clone();
        for channel in self.storage.synced_channels() {
            if !routing.known_channels.contains(&channel) {
                routing.known_channels.push(channel);
            }
        }
        routing
    }

    /// This PC's name, while the drive is being synced.
    fn sync_device(&self) -> Result<Option<String>, String> {
        let saved =
            saved_sync_setting(&self.sync_file).map_err(|e| unreadable(&self.sync_file, &e))?;
        Ok(saved.and_then(|(on, device)| on.then_some(device)))
    }

    /// Where the drive stands, for the window.
    fn sync_status(&self, drive: &str, remote_check_succeeded: bool) -> Result<SyncStatus, String> {
        let on = self.sync_device()?.is_some();
        let count = |n: u64| u32::try_from(n).unwrap_or(u32::MAX);
        let (pending, waiting) = if on {
            let (records, waiting) = self.volume.sync_unsent().map_err(|e| e.to_string())?;
            (count(records.len() as u64), count(waiting))
        } else {
            (0, 0)
        };
        Ok(SyncStatus {
            drive: drive.to_owned(),
            devices: self.volume.sync_devices().map_err(|e| e.to_string())?,
            on,
            remote_check_succeeded,
            pending,
            waiting,
            conflicts: count(self.volume.sync_conflicts().map_err(|e| e.to_string())?),
        })
    }

    /// Whether this drive may send: not while its file list is a newer TeleFS's. Until a read
    /// has said, an upload that is due asks first. A read that failed is not repeated at once:
    /// not before the wait Telegram asked for, else after a delay that grows up to `cap`.
    /// `retry`: the reads that failed, and when the next one may be made.
    async fn may_send(
        &self,
        retry: &mut (u32, Option<Instant>),
        tick: Duration,
        cap: Duration,
    ) -> bool {
        if let Some(newer) = self.storage.newer_list() {
            return !newer;
        }
        let due =
            matches!(self.volume.next_upload_due(), Ok(Some(at)) if at <= snapshots::now_ms());
        let early = retry.1.is_some_and(|at| Instant::now() < at);
        if !due || early || self.storage.looks_held() {
            return false;
        }
        let store = SnapshotStore::new(self.storage.clone(), None);
        let read = tokio::select! {
            () = self.cancel.cancelled() => return false,
            read = store.latest() => read,
        };
        if let Err(SnapshotError::Transport(error)) = read
            && !self.storage.hold_looks(&error)
        {
            retry.0 = retry.0.saturating_add(1);
            let delay = tick.saturating_mul(1 << (retry.0 - 1).min(16));
            retry.1 = Some(Instant::now() + delay.min(cap));
        }
        self.storage.newer_list() == Some(false)
    }

    /// Apply what the other PCs posted and post what changed here.
    async fn sync(&self) -> Result<SyncPassState, String> {
        // a pass that says nothing: nothing is asked, applied, posted or deleted after it
        if self.storage.newer_list() == Some(true) || self.storage.looks_held() {
            return Ok(SyncPassState::Interrupted);
        }
        let generation = self.sync_send_gate.generation();
        let enabled_at_start = self.sync_device()?.is_some();
        let result = SyncLog::new(
            self.storage.clone(),
            self.key.clone(),
            self.sync_send_gate.clone(),
        )
        // a read that fails during the pass stops it, like sync being switched off
        .sync_once(
            &self.volume,
            || self.sync_device().ok().flatten(),
            &self.cancel,
        )
        .await
        .map_err(|e| {
            if let SyncError::Log(SnapshotError::Transport(error)) = &e {
                self.storage.hold_looks(error);
            }
            e.to_string()
        })?;
        Ok(match result {
            Some(_) if generation == self.sync_send_gate.generation() => SyncPassState::Completed,
            None if !enabled_at_start
                && self.sync_device()?.is_none()
                && generation == self.sync_send_gate.generation() =>
            {
                SyncPassState::Disabled
            }
            _ => SyncPassState::Interrupted,
        })
    }

    fn sync_position_for_snapshot(&self) -> Result<SnapshotSync, String> {
        let Some(device) = self.sync_device()? else {
            return Ok(SnapshotSync::Off);
        };
        // This frontier includes our own records already published but not yet read back.
        let position = self
            .volume
            .sync_seen_position()
            .map_err(|e| e.to_string())?;
        let (records, waiting) = self.volume.sync_unsent().map_err(|e| e.to_string())?;
        if !records.is_empty() || waiting != 0 {
            return Ok(SnapshotSync::Waiting);
        }
        let stats = self.volume.stats().map_err(|e| e.to_string())?;
        if stats.queue.pending_bytes != 0
            || stats.queue.failed_bytes != 0
            || stats.queue.unverified != 0
        {
            return Ok(SnapshotSync::Waiting);
        }
        Ok(SnapshotSync::At(device, position))
    }
}

impl<T: Transport> Clone for SnapCtx<T> {
    fn clone(&self) -> Self {
        Self {
            id: self.id.clone(),
            secrets: self.secrets.clone(),
            volume: self.volume.clone(),
            storage: self.storage.clone(),
            sync_send_gate: self.sync_send_gate.clone(),
            key: self.key.clone(),
            drive_dir: self.drive_dir.clone(),
            hint_file: self.hint_file.clone(),
            tmp: self.tmp.clone(),
            ledger: self.ledger.clone(),
            cursor_file: self.cursor_file.clone(),
            pending_publish_file: self.pending_publish_file.clone(),
            conflicts: self.conflicts.clone(),
            lock: self.lock.clone(),
            routing: self.routing.clone(),
            sync_file: self.sync_file.clone(),
            cancel: self.cancel.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct SnapshotCursor {
    head_message_id: Option<i32>,
    catalog_hash: Option<String>,
    observed_remote_head_id: Option<i32>,
    conflict_catalog_hash: Option<String>,
    conflict_confirmed_bytes: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
struct PendingPublish {
    version: u32,
    base_head_id: Option<i32>,
    export_ms: i64,
    catalog_hash: String,
}

#[derive(Debug, Serialize)]
struct ConflictManifest {
    base_head_message_id: Option<i32>,
    remote_head_message_id: Option<i32>,
    catalog_hash: String,
    complete: bool,
    pending_bytes: u64,
    unverified_files: u64,
    routing: RemoteRouting,
}

#[derive(Debug, Clone)]
struct ConflictNotice {
    remote_head_message_id: Option<i32>,
    path: PathBuf,
}

impl ConflictNotice {
    fn message(&self) -> String {
        let head = self
            .remote_head_message_id
            .map_or_else(|| "missing".to_owned(), |id| id.to_string());
        format!(
            "remote snapshot head {head} changed; the local catalog was kept as a conflict copy at {}",
            self.path.display()
        )
    }
}

enum SnapshotPublish {
    Published(Box<Head>),
    /// Sync is on and this PC is ahead of the log: a head without a position would read as a
    /// conflict on the other PCs, so nothing was published.
    Postponed,
    Conflict(ConflictNotice),
}

fn load_snapshot_cursor(path: &Path) -> Result<SnapshotCursor, String> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(SnapshotCursor::default()),
        Err(e) => Err(e.to_string()),
    }
}

fn save_snapshot_cursor(path: &Path, cursor: &SnapshotCursor) -> Result<(), String> {
    let parent = path.parent().ok_or("snapshot cursor has no parent")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec_pretty(cursor).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    telefs_core::write_synced(&tmp, &bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

fn load_pending_publish(path: &Path) -> Result<Option<PendingPublish>, String> {
    match std::fs::read(path) {
        Ok(bytes) => {
            let pending: PendingPublish =
                serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            if pending.version != 1 {
                return Err(format!(
                    "unsupported pending publish version {}",
                    pending.version
                ));
            }
            Ok(Some(pending))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

fn save_pending_publish(path: &Path, pending: &PendingPublish) -> Result<(), String> {
    let parent = path.parent().ok_or("pending publish has no parent")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec(pending).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::OpenOptions::new()
        .write(true)
        .open(&tmp)
        .and_then(|file| file.sync_all())
        .map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

fn clear_pending_publish(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

fn hash_hex(bytes: &[u8]) -> String {
    blake3::hash(bytes)
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn conflict_identity(
    catalog_fingerprint: &[u8; 32],
    routing: &RemoteRouting,
) -> Result<String, String> {
    let routing = serde_json::to_vec(routing).map_err(|error| error.to_string())?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"telefs-conflict-identity-v1");
    hasher.update(catalog_fingerprint);
    hasher.update(&(routing.len() as u64).to_le_bytes());
    hasher.update(&routing);
    Ok(hash_hex(hasher.finalize().as_bytes()))
}

#[derive(Serialize, Deserialize)]
struct PendingRestore {
    version: u32,
    #[serde(default)]
    head_message_id: Option<i32>,
    catalog_hash: String,
    folder_channels: BTreeMap<String, ChannelRoute>,
    known_channels: Vec<ChannelRef>,
}

fn pending_restore_path(root: &Path) -> PathBuf {
    root.join("restore.pending.json")
}

fn pending_catalog_path(root: &Path) -> PathBuf {
    root.join("catalog.db.restore-pending")
}

fn save_pending_restore(root: &Path, pending: &PendingRestore) -> std::io::Result<()> {
    let path = pending_restore_path(root);
    let tmp = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec_pretty(pending).map_err(std::io::Error::other)?;
    std::fs::write(&tmp, bytes)?;
    std::fs::OpenOptions::new()
        .write(true)
        .open(&tmp)?
        .sync_all()?;
    std::fs::rename(tmp, path)
}

fn remove_if_present(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn clear_pending_restore(root: &Path) -> std::io::Result<()> {
    remove_if_present(&pending_catalog_path(root))?;
    remove_if_present(&pending_restore_path(root))
}

fn discard_pending_restore(root: &Path) -> std::io::Result<()> {
    remove_if_present(&pending_restore_path(root))?;
    remove_if_present(&pending_catalog_path(root))
}

/// Complete pending restores that can be recovered. Failed restores stay journaled and return
/// a per-drive error so the agent can keep healthy drives available while blocking that drive.
fn recover_pending_restores(
    paths: &Paths,
    records: &mut [DriveRecord],
) -> BTreeMap<String, String> {
    let mut recovered = Vec::new();
    let mut errors = BTreeMap::new();
    for record in records.iter_mut() {
        let root = paths.volume_dir(&record.id);
        let journal_path = pending_restore_path(&root);
        let result = (|| -> Result<Option<SnapshotCursor>, String> {
            let bytes = match std::fs::read(&journal_path) {
                Ok(bytes) => bytes,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(format!("could not read {}: {e}", journal_path.display())),
            };
            let pending: PendingRestore = serde_json::from_slice(&bytes)
                .map_err(|e| format!("{} is damaged: {e}", journal_path.display()))?;
            if pending.version != 1 {
                return Err(format!(
                    "{} has unsupported version {}",
                    journal_path.display(),
                    pending.version
                ));
            }

            let catalog = root.join("catalog.db");
            let installed = std::fs::read(&catalog)
                .ok()
                .is_some_and(|bytes| hash_hex(&bytes) == pending.catalog_hash);
            if !installed {
                let staged = pending_catalog_path(&root);
                let staged_bytes = std::fs::read(&staged)
                    .map_err(|e| format!("could not read {}: {e}", staged.display()))?;
                if hash_hex(&staged_bytes) != pending.catalog_hash {
                    return Err(format!(
                        "{} does not match its restore journal",
                        staged.display()
                    ));
                }
                install_catalog(&root, &staged)
                    .map_err(|e| format!("could not recover {}: {e}", catalog.display()))?;
                let installed_bytes = std::fs::read(&catalog)
                    .map_err(|e| format!("could not verify {}: {e}", catalog.display()))?;
                if hash_hex(&installed_bytes) != pending.catalog_hash {
                    return Err(format!(
                        "{} does not match the recovered restore journal",
                        catalog.display()
                    ));
                }
            }
            record.folder_channels = pending.folder_channels;
            record.known_channels = pending.known_channels;
            Ok(Some(SnapshotCursor {
                head_message_id: pending.head_message_id,
                catalog_hash: Some(pending.catalog_hash),
                ..SnapshotCursor::default()
            }))
        })();
        match result {
            Ok(Some(cursor)) => recovered.push((record.id.clone(), root, cursor)),
            Ok(None) => {}
            Err(error) => {
                errors.insert(record.id.clone(), error);
            }
        }
    }

    if !recovered.is_empty() {
        if let Err(error) = save_drives(&paths.drives_file(), records) {
            for (id, root, _) in recovered {
                errors.insert(
                    id,
                    format!(
                        "could not persist recovered routes for {}: {error}",
                        root.display()
                    ),
                );
            }
            return errors;
        }
        for (id, root, cursor) in recovered {
            // as a restore that was not cut short does
            if let Err(error) = recovery::forget_copy(&paths.drive_dir(&id)) {
                errors.insert(id, format!("could not drop the recovery copy: {error}"));
                continue;
            }
            let cursor_path = paths.drive_dir(&id).join(BACKUP_CURSOR);
            if let Err(error) = save_snapshot_cursor(&cursor_path, &cursor) {
                errors.insert(
                    id,
                    format!("could not persist recovered snapshot cursor: {error}"),
                );
                continue;
            }
            if let Err(error) = clear_pending_restore(&root) {
                errors.insert(
                    id,
                    format!(
                        "could not clear restore journal in {}: {error}",
                        root.display()
                    ),
                );
            }
        }
    }
    errors
}

impl<T: Transport> SnapCtx<T> {
    async fn check_remote(&self) -> Result<Option<ConflictNotice>, String> {
        let _one = self.lock.lock().await;
        let store = SnapshotStore::new(self.storage.clone(), self.key.clone())
            .with_password_hint(std::fs::read_to_string(&self.hint_file).ok())
            .with_trusted_legacy_routing(lock(&self.routing).clone());
        let latest = store.latest().await.map_err(|e| e.to_string())?;
        self.learn_removal(&store, latest.as_ref()).await;
        self.preserve_if_stale(latest).await
    }

    async fn preserve_if_stale(
        &self,
        latest: Option<(i32, Head)>,
    ) -> Result<Option<ConflictNotice>, String> {
        if self.cancel.is_cancelled() {
            return Ok(None);
        }
        let mut cursor = load_snapshot_cursor(&self.cursor_file)?;
        let remote_id = latest.as_ref().map(|(id, _)| *id);
        if let Some(pending) = load_pending_publish(&self.pending_publish_file)? {
            if remote_id != pending.base_head_id
                && let Some((latest_id, head)) = latest.as_ref()
            {
                let store = SnapshotStore::new(self.storage.clone(), self.key.clone())
                    .with_trusted_legacy_routing(lock(&self.routing).clone());
                let (bytes, _, restored_head_id) = store
                    .restore_with_routing()
                    .await
                    .map_err(|e| e.to_string())?;
                if restored_head_id == *latest_id && hash_hex(&bytes) == pending.catalog_hash {
                    let next = Ledger::try_load(&self.ledger)?.published(
                        pending.export_ms,
                        head.snapshot.msg,
                        head.prev.as_ref().map(|(_, snapshot)| snapshot.msg),
                    );
                    next.save(&self.ledger)?;
                    self.volume
                        .set_snapshot_floor(next.floor())
                        .map_err(|e| e.to_string())?;
                    cursor = SnapshotCursor {
                        head_message_id: Some(*latest_id),
                        catalog_hash: Some(pending.catalog_hash),
                        ..SnapshotCursor::default()
                    };
                    save_snapshot_cursor(&self.cursor_file, &cursor)?;
                    clear_pending_publish(&self.pending_publish_file)?;
                    return Ok(None);
                }
            }
            clear_pending_publish(&self.pending_publish_file)?;
        }
        if remote_id == cursor.head_message_id {
            return Ok(None);
        }
        if let Some((head_id, head)) = latest.as_ref()
            && let Some(position) = head.sync_position
            && position >= 0
        {
            let log = SyncLog::new(
                self.storage.clone(),
                self.key.clone(),
                self.sync_send_gate.clone(),
            );
            // unreadable is not "off": that would take a conflict copy of a drive that syncs
            self.sync_device()?;
            let synced = log
                .sync_once(
                    &self.volume,
                    || self.sync_device().ok().flatten(),
                    &self.cancel,
                )
                .await;
            if self.cancel.is_cancelled() {
                return Ok(None);
            }
            // not yet joined while a grouped send runs: nothing is known to conflict
            if matches!(synced, Err(SyncError::Drive(CoreError::Cancelled))) {
                return Err("the drive is busy sending files; try again later".to_owned());
            }
            if synced.is_ok_and(|moved| moved.is_some())
                && self
                    .volume
                    .sync_position()
                    .is_ok_and(|current| current >= position)
            {
                let previous = head.prev.as_ref().map(|(_, s)| (s.msg, s.taken_ms));
                let ledger = Ledger {
                    retained: previous
                        .into_iter()
                        .chain([(head.snapshot.msg, head.snapshot.taken_ms)])
                        .collect(),
                    pending: None,
                    published_fingerprint: None,
                };
                ledger.save(&self.ledger)?;
                self.volume
                    .set_snapshot_floor(ledger.floor())
                    .map_err(|e| e.to_string())?;
                save_snapshot_cursor(
                    &self.cursor_file,
                    &SnapshotCursor {
                        head_message_id: Some(*head_id),
                        ..SnapshotCursor::default()
                    },
                )?;
                return Ok(None);
            }
        }

        // Finish what can be confirmed before taking the conflict copy. Unverified or failed
        // writes remain in the active local volume and are recorded in the copy's manifest.
        self.volume
            .set_snapshot_floor(Some(0))
            .map_err(|e| e.to_string())?;
        self.volume
            .run_uploads(UPLOAD_JOBS)
            .await
            .map_err(|e| e.to_string())?;
        let stats = self.volume.stats().map_err(|e| e.to_string())?;
        let (vol, tmp) = (self.volume.clone(), self.tmp.clone());
        let (_, bytes, fingerprint, _) =
            tokio::task::spawn_blocking(move || export_catalog(&vol, &tmp))
                .await
                .map_err(|e| e.to_string())??;
        let catalog_hash = hash_hex(&bytes);
        let routing = self.backup_routing();
        let conflict_identity = conflict_identity(&fingerprint, &routing)?;
        if cursor.observed_remote_head_id == remote_id
            && stats.queue.pending_bytes == 0
            && stats.queue.failed_bytes == 0
            && stats.queue.unverified == 0
            && cursor.conflict_confirmed_bytes == Some(stats.queue.confirmed_bytes)
            && cursor.conflict_catalog_hash.as_deref() == Some(&conflict_identity)
        {
            let remote = remote_id.map_or_else(|| "none".to_owned(), |id| id.to_string());
            return Ok(Some(ConflictNotice {
                remote_head_message_id: remote_id,
                path: self
                    .conflicts
                    .join(format!("remote-{remote}-{conflict_identity}")),
            }));
        }

        let path = self.conflicts.join(format!(
            "remote-{}-{conflict_identity}",
            remote_id.map_or_else(|| "none".to_owned(), |id| id.to_string())
        ));
        if cursor.observed_remote_head_id != remote_id
            || cursor.conflict_catalog_hash.as_deref() != Some(&conflict_identity)
        {
            save_conflict_copy(
                &self.conflicts,
                cursor.head_message_id,
                remote_id,
                &conflict_identity,
                &catalog_hash,
                &bytes,
                stats.queue.pending_bytes,
                stats.queue.unverified,
                stats.queue.failed_bytes,
                routing,
            )?;
            cursor.observed_remote_head_id = remote_id;
            cursor.conflict_catalog_hash = Some(conflict_identity);
            cursor.conflict_confirmed_bytes = Some(stats.queue.confirmed_bytes);
            save_snapshot_cursor(&self.cursor_file, &cursor)?;
        }
        Ok(Some(ConflictNotice {
            remote_head_message_id: remote_id,
            path,
        }))
    }

    /// Lower the floor, export the catalog and note the publication about to be made. `None`:
    /// the export may hold what the sync log does not, so it must not be published.
    async fn export_for_publish(
        &self,
        floor: Option<i64>,
        sync_position_before: SnapshotSync,
        expected_head: Option<i32>,
    ) -> Result<Option<PreparedPublish>, String> {
        self.volume
            .set_snapshot_floor(floor)
            .map_err(|e| e.to_string())?;
        let (vol, tmp) = (self.volume.clone(), self.tmp.clone());
        let (export_ms, bytes, _, saved) =
            tokio::task::spawn_blocking(move || export_catalog(&vol, &tmp))
                .await
                .map_err(|e| e.to_string())??;
        #[cfg(test)]
        if let Some(step) = AFTER_EXPORT.with(|step| step.borrow_mut().take()) {
            step();
        }
        let sync_position_after = self.sync_position_for_snapshot()?;
        let sync_position = match (sync_position_before, sync_position_after) {
            (SnapshotSync::Off, SnapshotSync::Off) => None,
            (before @ SnapshotSync::At(_, position), after) if before == after => Some(position),
            // sync is on, or was toggled, and the export may hold what the log does not
            _ => return Ok(None),
        };
        save_pending_publish(
            &self.pending_publish_file,
            &PendingPublish {
                version: 1,
                base_head_id: expected_head,
                export_ms,
                catalog_hash: hash_hex(&bytes),
            },
        )?;
        Ok(Some((export_ms, bytes, saved, sync_position)))
    }

    /// A publication given up before its head was posted: the ledger and the floor return to
    /// what they were, keeping a pending export of an earlier attempt.
    fn put_ledger_back(&self, before: &Ledger) {
        let put = before.save(&self.ledger).and_then(|()| {
            self.volume
                .set_snapshot_floor(before.floor())
                .map_err(|e| e.to_string())
        });
        if let Err(e) = put {
            tracing::warn!("cannot put the snapshot ledger back: {e}");
        }
    }

    /// Export the catalog and publish it as the new head, keeping the volume's snapshot floor at
    /// or below the export time of every snapshot that may be retained remotely: lowered before
    /// the export (the new snapshot references parts that may become obsolete meanwhile), raised
    /// only once the publication has retired the oldest snapshot.
    async fn publish(&self) -> Result<SnapshotPublish, String> {
        let _one = self.lock.lock().await;
        self.publish_held(None, false).await
    }

    /// [`SnapCtx::publish`] with `lock` already held. `replacement` is a recovery envelope to
    /// publish in place of the head's (empty for none); `removing` publishes the drive's key in
    /// the clear, which takes its password off.
    async fn publish_held(
        &self,
        replacement: Option<&[u8]>,
        removing: bool,
    ) -> Result<SnapshotPublish, String> {
        let envelope = key_envelope(&self.drive_dir).map_err(|e| e.message)?;
        let store = SnapshotStore::new(self.storage.clone(), self.key.clone())
            .with_key_envelope(envelope)
            .with_password_hint(std::fs::read_to_string(&self.hint_file).ok())
            .with_trusted_legacy_routing(lock(&self.routing).clone());
        let latest = store
            .latest_with_recovery()
            .await
            .map_err(|e| e.to_string())?;
        let (latest, posted) =
            latest.map_or((None, None), |(head, envelope)| (Some(head), envelope));
        self.learn_removal(&store, latest.as_ref()).await;
        // Published with every head from then on, which puts it back where a release dropped it.
        let password_removed = removing || removal::removed(&self.drive_dir);
        if let Some(conflict) = self.preserve_if_stale(latest.clone()).await? {
            return Ok(SnapshotPublish::Conflict(conflict));
        }
        // before the floor is lowered: a postponed backup must not hold back part deletion
        let sync_position_before = self.sync_position_for_snapshot()?;
        if sync_position_before == SnapshotSync::Waiting {
            return Ok(SnapshotPublish::Postponed);
        }
        let before = Ledger::try_load(&self.ledger)?;
        let ledger = before.exporting(snapshots::now_ms());
        ledger.save(&self.ledger)?;
        let expected_head = latest.as_ref().map(|(id, _)| *id);
        let recovery = match replacement {
            Some(envelope) => Some(envelope.to_vec()),
            None => {
                let ours = recovery::head_is_ours(&self.cursor_file, expected_head)?;
                recovery::to_publish(&self.drive_dir, posted.as_deref(), ours)?
            }
        };
        // until the upload starts, giving up leaves nothing remote that the ledger must cover
        let prepared = self
            .export_for_publish(ledger.floor(), sync_position_before, expected_head)
            .await;
        let (export_ms, bytes, saved, sync_position) = match prepared {
            Ok(Some(prepared)) => prepared,
            other => {
                self.put_ledger_back(&before);
                return other.map(|_| SnapshotPublish::Postponed);
            }
        };
        let store = store
            .with_sync_position(sync_position)
            .with_recovery(recovery)
            .with_password_removed(password_removed);
        let routing = self.backup_routing();
        let head = match store
            .publish_if_head(&bytes, export_ms, routing, expected_head)
            .await
        {
            Ok(head) => head,
            Err(SnapshotError::HeadChanged) => {
                // the head was not posted: another PC's is in its place
                self.put_ledger_back(&before);
                let latest = store.latest().await.map_err(|e| e.to_string())?;
                let conflict = self
                    .preserve_if_stale(latest)
                    .await?
                    .ok_or_else(|| "remote snapshot changed during publication".to_owned())?;
                return Ok(SnapshotPublish::Conflict(conflict));
            }
            Err(SnapshotError::HeadChangedAfterPin) => {
                // This head may remain on Telegram; keep its export protected until reconciliation.
                return Err(SnapshotError::HeadChangedAfterPin.to_string());
            }
            Err(e) => return Err(e.to_string()),
        };
        let (head_id, published) = store
            .latest()
            .await
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "published snapshot head is missing".to_owned())?;
        if published.snapshot.msg != head.snapshot.msg {
            let conflict = self
                .preserve_if_stale(Some((head_id, published)))
                .await?
                .ok_or_else(|| "remote snapshot changed during publication".to_owned())?;
            return Ok(SnapshotPublish::Conflict(conflict));
        }
        let next = ledger
            .published(
                export_ms,
                head.snapshot.msg,
                head.prev.as_ref().map(|(_, s)| s.msg),
            )
            .with_published_fingerprint(&saved);
        next.save(&self.ledger)?;
        self.volume
            .set_snapshot_floor(next.floor())
            .map_err(|e| e.to_string())?;
        save_snapshot_cursor(
            &self.cursor_file,
            &SnapshotCursor {
                head_message_id: Some(head_id),
                catalog_hash: Some(hash_hex(&bytes)),
                observed_remote_head_id: None,
                conflict_catalog_hash: None,
                conflict_confirmed_bytes: None,
            },
        )?;
        clear_pending_publish(&self.pending_publish_file)?;
        Ok(SnapshotPublish::Published(Box::new(head)))
    }
}

#[allow(clippy::too_many_arguments)]
fn save_conflict_copy(
    root: &Path,
    base_head_message_id: Option<i32>,
    remote_head_message_id: Option<i32>,
    conflict_identity: &str,
    catalog_hash: &str,
    bytes: &[u8],
    pending_bytes: u64,
    unverified_files: u64,
    failed_bytes: u64,
    routing: RemoteRouting,
) -> Result<PathBuf, String> {
    let remote = remote_head_message_id.map_or_else(|| "none".to_owned(), |id| id.to_string());
    let path = root.join(format!("remote-{remote}-{conflict_identity}"));
    std::fs::create_dir_all(&path).map_err(|e| e.to_string())?;
    let catalog = path.join("catalog.db");
    if !try_holds_a_catalog(&path).map_err(|e| e.to_string())? {
        let tmp = path.join("catalog.db.tmp");
        telefs_core::write_synced(&tmp, bytes).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &catalog).map_err(|e| e.to_string())?;
    }
    let manifest = ConflictManifest {
        base_head_message_id,
        remote_head_message_id,
        catalog_hash: catalog_hash.to_owned(),
        complete: pending_bytes == 0 && unverified_files == 0 && failed_bytes == 0,
        pending_bytes,
        unverified_files,
        routing,
    };
    let bytes = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
    let tmp = path.join("manifest.json.tmp");
    telefs_core::write_synced(&tmp, &bytes).map_err(|e| e.to_string())?;
    std::fs::rename(tmp, path.join("manifest.json")).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Export time, catalog bytes, full fingerprint and saved-content identity of an export.
type CatalogExport = (i64, Vec<u8>, [u8; 32], [u8; 32]);

/// Export the published catalog state to a temporary file in `tmp` and read it back, with the
/// time the copy was taken.
/// Export time, catalog bytes, saved identity and sync position of a backup about to be uploaded.
type PreparedPublish = (i64, Vec<u8>, [u8; 32], Option<i64>);

fn export_catalog<S: telefs_core::storage::RemoteStorage>(
    vol: &Volume<S>,
    tmp: &Path,
) -> Result<CatalogExport, String> {
    std::fs::create_dir_all(tmp).map_err(|e| e.to_string())?;
    let path = tmp.join(format!("snapshot-{}.db", new_drive_id()));
    let (taken, fingerprint, saved) = vol
        .export_catalog_with_identities(&path)
        .map_err(|e| e.to_string())?;
    let bytes = std::fs::read(&path).map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&path);
    Ok((taken, bytes?, fingerprint, saved))
}

pub struct Agent<T: Transport, M: Mounter<TelegramStorage<T>>> {
    transport: Arc<T>,
    auth: Arc<Auth<T>>,
    mounter: Arc<M>,
    paths: Paths,
    timings: Timings,
    write_settings: Mutex<WriteSettings>,
    speed: crate::speed::Speed,
    /// Where the passwords of drives that remember theirs are kept.
    secrets: Arc<dyn SecretStore>,
    proxy: crate::proxy::Proxy,
    events: broadcast::Sender<Event>,
    /// The saved login could not be checked yet (offline); see [`Agent::start`].
    session_pending: std::sync::atomic::AtomicBool,
    drives: Mutex<BTreeMap<String, Arc<Drive<T>>>>,
    imported_chats: Arc<Mutex<BTreeMap<i64, ImportedChatInfo>>>,
    listings: Arc<Listings>,
    remote_view_changes: watch::Sender<u64>,
    /// Held from reading the registry to renaming the file into place, so a slower writer can
    /// never replace a newer drives.json with an older view (all writers share one temp file).
    persist: Mutex<()>,
    /// Channels this agent just created and may still delete if registration fails. Other
    /// requests cannot register them meanwhile, so compensation never removes a channel that
    /// belongs to a registered drive. Locked after `drives`.
    reserved_channels: Mutex<BTreeSet<i64>>,
    started: Instant,
    shutting_down: CancellationToken,
    request_gate: Arc<RequestGate>,
    /// Ensures an older QR task has stopped before another auth flow changes the state.
    /// See [`Agent::set_bundle_limit`].
    bundle_limit: std::sync::atomic::AtomicU64,
    auth_transition: AsyncMutex<()>,
    /// Cancels active and queued authentication requests when logout or shutdown takes over.
    auth_cancellation: Mutex<CancellationToken>,
    /// Auth requests waiting for `auth_transition`: an unanswered session check gives way to them.
    auth_waiting: watch::Sender<usize>,
    /// Sign-outs and shutdown preparations under way: no drive is mounted or restored meanwhile.
    ending: AtomicUsize,
    /// Set by a sign-out in this process: shutdown must not write the revoked session back.
    signed_out: std::sync::atomic::AtomicBool,
    qr: Mutex<Option<QrRun>>,
    /// Direct imports started through IPC (the newest few are kept for status queries).
    imports: Mutex<BTreeMap<u64, Arc<ImportJob>>>,
    next_import: std::sync::atomic::AtomicU64,
    upload_rates: Mutex<BTreeMap<String, UploadRateBaseline>>,
    /// See [`transfer_since`].
    transfers: Mutex<BTreeMap<String, i64>>,
    cancelled_uploads: Mutex<BTreeMap<(String, u64), UploadFileProgress>>,
    /// See [`versions::Walk`].
    version_walks: Mutex<BTreeMap<String, versions::Walk>>,
}

#[derive(Debug, Clone, Copy)]
struct UploadRateBaseline {
    sampled_at: Instant,
    cumulative_bytes: u64,
}

/// One direct import running (or finished) in the background.
struct ImportJob {
    drive: String,
    info: Mutex<ImportInfo>,
    cancel: CancellationToken,
}

/// Queued files one drive uploads at once (the volume's `max_remote_concurrency`).
const UPLOAD_JOBS: usize = 8;

/// With grouping on, files up to this size share a document.
const BUNDLE_MAX_FILE: u64 = 1 << 20;

/// With bundling on, how long a small group of files waits for more of them.
const BUNDLE_WAIT: Duration = Duration::from_secs(2);

/// Finished imports kept for `ImportStatus`.
const KEPT_IMPORTS: usize = 32;

struct AuthCancellationReset<'a> {
    auth_cancellation: &'a Mutex<CancellationToken>,
    request_gate: &'a RequestGate,
}

impl Drop for AuthCancellationReset<'_> {
    fn drop(&mut self) {
        let gate = lock(&self.request_gate.state);
        // Shutdown owns the cancelled token after closing request admission.
        if !gate.closed {
            *lock(self.auth_cancellation) = CancellationToken::new();
        }
    }
}

struct QrRun {
    cancel: CancellationToken,
    task: JoinHandle<()>,
}

/// Name of a drive's saved password in the secret store.
fn password_key(drive: &str) -> String {
    format!("drive-password-{drive}")
}

fn lock<X>(m: &Mutex<X>) -> std::sync::MutexGuard<'_, X> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What follows the saved write settings with a size: the RAM budgets of the drives.
trait SizeBuffers {
    fn size(&self, settings: WriteSettings);
}

impl<T: Transport> SizeBuffers for Mutex<BTreeMap<String, Arc<Drive<T>>>> {
    fn size(&self, settings: WriteSettings) {
        let drives = lock(self);
        for drive in drives.values() {
            let mb = drive_buffer(drive, settings, drives.len());
            drive.ram_budget.set_limit(u64::from(mb) << 20);
        }
    }
}

/// The RAM write buffer of one of `count` drives, in MiB.
fn drive_buffer<T: Transport>(drive: &Drive<T>, settings: WriteSettings, count: usize) -> u16 {
    telefs_ipc::write_buffer::drive_buffer_mb(
        lock(&drive.rec).options.write_buffer_mb,
        settings.buffer_limit_mb,
        telefs_ipc::write_buffer::machine_cap_mb(),
        count,
    )
}

/// Save a write mode request and size the drives' RAM budgets to match it.
fn store_write_mode(
    settings: &Mutex<WriteSettings>,
    budgets: &impl SizeBuffers,
    mode: WriteMode,
    buffer_limit_mb: u16,
) {
    // held until the budgets are sized, so a concurrent request cannot leave the two disagreeing
    let mut saved = lock(settings);
    *saved = WriteSettings {
        mode,
        buffer_limit_mb,
    };
    #[cfg(test)]
    write_mode_gap();
    // the volumes already mounted hold these budgets, so they follow the new size now
    budgets.size(*saved);
}

#[cfg(test)]
thread_local! {
    /// Test only: a step that runs once on this thread between saving a write mode request and
    /// sizing the budget, so a test can make a second request land in that gap.
    static WRITE_MODE_GAP: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn write_mode_gap() {
    if let Some(gap) = WRITE_MODE_GAP.with(|gap| gap.borrow_mut().take()) {
        gap();
    }
}

#[cfg(test)]
thread_local! {
    /// Test only: the next save on this thread runs this step and then fails, so a test can
    /// change the records while the change being saved can still be rolled back.
    static FAILING_SAVE: std::cell::RefCell<Option<Box<dyn FnOnce() -> ErrorBody>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    /// Test only: runs once on this thread between a catalog restore saving its routes and
    /// installing its catalog.
    static BEFORE_INSTALL: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    /// Test only: runs once on this thread between a backup exporting the catalog and checking
    /// that the sync log still says what the export holds.
    static AFTER_EXPORT: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

fn err(code: ErrorCode, m: impl Into<String>) -> ErrorBody {
    ErrorBody::new(code, m)
}

/// What the window is told the recycle bin holds.
fn trash_listing(mut entries: Vec<telefs_core::volume::TrashEntry>) -> Vec<TrashItem> {
    if entries.len() > MAX_TRASH_LISTED {
        entries.sort_by_key(|e| std::cmp::Reverse(e.deleted_ms));
        entries.truncate(MAX_TRASH_LISTED);
    }
    entries
        .into_iter()
        .map(|e| TrashItem {
            id: e.id,
            path: e.path,
            size: e.size,
            deleted_ms: e.deleted_ms,
        })
        .collect()
}

#[cfg(test)]
mod trash_listing_tests {
    use super::*;

    /// A deleted folder of small files must not make the bin too big to send.
    #[test]
    fn a_full_bin_lists_the_newest_files_within_one_frame() {
        let count = 20_000_u64;
        let entries = (0..count)
            .map(|id| telefs_core::volume::TrashEntry {
                id,
                path: format!("/Photos/2026/holiday/picture-{id:05}.jpg"),
                size: 1,
                deleted_ms: id as i64,
            })
            .collect();

        let listed = trash_listing(entries);

        assert_eq!(listed.len(), MAX_TRASH_LISTED);
        assert_eq!(listed[0].id, count - 1, "the newest first");
        let sent = serde_json::to_vec(&ResponseBody::Trash { entries: listed }).unwrap();
        assert!(sent.len() < telefs_ipc::frame::MAX_FRAME, "{}", sent.len());
    }
}

/// Delete the folders; the ones that stay are returned with why.
async fn remove_dirs(folders: Vec<PathBuf>) -> Vec<String> {
    tokio::task::spawn_blocking(move || {
        let mut failures = Vec::new();
        for dir in folders {
            match std::fs::remove_dir_all(&dir) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    failures.push(format!("{}: {e}", dir.display()));
                }
                _ => {}
            }
        }
        failures
    })
    .await
    .unwrap_or_else(|e| vec![e.to_string()])
}

/// Files of an imported chat the window lists, newest first.
const LISTED_DOCUMENTS: usize = 2000;

/// What the window shows when Telegram cannot list a chat's files. Telegram's own wording
/// goes to the log, never to the window.
fn documents_error(e: TgError) -> ErrorBody {
    tracing::warn!("listing a chat's files failed: {e}");
    if matches!(classify(&e), telefs_telegram::error::Action::Flood(_)) {
        return err(
            ErrorCode::Internal,
            "Telegram is limiting requests right now. Try again in a few minutes.",
        );
    }
    match e {
        TgError::Rpc { name, .. }
            if matches!(
                name.as_str(),
                "CHANNEL_PRIVATE" | "CHANNEL_INVALID" | "CHAT_FORBIDDEN"
            ) =>
        {
            err(
                ErrorCode::Internal,
                "No access to this chat. Open it in Telegram, then try again.",
            )
        }
        TgError::Io(_) => err(
            ErrorCode::Internal,
            "Could not reach Telegram to list these files. Check the connection and try again.",
        ),
        TgError::Rpc { .. } | TgError::Other(_) => err(
            ErrorCode::Internal,
            "Telegram did not list the files of this chat. Try again later.",
        ),
    }
}

/// Why a deletion stopped at another drive's file list; `error` is Telegram's, when it is one.
fn list_unread(error: Option<&TgError>) -> ErrorBody {
    if let Some(error) = error {
        tracing::warn!("reading another drive's file list failed: {error}");
    }
    let message = match error {
        Some(e) if matches!(classify(e), telefs_telegram::error::Action::Flood(_)) => {
            "Telegram is limiting requests right now. Nothing was deleted; try again in a few minutes."
        }
        Some(TgError::Io(_)) => {
            "Could not reach Telegram. Nothing on this PC was deleted; try again."
        }
        _ => {
            "Could not check whether another drive keeps folder files in this drive's channel. Nothing was deleted."
        }
    };
    err(ErrorCode::Internal, message)
}

fn core_err(e: CoreError) -> ErrorBody {
    let code = match e.kind() {
        ErrorKind::NotFound => ErrorCode::NotFound,
        ErrorKind::AlreadyExists | ErrorKind::NotEmpty => ErrorCode::Conflict,
        ErrorKind::BadPassword | ErrorKind::KeyUnavailable => ErrorCode::Locked,
        ErrorKind::InvalidName => ErrorCode::BadRequest,
        ErrorKind::TooLarge => ErrorCode::TooLarge,
        ErrorKind::SourceChanged | ErrorKind::ReadOnly => ErrorCode::Conflict,
        _ => ErrorCode::Internal,
    };
    err(code, e.to_string())
}

fn local_dirs_have_entries(dirs: &[PathBuf]) -> std::io::Result<bool> {
    for dir in dirs {
        match std::fs::read_dir(dir) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry?;
                    if entry.file_name() != "catalog.db"
                        || !entry.path().is_file()
                        || try_holds_a_catalog(dir)?
                    {
                        return Ok(true);
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}

fn map_auth(s: &AuthState) -> AuthInfo {
    match s {
        AuthState::LoggedOut => AuthInfo::LoggedOut,
        AuthState::QrPending { url, expires } => AuthInfo::QrPending {
            url: Secret::new(url.clone()),
            expires: *expires,
        },
        AuthState::CodeSent => AuthInfo::CodeSent,
        AuthState::PasswordRequired { hint } => AuthInfo::PasswordRequired { hint: hint.clone() },
        AuthState::LoggedIn => AuthInfo::LoggedIn,
    }
}

/// Bytes of a file, or of every regular file below a folder.
fn tree_size(path: &Path) -> u64 {
    let Ok(meta) = std::fs::metadata(path) else {
        return 0;
    };
    if meta.is_file() {
        return meta.len();
    }
    std::fs::read_dir(path).map_or(0, |entries| {
        entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| !t.is_symlink()))
            .map(|e| tree_size(&e.path()))
            .sum()
    })
}

/// `path` with `..` and junctions resolved as far as it exists, for comparing.
fn real(path: &Path) -> PathBuf {
    let mut at = path;
    let mut rest = Vec::new();
    let mut found = loop {
        if let Ok(found) = std::fs::canonicalize(at) {
            break found;
        }
        let (Some(parent), Some(name)) = (at.parent(), at.file_name()) else {
            rest.clear();
            break path.to_path_buf();
        };
        rest.push(name);
        at = parent;
    };
    found.extend(rest.into_iter().rev());
    PathBuf::from(found.to_string_lossy().to_lowercase())
}

/// Whether one folder is the other or holds it.
fn overlap(a: &Path, b: &Path) -> bool {
    let (a, b) = (real(a), real(b));
    a.starts_with(&b) || b.starts_with(&a)
}

fn validate_cache_location(path: Option<&str>) -> Result<(), ErrorBody> {
    let Some(path) = path else {
        return Ok(());
    };
    let folder = Path::new(path);
    if path.trim().is_empty() || path.contains('\0') || !folder.is_absolute() {
        return Err(err(
            ErrorCode::BadRequest,
            "Use a full path for the cache folder.",
        ));
    }
    if folder.exists() && !folder.is_dir() {
        return Err(err(
            ErrorCode::BadRequest,
            "The cache location must be a folder.",
        ));
    }
    Ok(())
}

/// Upload passes until no RAM-only edit is left or `token` is cancelled. Paused and failed
/// files stay as they are (a later resume or retry is picked up by the next pass).
async fn keep_uploading<T: Transport>(volume: Vol<T>, token: CancellationToken) {
    while !token.is_cancelled() {
        if let Err(e) = volume.run_uploads_cancellable(UPLOAD_JOBS, &token).await {
            tracing::warn!("uploads after a refused unmount: {e}");
        }
        if matches!(volume.ram_only_uploads(), Ok((0, _))) {
            return;
        }
        tokio::select! {
            () = token.cancelled() => return,
            () = tokio::time::sleep(Duration::from_millis(100)) => {}
        }
    }
}

/// How long a stop lets Telegram's answer arrive before it cuts the drive's flood waits.
const FLOOD_GRACE: Duration = Duration::from_secs(5);

const UNSAVED_EDITS: &str = "Edits that are not uploaded yet exist only in memory. Keep TeleFS open until they are uploaded, then retry unmount.";
/// What [`UNSAVED_EDITS`] turns into once the uploader of the refused stop has sent everything.
const EDITS_UPLOADED: &str = "Everything is uploaded. Unmount this drive again to finish.";

/// The watched folder is looked at once per this many ticks (half a minute in production).
const WATCH_EVERY_TICKS: u32 = 6;
/// A move backs up the file list at most once per this many ticks (five minutes in production).
const MOVE_PUBLISH_EVERY_TICKS: u32 = 60;

/// A preload pass runs once per this many ticks (one minute in production).
const PREVIEW_EVERY_TICKS: u32 = 12;

fn validate_cache_limit(limit: u64) -> Result<(), ErrorBody> {
    if !(MIN_CACHE_LIMIT_BYTES..=MAX_CACHE_LIMIT_BYTES).contains(&limit) {
        return Err(err(
            ErrorCode::BadRequest,
            "Cache limit must be between 1 and 500 GB.",
        ));
    }
    Ok(())
}

/// Queue reports read the whole queue: they run off the runtime's few threads, which have the
/// pipe to answer and uploads to move.
async fn off_runtime<R: Send + 'static>(
    report: impl FnOnce() -> Result<R, CoreError> + Send + 'static,
) -> Result<R, ErrorBody> {
    tokio::task::spawn_blocking(report)
        .await
        .map_err(|e| err(ErrorCode::Internal, e.to_string()))?
        .map_err(core_err)
}

/// Names sent per drive, so that a drive list still fits one frame.
const LOST_PATHS: usize = 500;

fn lost_files<T: Transport>(volume: &Vol<T>) -> Box<LostFiles> {
    Box::new(match volume.lost_files() {
        Ok(mut paths) => {
            let total = paths.len() as u64;
            paths.truncate(LOST_PATHS);
            LostFiles { paths, total }
        }
        Err(e) => {
            tracing::warn!("could not read the list of lost files: {e}");
            LostFiles::default()
        }
    })
}

fn transfer_info(s: &VolumeStats) -> TransferInfo {
    TransferInfo {
        staged: s.queue.staged,
        queued: s.queue.queued,
        uploading: s.queue.uploading,
        failed: s.queue.failed,
        unverified: s.queue.unverified,
        paused: s.queue.paused,
        pending_bytes: s.queue.pending_bytes,
        failed_bytes: s.queue.failed_bytes,
        confirmed_bytes: s.queue.confirmed_bytes,
        retries: s.queue.retries,
        obsolete_parts: s.queue.obsolete_parts,
        cache_used: s.cache.used,
        // 0 = no size limit (see `DriveOptions::cache_unlimited`)
        cache_limit: if s.cache.limit == u64::MAX {
            0
        } else {
            s.cache.limit
        },
        cache_dirty_bytes: s.cache.dirty_bytes,
        read_cache_bytes: s.storage.read_cache_bytes,
        upload_queue_bytes: s.storage.upload_queue_bytes,
        pending_confirmation_bytes: s.storage.pending_confirmation_bytes,
        staged_remote_bytes: s.storage.staged_remote_bytes,
        local_write_read_cache_bytes: s.storage.local_write_read_cache_bytes,
        local_write_staging_bytes: s.storage.local_write_staging_bytes,
        ram_only_files: s.ram_only_files,
    }
}

fn upload_file_info(file: CoreUploadFileProgress) -> UploadFileProgress {
    UploadFileProgress {
        node: file.node,
        publication_id: file.publication_id,
        path: file.path,
        name: file.name,
        size: file.size,
        part_size_bytes: file.part_size_bytes,
        total_parts: file.total_parts,
        confirmed_parts: file.confirmed_parts,
        in_flight_parts: file.in_flight_parts,
        started_at_ms: file.started_at_ms,
        finished_at_ms: file.finished_at_ms,
        bytes_sent: file.bytes_sent,
        state: match file.state {
            CoreUploadFileState::Queued => UploadFileState::Queued,
            CoreUploadFileState::Sending => UploadFileState::Sending,
            CoreUploadFileState::Paused => UploadFileState::Paused,
            CoreUploadFileState::Pausing => UploadFileState::Pausing,
            CoreUploadFileState::Confirmed => UploadFileState::Confirmed,
            CoreUploadFileState::Failed => UploadFileState::Failed,
            CoreUploadFileState::Unverified => UploadFileState::Unverified,
        },
        retries: file.retries,
        error: file.error,
    }
}

fn queued_upload_parts(files: &[CoreUploadFileProgress]) -> u64 {
    files
        .iter()
        .filter(|file| {
            matches!(
                file.state,
                CoreUploadFileState::Queued | CoreUploadFileState::Sending
            )
        })
        .map(|file| {
            u64::from(
                file.total_parts
                    .saturating_sub(file.confirmed_parts.saturating_add(file.in_flight_parts)),
            )
        })
        .sum()
}

/// Add up the files deleted per sample and report the total once a sample brings none: one line
/// for a whole deletion, however many files it takes.
fn finished_deletions(pending: &mut u64, sampled: u64) -> Option<u64> {
    *pending += sampled;
    (sampled == 0 && *pending > 0).then(|| std::mem::take(pending))
}

/// Whether this sample turned a few deletions into a mass delete (said once per deletion).
fn mass_delete_started(before: u64, now: u64) -> bool {
    const MASS_DELETE_FILES: u64 = 100;
    before < MASS_DELETE_FILES && now >= MASS_DELETE_FILES
}

/// While a long deletion goes on there is no quiet sample to end it: every sixth sample (half a
/// minute) says how many files it has taken so far.
fn deletion_progress(samples: &mut u32, pending: u64, sampled: u64) -> Option<u64> {
    if sampled == 0 {
        if pending == 0 {
            *samples = 0;
        }
        return None;
    }
    *samples += 1;
    samples.is_multiple_of(6).then_some(pending)
}

fn confirmed_upload_mb_s(bytes: u64, elapsed: Duration) -> f64 {
    if elapsed.is_zero() {
        0.0
    } else {
        bytes as f64 / elapsed.as_secs_f64() / 1_000_000.0
    }
}

impl<T: Transport> Running<T> {
    fn empty() -> Self {
        Self {
            volume: None,
            storage: None,
            sync_send_gate: None,
            mount: None,
            unmounting: None,
            key: None,
            cancel: None,
            storage_cancel: None,
            tasks: Vec::new(),
            drain: None,
            provisional: None,
            remote: None,
            last_error: None,
            ram_buffer: false,
            removed: false,
            channel_missing_told: false,
        }
    }

    /// Mounted, or still unmounting.
    fn active(&self) -> bool {
        self.mount.is_some() || self.unmounting.is_some()
    }

    /// A stop was refused or is unfinished after it ended the background work: nothing syncs
    /// or backs up until another unmount finishes it.
    fn partly_unmounted(&self) -> bool {
        self.volume.is_some() && self.cancel.is_none()
    }

    fn mount_point(&self) -> Option<String> {
        match (&self.mount, &self.unmounting) {
            (Some(m), _) => Some(m.mount_point()),
            (None, Some((p, _))) => Some(p.clone()),
            (None, None) => None,
        }
    }
}

/// How [`Agent::stop_drive`] ended.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Stop {
    /// Unmounted (if it was mounted), with any unfinished RAM writes made durable on disk.
    /// `drained` is false if open handles were cut.
    Done { drained: bool },
    /// The unmount did not finish before the deadline and is still running.
    InProgress,
    /// Pending RAM writes could not be saved, so the volume remains alive in the agent.
    Blocked(String),
}

impl<T: Transport, M: Mounter<TelegramStorage<T>>> Agent<T, M> {
    pub fn new(deps: AgentDeps<T, M>) -> Result<Arc<Self>, String> {
        let AgentDeps {
            transport,
            creds,
            secrets,
            mounter,
            paths,
            timings,
        } = deps;
        let (events, _) = broadcast::channel(256);
        let auth = Arc::new(Auth::new(
            transport.clone(),
            creds,
            secrets.clone(),
            telefs_telegram::auth::system_clock(),
        ));
        let write_settings = load_write_settings(&paths.ui_settings_file())?;
        let mut records = load_drives(&paths.drives_file())?;
        // before anything opens a catalog: opening one migrates it
        let mut upgrade_errors = BTreeMap::new();
        for rec in &records {
            let drive_dir = paths.drive_dir(&rec.id);
            let custom = custom_cache_base(&rec.options, &rec.id);
            let free = crate::drive::disk_space(&drive_dir).map(|(free, _)| free);
            if let Err(e) = upgrade_volume(&drive_dir, custom.as_deref(), free) {
                upgrade_errors.insert(
                    rec.id.clone(),
                    format!("the drive could not be upgraded, nothing was changed: {e}"),
                );
            }
        }
        let mut restore_errors = recover_pending_restores(&paths, &mut records);
        restore_errors.extend(upgrade_errors);
        let mut map = BTreeMap::new();
        for rec in records {
            // encrypted drives start without their key (locked)
            let id = rec.id.clone();
            let restore_error = restore_errors.get(&id).cloned();
            if let Some(error) = &restore_error {
                tracing::error!("catalog restore for drive {id} needs recovery: {error}");
            }
            let older = changed_by_older_release(&paths.drive_dir(&id)).map(|folder| {
                format!(
                    "an older TeleFS version added files after the upgrade; they are not shown \
                     here and stay in {}",
                    folder.display()
                )
            });
            let mut drive = Drive::new(rec, restore_error);
            drive.older_notice = older;
            map.insert(id, Arc::new(drive));
        }
        let drives = Mutex::new(map);
        drives.size(write_settings);
        let imported_chats = load_imported_chats(&paths.imported_chats_file())?;
        let (remote_view_changes, _) = watch::channel(0u64);
        let listings = Arc::new(Listings::new(
            paths
                .imported_chats_file()
                .parent()
                .unwrap_or(Path::new(".")),
        ));
        let speed = crate::speed::Speed::load(paths.speed_limits_file());
        let agent = Arc::new(Self {
            speed,
            transport,
            auth,
            mounter: Arc::new(mounter),
            paths,
            timings,
            write_settings: Mutex::new(write_settings),
            proxy: crate::proxy::Proxy::new(Arc::clone(&secrets)),
            secrets,
            events,
            drives,
            imported_chats: Arc::new(Mutex::new(imported_chats)),
            listings,
            remote_view_changes,
            persist: Mutex::new(()),
            reserved_channels: Mutex::new(BTreeSet::new()),
            started: Instant::now(),
            shutting_down: CancellationToken::new(),
            session_pending: std::sync::atomic::AtomicBool::new(true),
            request_gate: Arc::new(RequestGate::new()),
            bundle_limit: std::sync::atomic::AtomicU64::new(0),
            auth_transition: AsyncMutex::new(()),
            auth_cancellation: Mutex::new(CancellationToken::new()),
            auth_waiting: watch::Sender::new(0),
            ending: AtomicUsize::new(0),
            signed_out: std::sync::atomic::AtomicBool::new(false),
            qr: Mutex::new(None),
            imports: Mutex::new(BTreeMap::new()),
            next_import: std::sync::atomic::AtomicU64::new(1),
            upload_rates: Mutex::new(BTreeMap::new()),
            transfers: Mutex::new(BTreeMap::new()),
            cancelled_uploads: Mutex::new(BTreeMap::new()),
            version_walks: Mutex::new(BTreeMap::new()),
        });
        // Forward login state changes to subscribers.
        let mut rx = agent.auth.subscribe();
        let weak = Arc::downgrade(&agent);
        let ev = agent.events.clone();
        let stop = agent.shutting_down.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = stop.cancelled() => return,
                    r = rx.changed() => if r.is_err() { return },
                }
                let Some(agent) = weak.upgrade() else {
                    return;
                };
                let _ = ev.send(Event::Auth(agent.auth_info()));
            }
        });
        Self::spawn_upload_diagnostics(&agent);
        Ok(agent)
    }

    fn spawn_upload_diagnostics(agent: &Arc<Self>) {
        let weak = Arc::downgrade(agent);
        let stop = agent.shutting_down.clone();
        let initial = agent.transport.upload_stats();
        tokio::spawn(async move {
            let mut previous_at = tokio::time::Instant::now();
            let mut previous_bytes = initial.confirmed_bytes;
            let mut previous_flood_waits = initial.flood_waits;
            let mut previous_chunk_permit_wait_total = initial.chunk_permit_wait_total;
            let mut previous_chunk_permit_wait_count = initial.chunk_permit_wait_count;
            let mut interval = tokio::time::interval(Duration::from_secs(5));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            interval.tick().await;
            let mut deletions = 0;
            let mut deletion_samples = 0;
            let mut delete_time = Duration::ZERO;
            let mut cleanup_flushes = 0;
            loop {
                tokio::select! {
                    () = stop.cancelled() => return,
                    _ = interval.tick() => {}
                }
                let Some(agent) = weak.upgrade() else {
                    return;
                };
                let drives: Vec<_> = lock(&agent.drives)
                    .iter()
                    .map(|(id, drive)| (id.clone(), drive.clone()))
                    .collect();
                let mut queued_parts = 0u64;
                let mut in_flight_parts = 0u64;
                let mut upload_buffers = 0u64;
                let mut work = UploadWorkTimings::default();
                let mut deleted = 0;
                for (id, drive) in drives {
                    let volume = drive.run.lock().await.volume.clone();
                    let Some(volume) = volume else {
                        continue;
                    };
                    deleted += volume.take_deleted_files();
                    let (time, flushes) = volume.take_delete_costs();
                    delete_time += time;
                    cleanup_flushes += flushes;
                    let report = volume.clone();
                    // only unfinished parts are counted here: leave the confirmed files out
                    let progress = tokio::task::spawn_blocking(move || {
                        report.upload_progress_window(i64::MAX, None, 0, 0, 0)
                    });
                    if let Ok(Ok(window)) = progress.await {
                        let now_ms = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .map_or(0, |d| d.as_millis().min(i64::MAX as u128) as i64);
                        transfer_since(
                            &mut lock(&agent.transfers),
                            &id,
                            window_has_unsent(&window),
                            now_ms,
                        );
                        let waiting: u64 = window
                            .unlisted
                            .iter()
                            .filter(|of| of.state == CoreUploadFileState::Queued)
                            .map(|of| of.parts)
                            .sum();
                        let files = window.files;
                        queued_parts = queued_parts
                            .saturating_add(queued_upload_parts(&files))
                            .saturating_add(waiting);
                        in_flight_parts = in_flight_parts.saturating_add(
                            files
                                .iter()
                                .map(|file| u64::from(file.in_flight_parts))
                                .sum(),
                        );
                    }
                    upload_buffers = upload_buffers.saturating_add(volume.write_buffer_stats().0);
                    let timings = volume.take_upload_work_timings();
                    work.source_read += timings.source_read;
                    work.source_wait += timings.source_wait;
                    work.buffer_wait += timings.buffer_wait;
                    work.hash_encrypt += timings.hash_encrypt;
                    work.permit_wait_total += timings.permit_wait_total;
                    work.permit_wait_count += timings.permit_wait_count;
                    work.permit_wait_max = work.permit_wait_max.max(timings.permit_wait_max);
                }
                let before = deletions;
                if let Some(files) = finished_deletions(&mut deletions, deleted) {
                    let avg_delete_ms = delete_time.as_secs_f64() * 1000.0 / files as f64;
                    tracing::info!(files, avg_delete_ms, cleanup_flushes, "files deleted");
                }
                // costs only count towards a deletion: ordinary copying also flushes
                if deletions == 0 {
                    delete_time = Duration::ZERO;
                    cleanup_flushes = 0;
                }
                if mass_delete_started(before, deletions) {
                    tracing::info!("mass delete started");
                }
                if let Some(files) = deletion_progress(&mut deletion_samples, deletions, deleted) {
                    tracing::info!(files, "files being deleted");
                }
                let stats = agent.transport.upload_stats();
                let sampled_at = tokio::time::Instant::now();
                let elapsed = sampled_at.saturating_duration_since(previous_at);
                let confirmed_bytes = stats.confirmed_bytes.saturating_sub(previous_bytes);
                let confirmed_mb_s = confirmed_upload_mb_s(confirmed_bytes, elapsed);
                let flood_waits = stats.flood_waits.saturating_sub(previous_flood_waits);
                let chunk_permit_wait_total = stats
                    .chunk_permit_wait_total
                    .saturating_sub(previous_chunk_permit_wait_total);
                let chunk_permit_wait_count = stats
                    .chunk_permit_wait_count
                    .saturating_sub(previous_chunk_permit_wait_count);
                previous_at = sampled_at;
                previous_bytes = stats.confirmed_bytes;
                previous_flood_waits = stats.flood_waits;
                previous_chunk_permit_wait_total = stats.chunk_permit_wait_total;
                previous_chunk_permit_wait_count = stats.chunk_permit_wait_count;

                if stats.chunks_in_flight == 0
                    && queued_parts == 0
                    && in_flight_parts == 0
                    && confirmed_bytes == 0
                    && flood_waits == 0
                {
                    continue;
                }
                let permit_wait_total = work.permit_wait_total + chunk_permit_wait_total;
                let permit_wait_count = work.permit_wait_count + chunk_permit_wait_count;
                let permit_wait_avg = if permit_wait_count == 0 {
                    Duration::ZERO
                } else {
                    Duration::from_nanos(
                        (permit_wait_total.as_nanos() / u128::from(permit_wait_count))
                            .min(u64::MAX as u128) as u64,
                    )
                };
                let permit_wait_max = work.permit_wait_max.max(stats.chunk_permit_wait_max);
                let (ram_used, ram_limit) = lock(&agent.drives)
                    .values()
                    .fold((0, 0), |(used, limit), d| {
                        (used + d.ram_budget.used(), limit + d.ram_budget.limit())
                    });
                tracing::info!(
                    confirmed_mb_s,
                    chunks_in_flight = stats.chunks_in_flight,
                    busy_connections = stats.busy_connections,
                    total_connections = stats.total_connections,
                    median_chunk_rtt_ms = stats.median_chunk_rtt.as_secs_f64() * 1000.0,
                    p95_chunk_rtt_ms = stats.p95_chunk_rtt.as_secs_f64() * 1000.0,
                    queued_parts,
                    in_flight_parts,
                    ram_buffer_used_mb = ram_used as f64 / 1_000_000.0,
                    ram_buffer_limit_mb = ram_limit as f64 / 1_000_000.0,
                    upload_buffers_mb = upload_buffers as f64 / 1_000_000.0,
                    source_read_ms = work.source_read.as_secs_f64() * 1000.0,
                    source_wait_ms = work.source_wait.as_secs_f64() * 1000.0,
                    buffer_wait_ms = work.buffer_wait.as_secs_f64() * 1000.0,
                    hash_encrypt_ms = work.hash_encrypt.as_secs_f64() * 1000.0,
                    permit_wait_avg_ms = permit_wait_avg.as_secs_f64() * 1000.0,
                    permit_wait_max_ms = permit_wait_max.as_secs_f64() * 1000.0,
                    flood_waits_5s = flood_waits,
                    flood_wait_remaining_ms = stats.flood_wait_remaining.as_secs_f64() * 1000.0,
                    "upload diagnostics"
                );
            }
        });
    }

    /// Upload files of up to `limit` bytes together, many in one document, on drives mounted
    /// from now on. Off (0) unless set: see `docs/small-file-bundling.md`.
    pub fn set_bundle_limit(&self, limit: u64) {
        self.bundle_limit
            .store(limit, std::sync::atomic::Ordering::SeqCst);
    }

    /// What the proxy requests act on. Without one they only read and save.
    pub fn set_proxy_control(&self, control: Arc<dyn crate::proxy::ProxyControl>) {
        self.proxy.connect(control);
    }

    /// Fired when a `Shutdown` request arrives; the process should then call [`Agent::shutdown`].
    pub fn shutdown_requested(&self) -> CancellationToken {
        self.shutting_down.clone()
    }

    /// Check the stored session and mount every auto-mount drive that needs no password typed.
    ///
    /// A timed-out check lets existing local volumes mount while the check retries in the
    /// background. Reaching Telegram is still required before mounting from a remote snapshot.
    pub async fn start(self: &Arc<Self>) {
        self.unlock_remembered().await;
        self.session_pending
            .store(true, std::sync::atomic::Ordering::SeqCst);
        // held until the mounts the answer allows are done, so a sign-out cannot run in between
        let _auth_transition = match self.check_session().await {
            SessionCheck::Obsolete => return self.end_session_check(),
            SessionCheck::Interrupted => return self.spawn_session_retry(),
            SessionCheck::Answered(guard, answer) => {
                if let Err(e) = answer {
                    if session_error_is_transient(&e) {
                        let timed_out = matches!(&e, AuthError::SessionCheckTimeout(_));
                        tracing::warn!("session check failed ({e}); retrying in the background");
                        if timed_out {
                            self.mount_auto_drives(true).await;
                        }
                        return self.spawn_session_retry();
                    }
                    tracing::warn!("session check failed: {e}");
                }
                guard
            }
        };
        self.end_session_check();
        // a mount may restore from the remote: auth requests must not wait for that
        drop(_auth_transition);
        self.mount_auto_drives(false).await;
    }

    /// Open the encrypted drives whose password this PC remembers. A saved value that is
    /// missing, unreadable or wrong leaves the drive locked, to be asked for.
    async fn unlock_remembered(&self) {
        let drives: Vec<_> = lock(&self.drives).values().cloned().collect();
        for d in drives {
            let (id, wanted) = {
                let rec = lock(&d.rec);
                (
                    rec.id.clone(),
                    rec.encrypted && rec.options.remember_password,
                )
            };
            if let Some(key) = removal::open_key(&self.paths.drive_dir(&id)) {
                d.run.lock().await.key = Some(key);
                continue;
            }
            if !wanted {
                continue;
            }
            let password = match self.secrets.get(&password_key(&id)) {
                Ok(Some(bytes)) => String::from_utf8(bytes).ok(),
                Ok(None) => None,
                Err(error) => {
                    tracing::warn!("drive {id}: the saved password cannot be read: {error}");
                    None
                }
            };
            let Some(password) = password.map(Secret::new) else {
                continue;
            };
            let ks = FileKeyStore(self.paths.drive_dir(&id).join("key.bin"));
            match unlock_key(&ks, password.expose()) {
                Ok(key) => d.run.lock().await.key = Some(key),
                Err(_) => tracing::warn!("drive {id}: the saved password does not open it"),
            }
        }
    }

    /// Save a password that just opened `d`, if the drive remembers it. A failure only means
    /// being asked again.
    fn remember_password(&self, d: &Drive<T>, password: &Secret) {
        let (id, wanted) = {
            let rec = lock(&d.rec);
            (rec.id.clone(), rec.options.remember_password)
        };
        if wanted
            && let Err(error) = self
                .secrets
                .put(&password_key(&id), password.expose().as_bytes())
        {
            tracing::warn!("drive {id}: the password could not be saved: {error}");
        }
    }

    fn forget_password(&self, id: &str) -> Result<(), ErrorBody> {
        self.secrets
            .remove(&password_key(id))
            .map_err(|e| err(ErrorCode::Internal, e.to_string()))
    }

    fn spawn_session_retry(self: &Arc<Self>) {
        let agent = self.clone();
        tokio::spawn(async move { agent.retry_session_check().await });
    }

    /// Ask Telegram about the saved login, holding the auth transition. An auth request that
    /// arrives first drops the unanswered check, so its late answer cannot restore a session.
    async fn check_session(&self) -> SessionCheck<'_> {
        let guard = self.auth_transition.lock().await;
        // signed out, or a new login is under way: the saved login is no longer the question
        if self.signed_out.load(std::sync::atomic::Ordering::SeqCst)
            || !matches!(
                self.auth.state(),
                AuthState::LoggedOut | AuthState::LoggedIn
            )
        {
            return SessionCheck::Obsolete;
        }
        let mut waiting = self.auth_waiting.subscribe();
        tokio::select! {
            biased;
            _ = waiting.wait_for(|n| *n > 0) => SessionCheck::Interrupted,
            answer = self.auth.check() => SessionCheck::Answered(guard, answer),
        }
    }

    fn ending(&self) -> Ending<'_> {
        self.ending.fetch_add(1, Ordering::SeqCst);
        Ending(&self.ending)
    }

    async fn lock_auth_transition(&self) -> tokio::sync::MutexGuard<'_, ()> {
        /// Also uncounts a request that was dropped while it waited.
        struct Waiting<'a>(&'a watch::Sender<usize>);
        impl Drop for Waiting<'_> {
            fn drop(&mut self) {
                self.0.send_modify(|n| *n -= 1);
            }
        }
        self.auth_waiting.send_modify(|n| *n += 1);
        let _waiting = Waiting(&self.auth_waiting);
        self.auth_transition.lock().await
    }

    fn auth_cancellation(&self) -> CancellationToken {
        lock(&self.auth_cancellation).clone()
    }

    fn cancel_auth_transitions(&self) {
        self.auth_cancellation().cancel();
    }

    fn reset_auth_cancellation(&self) {
        *lock(&self.auth_cancellation) = CancellationToken::new();
    }

    async fn code_delivery(&self) -> ResponseBody {
        use telefs_telegram::transport::CodeVia as Sent;
        let via = |v| match v {
            Sent::App => CodeVia::App,
            Sent::Sms => CodeVia::Sms,
            Sent::Call => CodeVia::Call,
            Sent::Email => CodeVia::Email,
            Sent::EmailSetup => CodeVia::EmailSetup,
            Sent::EmailSetupSent => CodeVia::EmailSetupSent,
            Sent::Other => CodeVia::Other,
        };
        ResponseBody::CodeDelivery {
            delivery: self.auth.code_info().await.map(|info| CodeDelivery {
                via: via(info.via),
                next: info.next.map(via),
                wait_secs: info.wait_secs,
            }),
        }
    }

    async fn with_auth_transition<R>(
        &self,
        action: impl std::future::Future<Output = Result<R, ErrorBody>>,
    ) -> Result<R, ErrorBody> {
        const CANCELLED: &str = "authentication request cancelled by logout or shutdown";
        let cancel = self.auth_cancellation();
        let _auth_transition = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(err(ErrorCode::Conflict, CANCELLED)),
            guard = self.lock_auth_transition() => guard,
        };
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(err(ErrorCode::Conflict, CANCELLED)),
            result = async {
                self.stop_qr().await;
                action.await
            } => result,
        }
    }

    /// Check the session again after 2 s, 4 s, 8 s ... up to 60 s apart, until it answers (or
    /// is rejected, or the agent shuts down).
    async fn retry_session_check(self: Arc<Self>) {
        // Production starts at 2 s; the fast timings of tests shrink the pauses with the tick.
        let mut pause = self.timings.tick.min(Duration::from_secs(2));
        let longest = Duration::from_secs(60).max(pause);
        loop {
            tokio::select! {
                () = self.shutting_down.cancelled() => return,
                () = tokio::time::sleep(pause) => {}
            }
            let (auth_transition, answer) = match self.check_session().await {
                SessionCheck::Interrupted => continue,
                SessionCheck::Obsolete => {
                    self.stop_provisional_mounts().await;
                    return self.end_session_check();
                }
                SessionCheck::Answered(guard, answer) => (guard, answer),
            };
            match answer {
                Err(e) if session_error_is_transient(&e) => {
                    pause = (pause * 2).min(longest);
                    continue;
                }
                Err(e) => {
                    tracing::warn!("session check failed: {e}");
                    self.stop_provisional_mounts().await;
                }
                Ok(AuthState::LoggedIn) => {
                    tracing::info!("Telegram is reachable again; the saved login was checked");
                    if self.shutting_down.is_cancelled() {
                        return;
                    }
                    self.start_provisional_work().await;
                    self.end_session_check();
                    drop(auth_transition);
                    return self.mount_auto_drives(false).await;
                }
                Ok(_) => {
                    tracing::warn!("the saved login was rejected");
                    self.stop_provisional_mounts().await;
                }
            }
            return self.end_session_check();
        }
    }

    /// Refuse to start on a drive while the session is ending.
    fn ensure_available(&self) -> Result<(), ErrorBody> {
        if self.ending.load(Ordering::SeqCst) > 0 || self.shutting_down.is_cancelled() {
            return Err(err(ErrorCode::Conflict, "TeleFS is signing out or closing"));
        }
        Ok(())
    }

    /// Await a remote call for a drive without holding its lock, so that status, unmount,
    /// sign-out and shutdown do not wait for Telegram. The caller holds the drive's `lifecycle`,
    /// and the answer is discarded if the drive was stopped before it came.
    async fn off_lock<'d, F: std::future::Future>(
        &self,
        d: &'d Drive<T>,
        mut run: tokio::sync::MutexGuard<'d, Running<T>>,
        remote: F,
    ) -> Result<(tokio::sync::MutexGuard<'d, Running<T>>, F::Output), ErrorBody> {
        let stop = CancellationToken::new();
        run.remote = Some(stop.clone());
        drop(run);
        let answer = tokio::select! {
            biased;
            () = stop.cancelled() => None,
            () = self.shutting_down.cancelled() => None,
            answer = remote => Some(answer),
        };
        let mut run = d.run.lock().await;
        run.remote = None;
        match answer {
            Some(answer) if !stop.is_cancelled() && !run.removed => Ok((run, answer)),
            _ => Err(err(ErrorCode::Conflict, REMOTE_CANCELLED)),
        }
    }

    fn all_drives(&self) -> Vec<Arc<Drive<T>>> {
        lock(&self.drives).values().cloned().collect()
    }

    /// The login was confirmed: give the drives mounted before that their background work.
    async fn start_provisional_work(&self) {
        for d in self.all_drives() {
            let mut run = d.run.lock().await;
            let Some(snap) = run.provisional.take() else {
                continue;
            };
            let Some(cancel) = run.cancel.clone() else {
                continue;
            };
            snap.volume.set_write_blocked(false);
            snap.storage.set_held(false);
            probe_premium(snap.storage.clone());
            let id = lock(&d.rec).id.clone();
            run.tasks = self.spawn_background(
                &id,
                snap.volume.clone(),
                snap,
                cancel,
                d.remote_views.clone(),
                d.schedule.subscribe(),
            );
        }
    }

    /// The login was rejected: unmount what was mounted before the answer. Queued and staged
    /// data stays on disk (or, for the RAM buffer, the volume stays open) for after a login.
    async fn stop_provisional_mounts(&self) {
        for d in self.all_drives() {
            if d.run.lock().await.provisional.is_none() {
                continue;
            }
            let stop = loop {
                match Self::stop_drive(&d, self.timings.shutdown_timeout).await {
                    Stop::InProgress if !self.shutting_down.is_cancelled() => {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    stop => break stop,
                }
            };
            if let Stop::Blocked(message) = stop {
                // a later, logged-in unmount must be free to upload what is left
                let mut run = d.run.lock().await;
                run.provisional = None;
                if let Some(storage) = &run.storage {
                    storage.set_held(false);
                }
                drop(run);
                let id = lock(&d.rec).id.clone();
                self.emit(Event::Notice {
                    drive: Some(id),
                    message,
                });
            }
            self.emit_drive(&d).await;
        }
    }

    /// What the window is told about the login: a saved login that is still being checked is not
    /// "logged out".
    fn auth_info(&self) -> AuthInfo {
        if self
            .session_pending
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            AuthInfo::Checking
        } else {
            map_auth(&self.auth.state())
        }
    }

    fn end_session_check(&self) {
        self.session_pending
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let _ = self.events.send(Event::Auth(self.auth_info()));
    }

    async fn mount_auto_drives(self: &Arc<Self>, allow_pending_local: bool) {
        let ids: Vec<String> = lock(&self.drives).keys().cloned().collect();
        for id in ids {
            let Some(d) = self.drive(&id) else { continue };
            let (auto, enc) = {
                let r = lock(&d.rec);
                (r.options.auto_mount, r.encrypted)
            };
            // a password this PC remembers has already opened the drive
            let mut locked = enc && d.run.lock().await.key.is_none();
            if locked
                && !allow_pending_local
                && self.auth.state() == AuthState::LoggedIn
                && let Some(key) = self.clear_key(&d).await
            {
                d.run.lock().await.key = Some(key);
                locked = false;
                self.emit_drive(&d).await;
            }
            let can_mount_from_pending = allow_pending_local
                && self
                    .session_pending
                    .load(std::sync::atomic::Ordering::SeqCst)
                && try_holds_a_catalog(&self.paths.volume_dir(&id)).unwrap_or(false);
            if auto
                && !locked
                && (self.auth.state() == AuthState::LoggedIn || can_mount_from_pending)
                && let Err(e) = self.do_mount(&d, allow_pending_local).await
                // cancelled or overtaken by a sign-out: the drive is not in error
                && e.message != REMOTE_CANCELLED
                && self.ending.load(Ordering::SeqCst) == 0
                && !self.shutting_down.is_cancelled()
                && (allow_pending_local || self.auth.state() == AuthState::LoggedIn)
            {
                tracing::warn!("auto-mount of {id} failed: {}", e.message);
                d.run.lock().await.last_error = Some(e.message);
            }
        }
    }

    fn drive(&self, id: &str) -> Option<Arc<Drive<T>>> {
        lock(&self.drives).get(id).cloned()
    }

    fn need_drive(&self, id: &str) -> Result<Arc<Drive<T>>, ErrorBody> {
        self.drive(id)
            .ok_or_else(|| err(ErrorCode::NotFound, "no such drive"))
    }

    /// Stands for a disk write that fails, after whatever else happens while it is under way.
    fn failing_save() -> Result<(), ErrorBody> {
        #[cfg(test)]
        if let Some(step) = FAILING_SAVE.with(|step| step.borrow_mut().take()) {
            return Err(step());
        }
        Ok(())
    }

    /// The only way the routes of a registered drive change. `change` is first made to a copy of
    /// the record, which is saved; only then is it made to the record itself. So nobody can
    /// install or save a route that is not on disk, and a failed save has nothing to undo.
    /// `persist` keeps every other save and route change out meanwhile.
    ///
    /// `change` runs twice and must only depend on the routes it is given. `None` changes nothing.
    fn change_routes<R>(
        &self,
        drive: &Drive<T>,
        change: impl Fn(&mut DriveRecord) -> Option<R>,
    ) -> Result<Option<R>, ErrorBody> {
        Self::failing_save()?;
        self.change_routes_held(&lock(&self.persist), drive, change)
    }

    /// [`Self::change_routes`] for a caller that keeps `persist` over several steps.
    fn change_routes_held<R>(
        &self,
        _persist: &std::sync::MutexGuard<'_, ()>,
        drive: &Drive<T>,
        change: impl Fn(&mut DriveRecord) -> Option<R>,
    ) -> Result<Option<R>, ErrorBody> {
        if !self.save_changed(_persist, drive, &change)? {
            return Ok(None);
        }
        Ok(change(&mut lock(&drive.rec)))
    }

    /// The first half of a route change: saves the drives as they will be after `change`, and
    /// leaves the records alone. For a change that no reader may see until a later step has
    /// worked: make it to the record after that step, or [`Self::save_held`] to take it back,
    /// without letting go of `persist` in between. `false`: `change` changes nothing.
    fn save_changed<R>(
        &self,
        _persist: &std::sync::MutexGuard<'_, ()>,
        drive: &Drive<T>,
        change: impl Fn(&mut DriveRecord) -> Option<R>,
    ) -> Result<bool, ErrorBody> {
        let mut next = lock(&drive.rec).clone();
        if change(&mut next).is_none() {
            return Ok(false);
        }
        let recs: Vec<DriveRecord> = lock(&self.drives)
            .values()
            .map(|other| {
                if std::ptr::eq(&**other, drive) {
                    next.clone()
                } else {
                    lock(&other.rec).clone()
                }
            })
            .collect();
        save_drives(&self.paths.drives_file(), &recs).map_err(|e| err(ErrorCode::Internal, e))?;
        Ok(true)
    }

    fn save(&self) -> Result<(), ErrorBody> {
        Self::failing_save()?;
        self.save_held(&lock(&self.persist))
    }

    /// [`Self::save`] for a caller that holds `persist`.
    fn save_held(&self, _persist: &std::sync::MutexGuard<'_, ()>) -> Result<(), ErrorBody> {
        let recs: Vec<DriveRecord> = lock(&self.drives)
            .values()
            .map(|d| lock(&d.rec).clone())
            .collect();
        save_drives(&self.paths.drives_file(), &recs).map_err(|e| err(ErrorCode::Internal, e))
    }

    async fn list_available_chats(&self) -> Result<ResponseBody, ErrorBody> {
        self.require_login()?;
        let chats = self
            .transport
            .list_dialogs()
            .await
            .map_err(|e| err(ErrorCode::Internal, e.to_string()))?
            .into_iter()
            .take(2000)
            .map(|chat| ChatInfo {
                id: chat.id,
                title: chat.title,
                kind: match chat.kind {
                    telefs_telegram::transport::DialogKind::SavedMessages => {
                        ChatKind::SavedMessages
                    }
                    telefs_telegram::transport::DialogKind::Group => ChatKind::Group,
                    telefs_telegram::transport::DialogKind::Channel => ChatKind::Channel,
                },
            })
            .collect();
        Ok(ResponseBody::AvailableChats { chats })
    }

    async fn import_chat(
        &self,
        chat_id: i64,
        options: ChatImportOptions,
    ) -> Result<ResponseBody, ErrorBody> {
        self.require_login()?;
        if let Some(chat) = lock(&self.imported_chats).get(&chat_id).cloned() {
            // importing it again is how the person asks for a full check
            self.listings.forget(chat_id);
            self.notify_remote_views_changed();
            return Ok(ResponseBody::ImportedChat(chat));
        }
        let chat = self
            .transport
            .list_dialogs()
            .await
            .map_err(|e| err(ErrorCode::Internal, e.to_string()))?
            .into_iter()
            .find(|chat| chat.id == chat_id)
            .ok_or_else(|| err(ErrorCode::NotFound, "selected chat is not accessible"))?;
        let imported = ImportedChatInfo {
            id: chat.id,
            title: chat.title,
            kind: match chat.kind {
                telefs_telegram::transport::DialogKind::SavedMessages => ChatKind::SavedMessages,
                telefs_telegram::transport::DialogKind::Group => ChatKind::Group,
                telefs_telegram::transport::DialogKind::Channel => ChatKind::Channel,
            },
            options,
        };
        // a listing kept from an earlier import (or written after its removal) is not this one's
        self.listings.forget(chat_id);
        {
            let _persist = lock(&self.persist);
            let mut chats = lock(&self.imported_chats);
            if let Some(existing) = chats.get(&chat_id) {
                return Ok(ResponseBody::ImportedChat(existing.clone()));
            }
            chats.insert(chat_id, imported.clone());
            let all: Vec<_> = chats.values().cloned().collect();
            if let Err(e) = save_imported_chats(&self.paths.imported_chats_file(), &all) {
                chats.remove(&chat_id);
                return Err(err(ErrorCode::Internal, e));
            }
        }
        self.notify_remote_views_changed();
        self.configure_imported_dialogs().await;
        Ok(ResponseBody::ImportedChat(imported))
    }

    fn notify_remote_views_changed(&self) {
        self.remote_view_changes
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }

    async fn configure_imported_dialogs(&self) {
        let imported: Vec<_> = lock(&self.imported_chats).keys().copied().collect();
        let drives: Vec<_> = lock(&self.drives).values().cloned().collect();
        for drive in drives {
            let mut dialogs = imported.clone();
            dialogs.extend(
                lock(&drive.rec)
                    .folder_channels
                    .values()
                    .map(|route| route.dialog_id),
            );
            if let Some(storage) = drive.run.lock().await.storage.clone() {
                storage.configure_dialog_views(&dialogs);
            }
        }
    }

    async fn remove_imported_chat(&self, chat_id: i64) -> Result<ResponseBody, ErrorBody> {
        let not_imported = || err(ErrorCode::NotFound, "this chat is not imported");
        let roots = lock(&self.imported_chats)
            .get(&chat_id)
            .map(imported_chat_roots)
            .ok_or_else(not_imported)?;
        let drives: Vec<_> = lock(&self.drives).values().cloned().collect();
        // Intent first, then the folders, and the registry last: whatever fails, the chat is
        // still listed and can be removed again, and no folder is left without its cleanup.
        for drive in &drives {
            let mut record = lock(&drive.rec);
            for root in &roots {
                if !record.pending_remote_view_removals.contains(root) {
                    record.pending_remote_view_removals.push(root.clone());
                }
            }
        }
        self.save()?;
        // No sync pass may put a folder back before the chat has left the registry. The run
        // lock comes first, as everywhere, and keeps a mount out meanwhile.
        let mut held = Vec::new();
        for drive in &drives {
            let run = drive.run.lock().await;
            held.push((run, drive.remote_views.lock.lock().await));
        }
        // taken out first: the lock guards must not be borrowed across the await below
        let mounted: Vec<_> = drives
            .iter()
            .zip(&held)
            .filter_map(|(drive, (run, _))| Some((drive, run.volume.clone()?)))
            .collect();
        let last = lock(&self.imported_chats).len() == 1;
        let mut removed = Vec::new();
        for (drive, volume) in mounted {
            let roots = roots.clone();
            tokio::task::spawn_blocking(move || {
                roots
                    .iter()
                    .try_for_each(|root| volume.remove_readonly_remote_tree(root))?;
                if last {
                    drop_empty_import_folders(&volume)?;
                }
                Ok(())
            })
            .await
            .map_err(|e| err(ErrorCode::Internal, e.to_string()))?
            .map_err(core_err)?;
            removed.push(drive);
        }
        {
            let _persist = lock(&self.persist);
            let mut chats = lock(&self.imported_chats);
            let chat = chats.remove(&chat_id).ok_or_else(not_imported)?;
            let all: Vec<_> = chats.values().cloned().collect();
            if let Err(error) = save_imported_chats(&self.paths.imported_chats_file(), &all) {
                chats.insert(chat_id, chat);
                return Err(err(ErrorCode::Internal, error));
            }
        }
        for drive in removed {
            lock(&drive.rec)
                .pending_remote_view_removals
                .retain(|pending| !roots.contains(pending));
        }
        drop(held);
        // The removal is recorded now: an intent that stays behind is only redone at mount.
        if let Err(error) = self.save() {
            tracing::warn!("imported chat {chat_id} removed, cleanup not cleared: {error:?}");
        }
        self.listings.forget(chat_id);
        self.notify_remote_views_changed();
        self.configure_imported_dialogs().await;
        Ok(ResponseBody::Ack)
    }

    fn list_imported_chats(&self) -> ResponseBody {
        ResponseBody::ImportedChats {
            drives: lock(&self.imported_chats).values().cloned().collect(),
        }
    }

    async fn list_imported_chat_documents(&self, chat_id: i64) -> Result<ResponseBody, ErrorBody> {
        self.require_login()?;
        let Some(options) = lock(&self.imported_chats).get(&chat_id).map(|c| c.options) else {
            return Err(err(
                ErrorCode::NotFound,
                "import the chat before listing its documents",
            ));
        };
        // One more than is shown, so a chat with exactly the limit is not called truncated.
        let listing = self
            .transport
            .list_wanted_documents(chat_id, 0, LISTED_DOCUMENTS + 1, wanted(options))
            .await
            .map_err(documents_error)?;
        let truncated = listing.truncated || listing.documents.len() > LISTED_DOCUMENTS;
        let documents = listing
            .documents
            .into_iter()
            .take(LISTED_DOCUMENTS)
            .map(|document| ChatDocumentInfo {
                message_id: document.message_id,
                name: document.name,
                size: document.size,
            })
            .collect();
        Ok(ResponseBody::ChatDocuments {
            documents,
            truncated,
        })
    }

    async fn set_snapshot_interval(
        &self,
        id: &str,
        interval_secs: u64,
        daily_at: Option<u16>,
    ) -> Result<ResponseBody, ErrorBody> {
        if !(MIN_SNAPSHOT_INTERVAL_SECS..=MAX_SNAPSHOT_INTERVAL_SECS).contains(&interval_secs) {
            return Err(err(
                ErrorCode::BadRequest,
                "snapshot interval is outside allowed bounds",
            ));
        }
        let d = self.need_drive(id)?;
        if daily_at.is_some_and(|minute| minute >= 24 * 60) {
            return Err(err(
                ErrorCode::BadRequest,
                "the sync time must be within one day",
            ));
        }
        let previous = {
            let mut rec = lock(&d.rec);
            let previous = (rec.snapshot_interval_secs, rec.snapshot_daily_at);
            rec.snapshot_interval_secs = interval_secs;
            rec.snapshot_daily_at = daily_at;
            previous
        };
        if let Err(e) = self.save() {
            let mut rec = lock(&d.rec);
            (rec.snapshot_interval_secs, rec.snapshot_daily_at) = previous;
            return Err(e);
        }
        // A new daily time counts from now: nothing before it was missed. Written after the
        // records, so a failed save cannot mark a run of the old time as done, and under the
        // schedule's write lock, so a run of the old time cannot overwrite it.
        d.schedule.send_modify(|schedule| {
            if let Some(at) = daily_at {
                let dir = self.paths.drive_dir(id);
                let now = self.timings.clock.now();
                let served = daily_marker(latest_occurrence_day(now.0, now.1, at), at);
                let marker = daily_run_file(&dir);
                if let Err(e) =
                    std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&marker, served))
                {
                    // without a marker the schedule counts from now, which is what it would say
                    tracing::warn!("daily sync of {id}: {e}");
                    let _ = std::fs::remove_file(&marker);
                }
            }
            *schedule = Schedule::of(&lock(&d.rec));
        });
        let info = self.info(&d).await;
        self.emit(Event::Drive(info.clone()));
        Ok(ResponseBody::Drive(info))
    }

    /// The channel title goes first: it is what other devices read, and a failure there
    /// leaves the name as it was everywhere. A mounted drive shows the new Explorer label
    /// after its next mount.
    async fn rename_drive(&self, id: &str, name: &str) -> Result<ResponseBody, ErrorBody> {
        self.require_login()?;
        let name = name.trim();
        let d = self.need_drive(id)?;
        let _lifecycle = d.lifecycle.lock().await;
        let channel = {
            let rec = lock(&d.rec);
            ChannelRef {
                id: rec.channel_id,
                access_hash: rec.access_hash,
            }
        };
        self.transport
            .set_title(channel, name)
            .await
            .map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
        let previous = {
            let mut rec = lock(&d.rec);
            (
                std::mem::replace(&mut rec.name, name.to_owned()),
                std::mem::replace(&mut rec.options.label, volume_label(name)),
            )
        };
        if let Err(e) = self.save() {
            let mut rec = lock(&d.rec);
            (rec.name, rec.options.label) = previous;
            return Err(e);
        }
        let info = self.info(&d).await;
        self.emit(Event::Drive(info.clone()));
        Ok(ResponseBody::Drive(info))
    }

    async fn set_drive_sync(&self, id: &str, enabled: bool) -> Result<ResponseBody, ErrorBody> {
        let d = self.need_drive(id)?;
        let dir = self.paths.drive_dir(id);
        let file = sync_file(&dir);
        let sync_change = d.sync_config.lock().await;
        let deadline = Instant::now() + self.timings.shutdown_timeout;
        // Turning sync off is the way out of a file that holds no setting. It is written anew
        // with the name the catalog syncs as, which a new one would replace, and removed only
        // when there is none. A failed read is still an error.
        let (saved, remove) = match saved_sync_setting(&file) {
            Ok(saved) => (saved, false),
            Err(e) if !enabled && e.kind() == std::io::ErrorKind::InvalidData => {
                let owner = sync_owner(&telefs_core::upgrade::volume_dir(&dir))
                    .map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
                let remove = owner.is_none();
                (owner.map(|name| (false, name)), remove)
            }
            Err(e) => return Err(err(ErrorCode::Internal, unreadable(&file, &e))),
        };
        let was_on = saved.as_ref().is_some_and(|(on, _)| *on);
        // The setting is saved under `run`, with no send admitted, so no mount or stop can fall
        // between the two. The wait itself leaves `run` free.
        let (run, gate) = loop {
            let run = d.run.lock().await;
            let gate = run.sync_send_gate.clone();
            if !enabled && let Some(gate) = &gate {
                gate.close();
                if !gate.wait_idle(Duration::ZERO).await {
                    drop(run);
                    let left = deadline.saturating_duration_since(Instant::now());
                    if gate.wait_idle(left).await {
                        // a stop or remount may have replaced the gate meanwhile
                        continue;
                    }
                    // not on a drive that is being torn down
                    if was_on && d.run.lock().await.cancel.is_some() {
                        gate.open();
                    }
                    return Err(err(
                        ErrorCode::Conflict,
                        "a sync message is still being sent; try disabling sync again",
                    ));
                }
            }
            break (run, gate);
        };
        // A stop that was refused halfway has ended the sync task: nothing would sync or report.
        if enabled && run.partly_unmounted() {
            return Err(err(
                ErrorCode::Conflict,
                "the drive is partly unmounted; unmount again, mount it, then turn sync on",
            ));
        }
        let device = saved.map_or_else(
            || {
                let pc = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".to_owned());
                let unique = new_drive_id();
                let tail = unique.get(unique.len().saturating_sub(4)..).unwrap_or("");
                format!("{pc} {tail}")
            },
            |(_, device)| device,
        );
        let text = format!("{}\n{device}", if enabled { "on" } else { "off" });
        let tmp = file.with_extension("tmp");
        let saving = if remove {
            std::fs::remove_file(&file)
        } else {
            std::fs::create_dir_all(&dir)
                .and_then(|()| telefs_core::write_synced(&tmp, text.as_bytes()))
                .and_then(|()| std::fs::rename(&tmp, &file))
        };
        if let Err(e) = saving {
            if was_on && let Some(gate) = &gate {
                gate.open();
            }
            return Err(err(ErrorCode::Internal, e.to_string()));
        }
        if enabled && let Some(gate) = &gate {
            gate.open();
        }
        drop(run);
        drop(sync_change);
        Ok(ResponseBody::Drive(self.info(&d).await))
    }

    fn register_drive(&self, d: Arc<Drive<T>>, owns_reservation: bool) -> Result<(), ErrorBody> {
        let rec = lock(&d.rec).clone();
        let _persist = lock(&self.persist);
        let mut drives = lock(&self.drives);
        if Self::mount_point_taken(&drives, &rec.options.mount_point) {
            return Err(err(
                ErrorCode::Conflict,
                "another drive already uses that mount point",
            ));
        }
        if Self::channel_taken(&drives, rec.channel_id) {
            return Err(err(
                ErrorCode::Conflict,
                "another drive already uses that Telegram channel",
            ));
        }

        if !owns_reservation && lock(&self.reserved_channels).contains(&rec.channel_id) {
            return Err(err(
                ErrorCode::Conflict,
                "that Telegram channel is being created by another request",
            ));
        }

        drives.insert(rec.id.clone(), d);
        let recs: Vec<DriveRecord> = drives
            .values()
            .map(|drive| lock(&drive.rec).clone())
            .collect();
        if let Err(error) = save_drives(&self.paths.drives_file(), &recs) {
            drives.remove(&rec.id);
            return Err(err(ErrorCode::Internal, error));
        }
        Ok(())
    }

    fn ledger_path(&self, id: &str) -> PathBuf {
        self.paths.drive_dir(id).join(BACKUP_LEDGER)
    }

    fn snap_ctx(&self, d: &Drive<T>, run: &Running<T>) -> Option<SnapCtx<T>> {
        let id = lock(&d.rec).id.clone();
        Some(SnapCtx {
            id: id.clone(),
            secrets: self.secrets.clone(),
            volume: run.volume.clone()?,
            storage: run.storage.clone()?,
            sync_send_gate: run.sync_send_gate.clone()?,
            key: run.key.clone(),
            drive_dir: self.paths.drive_dir(&id),
            hint_file: self.paths.drive_dir(&id).join(HINT_FILE),
            tmp: self.paths.tmp_dir(),
            ledger: self.ledger_path(&id),
            cursor_file: self.paths.drive_dir(&id).join(BACKUP_CURSOR),
            pending_publish_file: self.paths.drive_dir(&id).join(BACKUP_PENDING),
            conflicts: self.paths.drive_dir(&id).join("conflicts"),
            lock: d.snap.clone(),
            routing: d.routing.clone(),
            sync_file: sync_file(&self.paths.drive_dir(&id)),
            cancel: run.cancel.clone()?,
        })
    }

    async fn list_folder_channels(&self, id: &str) -> Result<ResponseBody, ErrorBody> {
        let drive = self.need_drive(id)?;
        let rec = lock(&drive.rec).clone();
        let volume = drive.run.lock().await.volume.clone();
        let path_by_id = rec
            .folder_channels
            .values()
            .filter_map(|route| {
                let id = route.node_id?;
                volume
                    .as_ref()
                    .and_then(|volume| path_for_node(volume, id))
                    .map(|path| (id, path))
            })
            .collect::<std::collections::HashMap<_, _>>();
        let mappings = rec
            .folder_channels
            .iter()
            .map(|(folder, route)| {
                let status = lock(&drive.remote_views.statuses)
                    .get(&folder_view_status_key(route.node_id, folder))
                    .copied()
                    .unwrap_or(FolderViewStatus {
                        remote_file_count: 0,
                        sync_state: FolderSyncState::Syncing,
                    });
                FolderChannelInfo {
                    folder: route
                        .node_id
                        .and_then(|node_id| path_by_id.get(&node_id).cloned())
                        .unwrap_or_else(|| format!("/{folder}")),
                    chat_id: route.dialog_id,
                    channel_id: route.channel.id,
                    remote_file_count: status.remote_file_count,
                    sync_state: status.sync_state,
                }
            })
            .collect();
        Ok(ResponseBody::FolderChannels {
            drive: rec.id,
            mappings,
        })
    }

    async fn set_folder_channel(
        &self,
        id: &str,
        folder: &str,
        chat_id: Option<i64>,
    ) -> Result<ResponseBody, ErrorBody> {
        self.require_login()?;
        let drive = self.need_drive(id)?;
        let name = folder.strip_prefix('/').ok_or_else(|| {
            err(
                ErrorCode::BadRequest,
                "folder must be a top-level directory",
            )
        })?;
        if name.is_empty() || name.contains('/') || name.contains('\\') {
            return Err(err(
                ErrorCode::BadRequest,
                "folder must be a top-level directory",
            ));
        }
        let volume = drive.run.lock().await.volume.clone().ok_or_else(|| {
            err(
                ErrorCode::Conflict,
                "mount the drive before mapping a folder",
            )
        })?;
        let node = volume
            .stat(folder)
            .map_err(|e| err(ErrorCode::NotFound, e.to_string()))?;
        if node.parent != Some(telefs_core::catalog::ROOT_ID)
            || node.kind != telefs_core::catalog::NodeKind::Dir
        {
            return Err(err(
                ErrorCode::BadRequest,
                "folder must be an existing top-level directory",
            ));
        }
        let selected = if let Some(chat_id) = chat_id {
            let dialog = self
                .transport
                .list_dialogs()
                .await
                .map_err(|e| err(ErrorCode::Internal, e.to_string()))?
                .into_iter()
                .find(|dialog| dialog.id == chat_id)
                .ok_or_else(|| err(ErrorCode::NotFound, "selected channel is not accessible"))?;
            if dialog.kind != DialogKind::Channel {
                return Err(err(
                    ErrorCode::BadRequest,
                    "folder mappings require an existing Telegram channel",
                ));
            }
            let channel = dialog.channel.ok_or_else(|| {
                err(
                    ErrorCode::BadRequest,
                    "selected channel has no usable access reference",
                )
            })?;
            Some(ChannelRoute {
                dialog_id: chat_id,
                channel,
                node_id: Some(node.id),
            })
        } else {
            None
        };

        self.apply_folder_route(&drive, &node, name, selected)
            .await?;
        self.list_folder_channels(id).await
    }

    /// Persist the route of one top-level folder (`None` removes it) and act on it.
    async fn apply_folder_route(
        &self,
        drive: &Arc<Drive<T>>,
        node: &telefs_core::catalog::Node,
        name: &str,
        selected: Option<ChannelRoute>,
    ) -> Result<(), ErrorBody> {
        // Older routing data has no node_id: the folder name identifies those routes.
        let key = telefs_core::path::name_key(name);
        let of_folder = |existing: &str, route: &ChannelRoute| {
            telefs_core::path::name_key(existing) == key || route.node_id == Some(node.id)
        };
        // Saved with the route change: stopped before the folder is removed, the next mount
        // still removes it. It names the folder by node, which a rename does not change.
        let view = format!("{FOLDER_VIEW}{}", node.id);
        let changed = self.change_routes(drive, |rec| {
            let previous = rec.folder_channels.clone();
            let route_changed = rec.folder_channels.iter().any(|(existing, old)| {
                of_folder(existing, old)
                    && selected.is_none_or(|new| {
                        old.dialog_id != new.dialog_id || old.channel != new.channel
                    })
            });
            if route_changed && !rec.pending_remote_view_removals.contains(&view) {
                rec.pending_remote_view_removals.push(view.clone());
            }
            rec.folder_channels
                .retain(|existing, route| !of_folder(existing, route));
            if let Some(route) = selected {
                rec.folder_channels.insert(name.to_owned(), route);
                if !rec.known_channels.contains(&route.channel) {
                    rec.known_channels.push(route.channel);
                }
            }
            Some((previous, route_changed))
        })?;
        let Some((previous, route_changed)) = changed else {
            return Ok(());
        };
        let cleanup = route_changed.then(|| view.clone());
        let old_routes: Vec<_> = previous
            .iter()
            .filter(|(existing, route)| of_folder(existing, route))
            .collect();
        {
            let mut statuses = lock(&drive.remote_views.statuses);
            for (existing, old) in &old_routes {
                statuses.remove(&folder_view_status_key(old.node_id, existing));
            }
            let key = folder_view_status_key(Some(node.id), name);
            if selected.is_some() {
                statuses.insert(
                    key,
                    FolderViewStatus {
                        remote_file_count: 0,
                        sync_state: FolderSyncState::Syncing,
                    },
                );
            }
        }
        apply_routes(drive).await;
        self.configure_imported_dialogs().await;
        if let Some(view) = cleanup
            && let Some(volume) = drive.run.lock().await.volume.clone()
        {
            let _sync_guard = drive.remote_views.lock.lock().await;
            remove_pending_view(&volume, &view).map_err(core_err)?;
            lock(&drive.rec)
                .pending_remote_view_removals
                .retain(|pending| pending != &view);
            self.save()?;
        }
        self.notify_remote_views_changed();
        Ok(())
    }

    async fn dismiss_lost_files(&self, id: &str) -> Result<ResponseBody, ErrorBody> {
        let d = self.need_drive(id)?;
        if let Some(volume) = d.run.lock().await.volume.clone() {
            volume.dismiss_lost_files().map_err(core_err)?;
        }
        self.emit_drive(&d).await;
        Ok(ResponseBody::Ack)
    }

    fn emit(&self, e: Event) {
        let _ = self.events.send(e);
    }

    async fn info(&self, d: &Drive<T>) -> DriveInfo {
        let rec = lock(&d.rec).clone();
        let last_snapshot_at_ms = Ledger::load(&self.ledger_path(&rec.id))
            .retained
            .last()
            .map(|(_, export_ms)| *export_ms);
        let run = d.run.lock().await;
        let restore_error = lock(&d.restore_error).clone();
        let state = if run.active() {
            DriveState::Mounted
        } else if restore_error.is_some() || run.last_error.is_some() {
            DriveState::Error
        } else if rec.encrypted
            && run.key.is_none()
            && !removal::removed(&self.paths.drive_dir(&rec.id))
        {
            DriveState::Locked
        } else {
            DriveState::Stopped
        };
        let mut last_error = run
            .last_error
            .clone()
            .or(restore_error)
            .or_else(|| d.older_notice.clone());
        if run.partly_unmounted()
            && last_error.as_deref() == Some(UNSAVED_EDITS)
            && run
                .volume
                .as_ref()
                .is_some_and(|v| matches!(v.ram_only_uploads(), Ok((0, _))))
        {
            last_error = Some(EDITS_UPLOADED.to_owned());
        }
        let sync_setting_damaged = saved_sync_setting(&sync_file(&self.paths.drive_dir(&rec.id)))
            .is_err_and(|e| e.kind() == std::io::ErrorKind::InvalidData);
        let d_id = rec.id.clone();
        DriveInfo {
            id: rec.id,
            name: rec.name,
            state,
            options: rec.options,
            encrypted: rec.encrypted,
            snapshot_interval_secs: rec.snapshot_interval_secs,
            snapshot_daily_at: rec.snapshot_daily_at,
            last_snapshot_at_ms,
            mounted_at: run.mount_point(),
            last_error,
            partly_unmounted: run.partly_unmounted(),
            lost: run.volume.as_ref().map(lost_files).unwrap_or_default(),
            sync_setting_damaged,
            password_hint: saved_hint(&self.paths.drive_dir(&d_id)).filter(|h| !h.is_empty()),
            password_removed: removal::removed(&self.paths.drive_dir(&d_id)),
        }
    }

    async fn emit_drive(&self, d: &Drive<T>) {
        let i = self.info(d).await;
        self.emit(Event::Drive(i));
    }

    fn channel_of(rec: &DriveRecord) -> ChannelRef {
        ChannelRef {
            id: rec.channel_id,
            access_hash: rec.access_hash,
        }
    }

    fn require_login(&self) -> Result<(), ErrorBody> {
        if self.auth.state() == AuthState::LoggedIn {
            Ok(())
        } else {
            Err(err(ErrorCode::Unauthenticated, "log in to Telegram first"))
        }
    }

    async fn stop_qr(&self) {
        let qr = { lock(&self.qr).take() };
        if let Some(qr) = qr {
            qr.cancel.cancel();
            let _ = qr.task.await;
        }
    }

    /// Size every drive's own buffer again (the settings or the number of drives changed), and
    /// the staging cap of those that are mounted.
    async fn resize_buffers(&self) {
        let settings = {
            let saved = lock(&self.write_settings);
            self.drives.size(*saved);
            *saved
        };
        let drives: Vec<_> = lock(&self.drives).values().cloned().collect();
        for drive in &drives {
            let volume = drive.run.lock().await.volume.clone();
            let Some(volume) = volume else { continue };
            if settings.mode == WriteMode::SaveSsd {
                let mb = drive_buffer(drive, settings, drives.len());
                volume.set_staging_limit(u64::from(mb) << 20);
            }
        }
    }

    // ----- mounting -----

    /// Makes a downloaded backup the local state of a drive that has no catalog: the cursor, then
    /// the routes, then the catalog. The catalog goes last because without it the next mount
    /// recovers again and writes the other two anew.
    ///
    /// What a failure leaves: at the cursor, the old state; at the routes, a cursor that the next
    /// recovery replaces; at the catalog, that cursor and the old routes, saved back.
    ///
    /// The record gets the routes only once the catalog is in, so nobody sees them before.
    fn commit_recovered_catalog(
        &self,
        d: &Drive<T>,
        root: &Path,
        staged: &Path,
        routing: &RemoteRouting,
        cursor: &SnapshotCursor,
    ) -> Result<(), ErrorBody> {
        let not_installed = |e: std::io::Error| {
            err(
                ErrorCode::Internal,
                format!("could not install the remote catalog: {e}"),
            )
        };
        std::fs::create_dir_all(root).map_err(not_installed)?;
        let id = lock(&d.rec).id.clone();
        // held so that no route change is saved between the new routes and putting them back
        let persist = lock(&self.persist);
        save_snapshot_cursor(&self.paths.drive_dir(&id).join(BACKUP_CURSOR), cursor)
            .map_err(|e| err(ErrorCode::Internal, e))?;
        Self::failing_save()?;
        let set_routes = |current: &mut DriveRecord| {
            current.folder_channels = routing.folder_channels.clone();
            current.known_channels = routing.known_channels.clone();
            Some(())
        };
        self.save_changed(&persist, d, set_routes)?;
        #[cfg(test)]
        if let Some(step) = BEFORE_INSTALL.with(|step| step.borrow_mut().take()) {
            step();
        }
        if let Err(e) = install_catalog(root, staged) {
            self.save_held(&persist)?;
            return Err(not_installed(e));
        }
        set_routes(&mut lock(&d.rec));
        Ok(())
    }

    async fn do_mount(
        &self,
        d: &Arc<Drive<T>>,
        allow_pending_local: bool,
    ) -> Result<(), ErrorBody> {
        let mut rec = lock(&d.rec).clone();
        let root = self.paths.volume_dir(&rec.id);
        let local_startup_mount = allow_pending_local
            && self
                .session_pending
                .load(std::sync::atomic::Ordering::SeqCst)
            && try_holds_a_catalog(&root).unwrap_or(false);
        if !local_startup_mount {
            self.require_login()?;
        }
        let _lifecycle = d.lifecycle.lock().await;
        let mut run = d.run.lock().await;
        if run.removed {
            return Err(err(ErrorCode::NotFound, "no such drive"));
        }
        // settings and routes may have changed while the locks were awaited
        rec = lock(&d.rec).clone();
        // A stop that timed out may also leave the drive mounted with its tasks already told to
        // end (the token is taken): that drive would upload nothing.
        if run.unmounting.is_some() || (run.mount.is_some() && run.cancel.is_none()) {
            return Err(err(
                ErrorCode::Conflict,
                "the previous unmount is still in progress; unmount again to wait for it",
            ));
        }
        if run.mount.is_some() {
            return Ok(());
        }
        self.ensure_available()?;
        if !local_startup_mount {
            self.require_login()?;
        }
        if run.volume.is_some() {
            return Err(err(
                ErrorCode::Conflict,
                "Pending writes remain in memory after an unsuccessful unmount. Keep TeleFS open and retry unmount before mounting again.",
            ));
        }
        if let Some(error) = lock(&d.restore_error).clone() {
            // a drive that was not upgraded has nothing to restore
            let upgraded = not_upgraded(&self.paths.drive_dir(&rec.id)).is_ok_and(|yet| !yet);
            return Err(err(
                ErrorCode::Conflict,
                if upgraded {
                    format!("catalog restore needs recovery before mounting: {error}")
                } else {
                    error
                },
            ));
        }
        // The password may have been removed on another device, which the head says.
        if run.key.is_none() && !local_startup_mount && rec.encrypted {
            let (relocked, found) = self.off_lock(d, run, self.clear_key(d)).await?;
            run = relocked;
            run.key = found.or(run.key.take());
            rec = lock(&d.rec).clone();
        }
        if rec.encrypted && run.key.is_none() {
            return Err(err(
                ErrorCode::Locked,
                "unlock the drive with its password first",
            ));
        }
        if pending_restore_path(&root).exists() {
            return Err(err(
                ErrorCode::Conflict,
                "an interrupted catalog restore must be recovered before mounting; restart the agent",
            ));
        }
        if run.key.is_some() && !rec.encrypted_data {
            // recorded before anything can be uploaded with the key
            lock(&d.rec).encrypted_data = true;
            if let Err(e) = self.save() {
                lock(&d.rec).encrypted_data = rec.encrypted_data;
                return Err(e);
            }
        }
        let cancel = CancellationToken::new();
        let storage_cancel = CancellationToken::new();
        let drive_dir = self.paths.drive_dir(&rec.id);
        // read before anything starts: taken for absent, the first would leave sync closed until
        // switched again, and the second would send backups without the key
        let file = sync_file(&drive_dir);
        let saved = saved_sync_setting(&file)
            .map_err(|e| err(ErrorCode::Internal, unreadable(&file, &e)))?;
        key_envelope(&drive_dir)?;
        let sync_send_gate = SyncSendGate::new(saved.is_some_and(|(on, _)| on));
        let storage = TelegramStorage::new(
            self.transport.clone(),
            Self::channel_of(&rec),
            StorageConfig {
                upload_parallelism: UPLOAD_PARALLELISM,
                upload_ram_budget: Some(Arc::clone(&d.ram_budget)),
                speed_limits: Some(self.speed.limits()),
                ..StorageConfig::default()
            },
            storage_cancel.clone(),
        );
        install_routes(d, Some(&storage));
        let synced = self.paths.drive_dir(&rec.id).join("synced-channels.json");
        storage
            .remember_synced_channels(synced.clone())
            .map_err(|e| {
                err(
                    ErrorCode::Internal,
                    format!("cannot read {}: {e}; try mounting again", synced.display()),
                )
            })?;
        let mut imported_dialogs: Vec<_> = lock(&self.imported_chats).keys().copied().collect();
        imported_dialogs.extend(rec.folder_channels.values().map(|route| route.dialog_id));
        storage.configure_dialog_views(&imported_dialogs);
        // A power loss can keep the name of a catalog and lose its contents. An empty file holds
        // no drive: leaving it would open an empty one and never recover the real one.
        let catalog = root.join("catalog.db");
        if catalog.is_file()
            && !try_holds_a_catalog(&root).map_err(|e| err(ErrorCode::Internal, e.to_string()))?
        {
            std::fs::remove_file(&catalog).map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
        }
        if !catalog.exists() {
            let has_local_state = root.exists()
                && std::fs::read_dir(&root)
                    .map_err(|e| err(ErrorCode::Internal, e.to_string()))?
                    .next()
                    .is_some();
            if has_local_state {
                return Err(err(
                    ErrorCode::Conflict,
                    "the local volume has incomplete state; it was kept untouched",
                ));
            }
            let tmp = self.paths.tmp_dir();
            std::fs::create_dir_all(&tmp).map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
            let staged = tmp.join(format!("restore-{}.db", rec.id));
            let _ = std::fs::remove_file(&staged);
            let routing = RemoteRouting {
                folder_channels: rec.folder_channels.clone(),
                known_channels: rec.known_channels.clone(),
            };
            let lists = |key| {
                SnapshotStore::new(storage.clone(), key)
                    .with_trusted_legacy_routing(routing.clone())
            };
            let store = lists(run.key.clone());
            let (relocked, mut restored) = self
                .off_lock(d, run, store.restore_to_with_routing(&staged))
                .await
                .inspect_err(|_| {
                    let _ = std::fs::remove_file(&staged);
                })?;
            run = relocked;
            // A drive added here and never unlocked may have had its password removed since.
            if matches!(restored, Err(SnapshotError::KeyRequired)) {
                let (relocked, found) = self.off_lock(d, run, self.clear_key(d)).await?;
                run = relocked;
                if let Some(key) = found {
                    run.key = Some(key.clone());
                    let store = lists(Some(key));
                    let again = store.restore_to_with_routing(&staged);
                    (run, restored) = self.off_lock(d, run, again).await?;
                }
            }
            // settings may have changed while the lock was free
            rec = lock(&d.rec).clone();
            match restored {
                Ok((_, routing, restored_head_id)) => {
                    let bytes = std::fs::read(&staged)
                        .map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
                    self.commit_recovered_catalog(
                        d,
                        &root,
                        &staged,
                        &routing,
                        &SnapshotCursor {
                            head_message_id: Some(restored_head_id),
                            catalog_hash: Some(hash_hex(&bytes)),
                            ..SnapshotCursor::default()
                        },
                    )?;
                    rec = lock(&d.rec).clone();
                    install_routes(d, Some(&storage));
                }
                Err(SnapshotError::NoSnapshot) => {}
                Err(e) => return Err(err(ErrorCode::Internal, e.to_string())),
            }
            let _ = std::fs::remove_file(staged);
        }
        let mut cfg = volume_config(&rec.options, &root, &rec.id);
        let mut settings = *lock(&self.write_settings);
        let count = lock(&self.drives).len();
        settings.buffer_limit_mb = drive_buffer(d, settings, count);
        apply_write_settings(&mut cfg, settings);
        cfg.ram_budget = Some(Arc::clone(&d.ram_budget));
        let key = run.key.clone();
        let st = storage.clone();
        let ram_buffer = cfg.memory_staging;
        let volume = tokio::task::spawn_blocking(move || match &key {
            Some(k) => Volume::open_encrypted(&root, Arc::new(st), cfg, k),
            None => Volume::open(&root, Arc::new(st), cfg),
        })
        .await
        .map_err(|e| err(ErrorCode::Internal, e.to_string()))?
        .map_err(core_err)?;
        if removal::removed(&drive_dir) {
            volume.set_sealing(false);
        }
        if !rec.pending_remote_view_removals.is_empty() {
            // a chat still listed had its removal stopped half way: its folder stays
            let listed: HashSet<_> = lock(&self.imported_chats)
                .values()
                .flat_map(imported_chat_roots)
                .collect();
            let due: Vec<_> = rec
                .pending_remote_view_removals
                .iter()
                .filter(|view| !listed.contains(*view))
                .cloned()
                .collect();
            for view in &due {
                remove_pending_view(&volume, view).map_err(core_err)?;
            }
            // only what was removed: the record may have changed while the volume opened
            lock(&d.rec)
                .pending_remote_view_removals
                .retain(|view| !due.contains(view));
            self.save()?;
        }
        // also a folder left by a removal made while the drive was stopped, or by an older version
        if lock(&self.imported_chats).is_empty() {
            drop_empty_import_folders(&volume).map_err(core_err)?;
        }
        // before anything can process deletions: parts retained snapshots reference must stay
        volume
            .set_snapshot_floor(Ledger::load(&self.ledger_path(&rec.id)).floor())
            .map_err(core_err)?;
        let mut bundle_limit = self.bundle_limit.load(std::sync::atomic::Ordering::SeqCst);
        if self
            .paths
            .root()
            .join(telefs_ipc::data_dir::GROUP_SMALL_FILES_FILE)
            .is_file()
        {
            bundle_limit = bundle_limit.max(BUNDLE_MAX_FILE);
        }
        // deleted files wait 30 days in /.Trash unless the person chose otherwise
        volume.default_trash_days(30).map_err(core_err)?;
        let skip = telefs_ipc::data_dir::SKIP_UPLOAD_CHECK_FILE;
        volume.set_upload_check_off_file(self.paths.root().join(skip));
        let hide = telefs_ipc::data_dir::HIDE_TRASH_FOLDER_FILE;
        volume.set_trash_hidden_file(self.paths.root().join(hide));
        volume.set_verify_uploads(true);
        // RAM staging would otherwise cap it lower
        volume.set_part_size(u64::from(UPLOAD_PART_SIZE_MB) << 20);
        volume.set_bundle_limit(bundle_limit);
        if bundle_limit > 0 {
            volume.set_bundle_wait(BUNDLE_WAIT);
        }
        // An edit held in RAM could be stranded there by a rejected login.
        volume.set_write_blocked(local_startup_mount && ram_buffer);
        // nothing is asked of Telegram for a drive until its login is confirmed
        storage.set_held(local_startup_mount);
        let premium_probe = (!local_startup_mount).then(|| storage.clone());
        let mounter = self.mounter.clone();
        let (vol2, opts) = (volume.clone(), rec.options.clone());
        let mount = tokio::task::spawn_blocking(move || mounter.mount(vol2, &opts))
            .await
            .map_err(|e| err(ErrorCode::Internal, e.to_string()))?
            .map_err(|e| err(ErrorCode::Internal, format!("mount failed: {e}")))?;
        let snap = SnapCtx {
            id: rec.id.clone(),
            secrets: self.secrets.clone(),
            volume: volume.clone(),
            storage: storage.clone(),
            sync_send_gate: sync_send_gate.clone(),
            key: run.key.clone(),
            drive_dir: self.paths.drive_dir(&rec.id),
            hint_file: self.paths.drive_dir(&rec.id).join(HINT_FILE),
            tmp: self.paths.tmp_dir(),
            ledger: self.ledger_path(&rec.id),
            cursor_file: self.paths.drive_dir(&rec.id).join(BACKUP_CURSOR),
            pending_publish_file: self.paths.drive_dir(&rec.id).join(BACKUP_PENDING),
            conflicts: self.paths.drive_dir(&rec.id).join("conflicts"),
            lock: d.snap.clone(),
            routing: d.routing.clone(),
            sync_file: sync_file(&self.paths.drive_dir(&rec.id)),
            cancel: cancel.clone(),
        };
        let tasks = if local_startup_mount {
            run.provisional = Some(snap);
            Vec::new()
        } else {
            self.spawn_background(
                &rec.id,
                volume.clone(),
                snap,
                cancel.clone(),
                d.remote_views.clone(),
                d.schedule.subscribe(),
            )
        };
        run.volume = Some(volume);
        run.ram_buffer = ram_buffer;
        run.storage = Some(storage);
        run.sync_send_gate = Some(sync_send_gate);
        run.mount = Some(mount);
        run.cancel = Some(cancel);
        run.storage_cancel = Some(storage_cancel);
        run.tasks = tasks;
        run.last_error = None;
        drop(run);
        // Premium only raises the upload-size limit, so probe after exposing the mounted drive.
        if let Some(storage) = premium_probe {
            probe_premium(storage);
        }
        tracing::info!("drive {} mounted", rec.id);
        self.emit_drive(d).await;
        Ok(())
    }

    /// Uploads, deletions, purge and periodic catalog snapshots for one mounted drive.
    fn spawn_background(
        &self,
        id: &str,
        volume: Vol<T>,
        snap: SnapCtx<T>,
        cancel: CancellationToken,
        remote_views: Arc<RemoteViewSync>,
        mut schedule: watch::Receiver<Schedule>,
    ) -> Vec<JoinHandle<()>> {
        // Sub-second timings exist only for tests; they replace the per-drive interval, which
        // production values never go below `MIN_SNAPSHOT_INTERVAL_SECS`.
        let test_snapshot_every = (self.timings.snapshot_every < Duration::from_secs(1))
            .then_some(self.timings.snapshot_every);
        let (tick, purge_every, remote_check_every) = (
            self.timings.tick,
            self.timings.purge_every,
            self.timings
                .remote_check_every
                .max(Duration::from_millis(1)),
        );
        let (events, id_s) = (self.events.clone(), id.to_owned());
        let (vol, c) = (volume.clone(), cancel.clone());
        let clock = self.timings.clock.clone();
        let sender = snap.clone();
        let work = tokio::spawn(async move {
            let mut said_newer = false;
            let mut retry = (0, None);
            let mut last: Option<TransferInfo> = None;
            let mut last_purge = Instant::now();
            if let Err(e) = vol.expire_read_cache() {
                tracing::warn!("read cache retention on {id_s}: {e}");
            }
            loop {
                tokio::select! {
                    () = c.cancelled() => return,
                    () = tokio::time::sleep(tick) => {}
                }
                // held files stay queued, and their attempts are not spent
                if sender.may_send(&mut retry, tick, remote_check_every).await
                    && let Err(e) = vol.run_uploads_cancellable(UPLOAD_JOBS, &c).await
                {
                    tracing::warn!("uploads on {id_s}: {e}");
                }
                let newer = sender.storage.newer_list() == Some(true);
                if newer != said_newer {
                    said_newer = newer;
                    let (drive, message) = (id_s.clone(), NEWER_DRIVE.to_owned());
                    let _ = events.send(match newer {
                        true => Event::Notice {
                            drive: Some(drive),
                            message,
                        },
                        false => Event::NoticeCleared { drive, message },
                    });
                }
                if last_purge.elapsed() >= purge_every {
                    last_purge = Instant::now();
                    // before the tombstone purge, which releases what expired
                    if let Err(e) = vol.expire_trash(clock.now().0 * 1000) {
                        tracing::warn!("trash retention on {id_s}: {e}");
                    }
                    if let Err(e) = vol.purge_tombstones() {
                        tracing::warn!("purge on {id_s}: {e}");
                    }
                    if let Err(e) = vol.expire_read_cache() {
                        tracing::warn!("read cache retention on {id_s}: {e}");
                    }
                }
                let report = vol.clone();
                if let Ok(Ok(s)) = tokio::task::spawn_blocking(move || report.stats()).await {
                    let t = transfer_info(&s);
                    if last != Some(t) {
                        last = Some(t);
                        let _ = events.send(Event::Transfers(DriveTransfers {
                            drive: id_s.clone(),
                            stats: t,
                        }));
                    }
                }
            }
        });
        let (offline, offline_cancel, offline_id) = (volume.clone(), cancel.clone(), id.to_owned());
        let keep_offline = tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = offline_cancel.cancelled() => return,
                    () = tokio::time::sleep(tick) => {}
                }
                tokio::select! {
                    () = offline_cancel.cancelled() => return,
                    // without internet this fails every pass, so it stays out of the warnings
                    r = offline.fetch_offline() => if let Err(e) = r {
                        tracing::debug!("keep offline on {offline_id}: {e}");
                    }
                }
            }
        });
        // Keep remote-part collection after sync, but let uploads cycle independently.
        let (synced, sync_volume, sync_cancel, sync_events, sync_id) = (
            snap.clone(),
            volume.clone(),
            cancel.clone(),
            self.events.clone(),
            id.to_owned(),
        );
        let sync_work = tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = sync_cancel.cancelled() => return,
                    () = tokio::time::sleep(tick) => {}
                }
                let result = tokio::select! {
                    () = sync_cancel.cancelled() => return,
                    result = synced.sync() => result,
                };
                let sync_pass = match result {
                    // Sync was toggled under this pass: it says nothing either way about the
                    // other PCs, so the next one reports.
                    Ok(SyncPassState::Interrupted) => continue,
                    Ok(pass) => Some(pass),
                    Err(e) => {
                        tracing::warn!("sync of {sync_id}: {e}");
                        None
                    }
                };
                let checked = matches!(sync_pass, Some(SyncPassState::Completed));
                match synced.sync_status(&sync_id, checked) {
                    Ok(status) => {
                        let _ = sync_events.send(Event::Sync(status));
                    }
                    Err(e) => tracing::warn!("sync status of {sync_id}: {e}"),
                }
                let deletions = match sync_pass {
                    // nothing is deleted before the file list was looked at, and read
                    _ if synced.storage.newer_list() != Some(false) => None,
                    Some(SyncPassState::Completed) => {
                        synced
                            .sync_send_gate
                            .run(|| sync_volume.process_deletions(16))
                            .await
                    }
                    Some(SyncPassState::Disabled) => {
                        // Keep ordinary volume cleanup available when sync is disabled.
                        Some(sync_volume.process_deletions(16).await)
                    }
                    Some(SyncPassState::Interrupted) | None => None,
                };
                if let Some(Err(e)) = deletions {
                    tracing::warn!("deletions on {sync_id}: {e}");
                }
            }
        });
        let snap_publish = snap.clone();
        let snapshot_task = {
            let (events, id_s) = (self.events.clone(), id.to_owned());
            let cancel = cancel.clone();
            let (poll, clock) = (self.timings.schedule_poll, self.timings.clock.clone());
            let last_run_file = daily_run_file(&self.paths.drive_dir(&id_s));
            tokio::spawn(async move {
                let mut current = *schedule.borrow_and_update();
                let mut retry_after = 0;
                loop {
                    let wait = match current.daily_at {
                        Some(_) => poll,
                        None => test_snapshot_every.unwrap_or(current.every),
                    };
                    tokio::select! {
                        biased;
                        () = cancel.cancelled() => return,
                        changed = schedule.changed() => {
                            if changed.is_err() { return; }
                            current = *schedule.borrow_and_update();
                            retry_after = 0;
                            continue;
                        }
                        () = tokio::time::sleep(wait) => {}
                    }
                    let now = clock.now();
                    let mut day = 0;
                    if let Some(at) = current.daily_at {
                        day = latest_occurrence_day(now.0, now.1, at);
                        let marker = match read_if_there(&last_run_file) {
                            Ok(marker) => marker,
                            // the history is unknown, not empty: leave it and read it again
                            Err(e) => {
                                tracing::warn!("daily sync of {id_s}: {e}");
                                continue;
                            }
                        };
                        let last = marker.and_then(|text| served_day(&text, at));
                        let Some(last) = last else {
                            // no history to have missed: count from now
                            mark_served(&schedule, &last_run_file, (day, at), &id_s);
                            continue;
                        };
                        if now.0 < retry_after || last >= day {
                            continue;
                        }
                        retry_after = now.0 + DAILY_RETRY_SECS;
                    }
                    let done = match snap_publish.publish().await {
                        Ok(SnapshotPublish::Published(h)) => {
                            tracing::info!("snapshot {} of {id_s} published", h.seq);
                            let _ = events.send(Event::BackupPublished {
                                drive: id_s.clone(),
                            });
                            true
                        }
                        Ok(SnapshotPublish::Conflict(conflict)) => {
                            let message = conflict.message();
                            tracing::warn!("{message}");
                            let _ = events.send(Event::Notice {
                                drive: Some(id_s.clone()),
                                message,
                            });
                            true
                        }
                        // not served: the daily run is tried again
                        Ok(SnapshotPublish::Postponed) => {
                            tracing::info!("snapshot of {id_s}: {BACKUP_POSTPONED}");
                            let _ = events.send(Event::Notice {
                                drive: Some(id_s.clone()),
                                message: BACKUP_POSTPONED.to_owned(),
                            });
                            false
                        }
                        // said once, by the upload loop
                        Err(_) if snap_publish.storage.newer_list() == Some(true) => false,
                        Err(e) => {
                            tracing::warn!("snapshot of {id_s} failed: {e}");
                            let _ = events.send(Event::Notice {
                                drive: Some(id_s.clone()),
                                message: format!("snapshot failed: {e}"),
                            });
                            false
                        }
                    };
                    if done && let Some(at) = current.daily_at {
                        mark_served(&schedule, &last_run_file, (day, at), &id_s);
                    }
                }
            })
        };
        let remote_watch = {
            let (events, id_s, cancel) = (self.events.clone(), id.to_owned(), cancel.clone());
            let snap = snap.clone();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        biased;
                        () = cancel.cancelled() => return,
                        () = tokio::time::sleep(remote_check_every) => {}
                    }
                    if snap.storage.looks_held() {
                        continue;
                    }
                    match snap.check_remote().await {
                        Ok(Some(conflict)) => {
                            let message = conflict.message();
                            tracing::warn!("{message}");
                            let _ = events.send(Event::Notice {
                                drive: Some(id_s.clone()),
                                message,
                            });
                        }
                        Ok(None) => {}
                        Err(error) => {
                            tracing::warn!("remote snapshot check on {id_s} failed: {error}")
                        }
                    }
                }
            })
        };
        let imported_views = {
            let (transport, chats, mut changes, sync_lock, routing, statuses) = (
                self.transport.clone(),
                self.imported_chats.clone(),
                self.remote_view_changes.subscribe(),
                remote_views.lock.clone(),
                snap.routing.clone(),
                remote_views.statuses.clone(),
            );
            let (vol, c, events, id_s) = (
                volume.clone(),
                cancel.clone(),
                self.events.clone(),
                id.to_owned(),
            );
            let ui_settings = self.paths.ui_settings_file();
            let listings = self.listings.clone();
            tokio::spawn(async move {
                let mut synced_titles = HashMap::<(u64, i64), String>::new();
                // chat -> refreshes failed in a row, and what the window is told about it
                let mut failing = HashMap::<i64, (u32, String)>::new();
                let cleared = |(count, message): (u32, String)| {
                    if count >= FAILED_REFRESHES_BEFORE_NOTICE {
                        let _ = events.send(Event::NoticeCleared {
                            drive: id_s.clone(),
                            message,
                        });
                    }
                };
                loop {
                    let mut fetched = HashMap::<
                        (i64, Wanted),
                        Result<Arc<(Vec<String>, Vec<RemoteViewFile>)>, String>,
                    >::new();
                    let imported: Vec<_> = lock(&chats).values().cloned().collect();
                    for chat in imported {
                        let key = (chat.id, wanted(chat.options));
                        let tree = match fetched.get(&key) {
                            Some(tree) => tree.clone(),
                            None => {
                                let mut registry = changes.clone();
                                let removed = async {
                                    while lock(&chats).contains_key(&chat.id) {
                                        if registry.changed().await.is_err() {
                                            std::future::pending::<()>().await;
                                        }
                                    }
                                };
                                let tree = tokio::select! {
                                    biased;
                                    () = c.cancelled() => return,
                                    () = removed => continue,
                                    tree = fetch_remote_tree(&listings, transport.as_ref(), chat.id, remote_check_every, key.1) => tree.map(Arc::new),
                                };
                                fetched.insert(key, tree.clone());
                                tree
                            }
                        };
                        match tree {
                            Ok(tree) => {
                                if let Some(failed) = failing.remove(&chat.id) {
                                    cleared(failed);
                                }
                                let _sync_guard = tokio::select! {
                                    biased;
                                    () = c.cancelled() => return,
                                    guard = sync_lock.lock() => guard,
                                };
                                if lock(&chats).contains_key(&chat.id) {
                                    let (vol, ui, id) = (vol.clone(), ui_settings.clone(), chat.id);
                                    // a big chat takes seconds to write: not on a runtime thread
                                    let applied = tokio::task::spawn_blocking(move || {
                                        let folder = imported_folder(&vol, &ui);
                                        let root = imported_chat_root(folder, &chat);
                                        apply_remote_tree(&vol, &root, &tree.0, &tree.1)
                                    })
                                    .await
                                    .map_err(|error| error.to_string())
                                    .and_then(|applied| applied);
                                    if let Err(error) = applied {
                                        tracing::warn!("imported chat {id} on {id_s}: {error}");
                                    }
                                }
                            }
                            Err(error) => {
                                tracing::warn!("imported chat {} on {id_s}: {error}", chat.id);
                                let (count, message) =
                                    failing.entry(chat.id).or_insert_with(|| {
                                        let title = &chat.title;
                                        (0, format!("Could not refresh imported chat {title}"))
                                    });
                                *count = count.saturating_add(1);
                                if count
                                    .checked_sub(FAILED_REFRESHES_BEFORE_NOTICE)
                                    .is_some_and(|n| n % FAILED_REFRESHES_BETWEEN_NOTICES == 0)
                                {
                                    let _ = events.send(Event::Notice {
                                        drive: Some(id_s.clone()),
                                        message: message.clone(),
                                    });
                                }
                            }
                        }
                    }
                    // a chat that was removed has nothing left to report
                    let gone: Vec<i64> = {
                        let chats = lock(&chats);
                        let ids = failing.keys().copied();
                        ids.filter(|id| !chats.contains_key(id)).collect()
                    };
                    for id in gone {
                        if let Some(failed) = failing.remove(&id) {
                            cleared(failed);
                        }
                    }

                    let routes = lock(&routing).folder_channels.clone();
                    for (folder, route) in routes {
                        let status_key = folder_view_status_key(route.node_id, &folder);
                        set_folder_view_status(
                            &statuses,
                            status_key.clone(),
                            FolderSyncState::Syncing,
                            None,
                        );
                        let key = (route.dialog_id, Wanted::default());
                        let tree = match fetched.get(&key) {
                            Some(tree) => tree.clone(),
                            None => {
                                let tree = tokio::select! {
                                    biased;
                                    () = c.cancelled() => return,
                                    tree = fetch_remote_tree(&listings, transport.as_ref(), route.dialog_id, remote_check_every, key.1) => tree.map(Arc::new),
                                };
                                fetched.insert(key, tree.clone());
                                tree
                            }
                        };
                        let tree = match tree {
                            Ok(tree) => tree,
                            Err(error) => {
                                set_folder_view_status(
                                    &statuses,
                                    status_key,
                                    FolderSyncState::Error,
                                    None,
                                );
                                tracing::warn!("folder channel {folder} on {id_s}: {error}");
                                continue;
                            }
                        };
                        // sync must not rename the folder between reading its path and writing
                        // the view there, or the old name comes back as a second folder
                        let drive_sync = tokio::select! {
                            biased;
                            () = c.cancelled() => return,
                            guard = vol.sync_lock() => guard,
                        };
                        let _sync_guard = tokio::select! {
                            biased;
                            () = c.cancelled() => return,
                            guard = sync_lock.lock() => guard,
                        };
                        let current_route = lock(&routing).folder_channels.iter().any(
                            |(current_folder, current)| {
                                current.channel == route.channel
                                    && current.dialog_id == route.dialog_id
                                    && match route.node_id {
                                        Some(node_id) => current.node_id == Some(node_id),
                                        None => {
                                            current.node_id.is_none()
                                                && telefs_core::path::name_key(current_folder)
                                                    == telefs_core::path::name_key(&folder)
                                        }
                                    }
                            },
                        );
                        if !current_route {
                            continue;
                        }
                        // Only routing without a node_id is identified by name: a deleted
                        // folder's route must not move to a new folder that reuses it.
                        let folder_node = match route.node_id {
                            Some(node_id) => Some(node_id),
                            None => vol.stat(&format!("/{folder}")).ok().map(|node| node.id),
                        };
                        let Some(folder_node) = folder_node else {
                            set_folder_view_status(
                                &statuses,
                                status_key,
                                FolderSyncState::Error,
                                None,
                            );
                            continue;
                        };
                        // by node: the person may rename the folder while this runs
                        let (view, files) = (vol.clone(), tree.clone());
                        let applied = tokio::task::spawn_blocking(move || {
                            view.replace_readonly_remote_view(
                                folder_node,
                                "Telegram",
                                &files.0,
                                &files.1,
                            )
                        })
                        .await
                        .map_err(|error| error.to_string())
                        .and_then(|applied| applied.map_err(|error| error.to_string()));
                        let current_name = match applied {
                            Ok(name) => name,
                            Err(error) => {
                                set_folder_view_status(
                                    &statuses,
                                    status_key,
                                    FolderSyncState::Error,
                                    None,
                                );
                                tracing::warn!("folder channel {folder} on {id_s}: {error}");
                                continue;
                            }
                        };
                        set_folder_view_status(
                            &statuses,
                            status_key,
                            FolderSyncState::Synced,
                            Some(tree.1.len() as u64),
                        );
                        drop(drive_sync);
                        if let Some(node_id) = route.node_id {
                            let key = (node_id, route.dialog_id);
                            if synced_titles.get(&key) != Some(&current_name) {
                                drop(_sync_guard);
                                let renamed = tokio::select! {
                                    biased;
                                    () = c.cancelled() => return,
                                    result = tokio::time::timeout(
                                        CHANNEL_RENAME_DEADLINE,
                                        transport.set_title(route.channel, &current_name),
                                    ) => result
                                        .map_err(|_| "no answer in time".to_owned())
                                        .and_then(|done| done.map_err(|error| error.to_string())),
                                };
                                match renamed {
                                    Ok(()) => {
                                        synced_titles.insert(key, current_name);
                                    }
                                    Err(error) => {
                                        set_folder_view_status(
                                            &statuses,
                                            folder_view_status_key(route.node_id, &folder),
                                            FolderSyncState::Error,
                                            None,
                                        );
                                        tracing::warn!(
                                            "renaming mapped Telegram channel for {folder}: {error}"
                                        );
                                    }
                                }
                            }
                        }
                    }
                    tokio::select! {
                        biased;
                        () = c.cancelled() => return,
                        changed = changes.changed() => if changed.is_err() { return; },
                        () = tokio::time::sleep(remote_check_every) => {}
                    }
                }
            })
        };
        let (watched, watch_volume, watch_cancel, watch_events, watch_id) = (
            snap.clone(),
            volume.clone(),
            cancel.clone(),
            self.events.clone(),
            id.to_owned(),
        );
        // Thumbnails and icons, in a task of their own so they never delay uploads.
        let previews = {
            let (vol, id_s, cancel) = (volume, id.to_owned(), cancel);
            let every = tick.saturating_mul(PREVIEW_EVERY_TICKS);
            tokio::spawn(async move {
                let mut wait = tick;
                loop {
                    tokio::select! {
                        biased;
                        () = cancel.cancelled() => return,
                        () = tokio::time::sleep(wait) => {}
                    }
                    wait = every;
                    if let Err(error) = vol.preload_previews(&cancel).await {
                        tracing::warn!("thumbnail preload on {id_s}: {error}");
                    }
                }
            })
        };
        let drive_dir = self.paths.drive_dir(id);
        let watched_folder = tokio::spawn(async move {
            let mut state = folder_watch::Watching::default();
            let every = tick.saturating_mul(WATCH_EVERY_TICKS);
            let publish_every = tick.saturating_mul(MOVE_PUBLISH_EVERY_TICKS);
            let mut published_at: Option<Instant> = None;
            let mut said = String::new();
            let notice = |problem: &str| {
                let _ = watch_events.send(Event::Notice {
                    drive: Some(watch_id.clone()),
                    message: format!("Watched folder: {problem}"),
                });
            };
            loop {
                tokio::select! {
                    () = watch_cancel.cancelled() => return,
                    () = tokio::time::sleep(every) => {}
                }
                let Some(folder) = folder_watch::load(&drive_dir) else {
                    state = folder_watch::Watching::default();
                    continue;
                };
                // its files wait in the folder, and are not reported one by one
                if watched.storage.newer_list() == Some(true) {
                    continue;
                }
                for problem in state
                    .look(&watch_volume, &folder, &drive_dir, &watch_cancel)
                    .await
                {
                    notice(&problem);
                }
                // only two backups are kept: the originals are collected, not published one by one
                if !state.has_originals_to_remove()
                    || published_at.is_some_and(|at| at.elapsed() < publish_every)
                {
                    continue;
                }
                let published = tokio::select! {
                    () = watch_cancel.cancelled() => return,
                    published = watched.publish() => published,
                };
                let problem = match published {
                    Ok(SnapshotPublish::Published(_)) => {
                        published_at = Some(Instant::now());
                        said.clear();
                        let _ = watch_events.send(Event::BackupPublished {
                            drive: watch_id.clone(),
                        });
                        let now = folder_watch::load(&drive_dir);
                        state
                            .remove_originals(&watch_volume, now.as_ref(), &drive_dir)
                            .await;
                        continue;
                    }
                    // the originals wait for a later try
                    Ok(_) => "the originals stay until the file list is backed up".to_owned(),
                    Err(e) => format!("backup before a move failed: {e}"),
                };
                tracing::warn!("watched folder on {watch_id}: {problem}");
                if said != problem {
                    notice(&problem);
                    said = problem;
                }
            }
        });
        vec![
            work,
            watched_folder,
            sync_work,
            snapshot_task,
            remote_watch,
            imported_views,
            previews,
            keep_offline,
        ]
    }

    /// Waits for `step` until `deadline`. Past `grace` it first calls `cut`, which ends the
    /// Telegram flood wait that `step` may be sitting out.
    async fn past_flood_waits<F: Future + Unpin>(
        mut step: F,
        grace: Instant,
        deadline: Instant,
        cut: &impl Fn(),
    ) -> Option<F::Output> {
        let soft = grace
            .min(deadline)
            .saturating_duration_since(Instant::now());
        if let Ok(done) = tokio::time::timeout(soft, &mut step).await {
            return Some(done);
        }
        cut();
        let left = deadline.saturating_duration_since(Instant::now());
        tokio::time::timeout(left, step).await.ok()
    }

    /// Stop background work, unmount, try a short upload pass, then save any remaining RAM writes
    /// to the cache file before dropping the volume. If that local save fails, the volume stays in
    /// the agent and the caller receives an error instead of a successful unmount.
    async fn stop_drive(d: &Arc<Drive<T>>, budget: Duration) -> Stop {
        let deadline = Instant::now() + budget;
        let mut run = d.run.lock().await;
        // Checked before anything is torn down: the user needs the mounted drive and its uploader
        // to resume, cancel or copy out what only they can move on.
        if run.ram_buffer
            && run.mount.is_some()
            && let Some(vol) = run.volume.as_ref()
            && !matches!(vol.ram_only_uploads(), Ok((_, 0)))
        {
            let message = "Paused or failed uploads exist only in memory. Resume or cancel the paused ones and copy failed files elsewhere, then retry unmount.".to_owned();
            run.last_error = Some(message.clone());
            return Stop::Blocked(message);
        }
        if let Some(stop) = run.remote.take() {
            stop.cancel();
        }
        // A flood wait (up to an hour) keeps a publication from ending. After a short grace, if the
        // wait would outlast this attempt, the drive's storage is cancelled: a publication Telegram
        // accepted is found by its marker, any other stays journaled and is sent after the next
        // mount.
        let grace = Instant::now() + (budget / 2).min(FLOOD_GRACE);
        let storage_cancel = run.storage_cancel.clone();
        let storage = run.storage.clone();
        let ram_volume = run.volume.clone().filter(|_| run.ram_buffer);
        let provisional = run.provisional.is_some();
        let cut = || {
            let Some(cancel) = storage_cancel.as_ref().filter(|_| !provisional) else {
                return;
            };
            // Only a flood wait is cut. A transfer that is merely slow is still waited for, and
            // a refused stop leaves the drive sending.
            let left = deadline.saturating_duration_since(Instant::now());
            let wait = storage.as_ref().and_then(|s| s.wait_remaining());
            if wait.is_none_or(|wait| wait <= left) {
                return;
            }
            // A cancelled storage sends nothing again, so never while an edit exists only in RAM.
            // Writes are refused first: none may arrive after the look.
            if let Some(vol) = &ram_volume {
                vol.set_write_blocked(true);
                if !matches!(vol.ram_only_uploads(), Ok((0, _))) {
                    vol.set_write_blocked(false);
                    return;
                }
            }
            cancel.cancel();
        };
        let cut_off = || {
            storage_cancel
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
        };
        // before anything is torn down: a refused stop leaves the drive as it was
        let publishing = std::pin::pin!(d.publishing.lock());
        if Self::past_flood_waits(publishing, grace, deadline, &cut)
            .await
            .is_none()
        {
            tracing::warn!("a snapshot is still being saved; still in progress");
            return Stop::InProgress;
        }
        // only now: a refused stop must leave the drive sending
        if let Some(gate) = &run.sync_send_gate {
            gate.close();
        }
        if let Some(c) = run.cancel.take() {
            c.cancel();
        }
        let mut tasks = std::mem::take(&mut run.tasks).into_iter();
        while let Some(mut t) = tasks.next() {
            if Self::past_flood_waits(&mut t, grace, deadline, &cut)
                .await
                .is_none()
            {
                tracing::warn!("a background task did not stop in time; still in progress");
                run.tasks.push(t);
                run.tasks.extend(tasks);
                // Those tasks were told to end, and the drive stays up with edits that only an
                // upload can save.
                if run.ram_buffer
                    && !cut_off()
                    && run.provisional.is_none()
                    && run
                        .drain
                        .as_ref()
                        .is_none_or(|(_, task)| task.is_finished())
                    && let Some(vol) = run.volume.clone()
                {
                    let token = CancellationToken::new();
                    let task = tokio::spawn(keep_uploading(vol, token.clone()));
                    run.drain = Some((token, task));
                }
                return Stop::InProgress;
            }
        }
        if let Some(gate) = &run.sync_send_gate {
            let left = deadline.saturating_duration_since(Instant::now());
            let idle = std::pin::pin!(gate.wait_idle(left));
            if Self::past_flood_waits(idle, grace, deadline, &cut).await != Some(true) {
                tracing::warn!("a sync channel send is still active; still in progress");
                return Stop::InProgress;
            }
        }
        let mut drained = true;
        let pending = match run.mount.take() {
            Some(mut m) => {
                let point = m.mount_point();
                let left = deadline.saturating_duration_since(Instant::now());
                Some((point, tokio::task::spawn_blocking(move || m.unmount(left))))
            }
            None => run.unmounting.take(),
        };
        if let Some((point, mut task)) = pending {
            let left = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(left, &mut task).await {
                Ok(r) => {
                    drained = matches!(r, Ok(true));
                    if !drained {
                        tracing::warn!(
                            "unmount of {point} left files open; their unsaved writes are kept only if the files still exist"
                        );
                    }
                }
                Err(_) => {
                    tracing::warn!("unmount of {point} did not finish in time; still in progress");
                    run.unmounting = Some((point, task));
                    return Stop::InProgress;
                }
            }
        }
        if let Some(vol) = run.volume.clone() {
            let upload_budget = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(500));
            // parts a writer left on the network finish or stop before the RAM writes are saved
            vol.stop_part_uploads(upload_budget).await;
            // a stopping drive sends what it has: nothing more will be copied into it
            vol.set_bundle_wait(Duration::ZERO);
            // A drive whose login was never confirmed may hold nothing but queued data that is
            // already on disk: it stops like a disk-backed one, without sending anything.
            // A cut storage means the RAM held nothing to send.
            // Under a newer list nothing can be sent: edits held in RAM go to disk, or the
            // update that sends them could not be installed without losing them.
            let held = storage.as_ref().and_then(|s| s.newer_list()) == Some(true);
            let on_disk_only =
                held || cut_off() || run.provisional.is_some() && vol.memory_staging_stats().0 == 0;
            if run.ram_buffer && !on_disk_only {
                // The RAM buffer never reaches the disk: its edits are saved by upload alone, so the
                // stop waits for the uploads within its budget and otherwise is refused. A drain still
                // running at the deadline is cancelled, which requeues its jobs; it is kept and awaited
                // by the next stop instead of being dropped mid-job (that would leave a job claimed).
                // With the drive gone the user cannot reach a failed upload, so each stop retries it.
                if let Err(e) = vol.retry_failed() {
                    tracing::warn!("could not retry the failed uploads: {e}");
                }
                // The uploader of an earlier refused stop is still at work: wait on that one.
                let (token, drain) = match run.drain.take() {
                    Some(running) if !running.1.is_finished() => running,
                    _ => {
                        let token = CancellationToken::new();
                        let task = tokio::spawn(keep_uploading(vol.clone(), token.clone()));
                        (token, task)
                    }
                };
                // Done waiting once nothing is left that an upload alone can move.
                let settled = async {
                    while !drain.is_finished()
                        && !matches!(vol.ram_only_uploads(), Ok((all, stuck)) if all == stuck)
                    {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                };
                let budget = deadline.saturating_duration_since(Instant::now());
                let _ = tokio::time::timeout(budget, settled).await;
                // Unknown is treated as unsaved: the stop must never drop edits it cannot see.
                // Uploads already saved on disk wait there for the next start.
                let unsaved = !matches!(vol.ram_only_uploads(), Ok((0, _)))
                    || vol.persist_pending_writes_to_disk().is_err();
                // A refused stop leaves the uploader running: the user was told to keep TeleFS
                // open until the edits are uploaded. Not before the login is confirmed, when
                // the storage sends nothing and every try would only use up an attempt.
                if unsaved && run.provisional.is_none() {
                    run.drain = Some((token, drain));
                } else {
                    // Let the pass end, so a stopped drive does not keep its catalog open.
                    let mut drain = drain;
                    let left = deadline.saturating_duration_since(Instant::now());
                    if tokio::time::timeout(left, &mut drain).await.is_err() {
                        token.cancel();
                        // kept and awaited by the next stop: dropping it mid-job leaves it claimed
                        run.tasks.push(drain);
                    }
                }
                if unsaved {
                    let message = UNSAVED_EDITS.to_owned();
                    run.last_error = Some(message.clone());
                    return Stop::Blocked(message);
                }
                run.last_error = None;
            } else {
                // nothing is sent for a login that was never confirmed: the queue is on disk
                if run.provisional.is_none() && !cut_off() {
                    let upload_budget = deadline
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(500));
                    let _ = tokio::time::timeout(upload_budget, vol.run_uploads(UPLOAD_JOBS)).await;
                }
                let volume = vol.clone();
                let spill =
                    tokio::task::spawn_blocking(move || volume.persist_pending_writes_to_disk())
                        .await;
                match spill {
                    Ok(Ok(bytes)) => {
                        if bytes > 0 {
                            tracing::info!(
                                "saved {bytes} pending RAM bytes to disk before unmount"
                            );
                        }
                        run.last_error = None;
                    }
                    Ok(Err(error)) => {
                        tracing::error!(
                            "could not save pending RAM writes before unmount: {error}"
                        );
                        let message = "Could not save pending RAM writes to disk. The edits remain only in memory; keep TeleFS open, fix the disk problem, and retry unmount.".to_owned();
                        run.last_error = Some(message.clone());
                        return Stop::Blocked(message);
                    }
                    Err(error) => {
                        tracing::error!(
                            "could not finish saving pending RAM writes before unmount: {error}"
                        );
                        let message = "Could not save pending RAM writes to disk. The edits remain only in memory; keep TeleFS open, fix the disk problem, and retry unmount.".to_owned();
                        run.last_error = Some(message.clone());
                        return Stop::Blocked(message);
                    }
                }
            }
            run.volume = None;
        }
        run.provisional = None;
        run.storage = None;
        run.sync_send_gate = None;
        if let Some(c) = run.storage_cancel.take() {
            c.cancel();
        }
        Stop::Done { drained }
    }

    /// Prepare every mounted drive before acknowledging a normal agent shutdown. If a local
    /// fallback cannot be written, the caller sees an error and the process stays available.
    async fn prepare_shutdown(&self) -> Result<(), ErrorBody> {
        let _ending = self.ending();
        self.stop_all_drives("shutdown").await
    }

    /// Stop every drive before a step that must not run beside them (shutdown, sign-out). A drive
    /// that cannot stop is reported as an error, never skipped.
    async fn stop_all_drives(&self, action: &str) -> Result<(), ErrorBody> {
        let all: Vec<_> = lock(&self.drives).values().cloned().collect();
        for drive in all {
            let stop = Self::stop_drive(&drive, self.timings.shutdown_timeout).await;
            if !matches!(stop, Stop::Done { .. }) {
                self.emit_drive(&drive).await;
            }
            match stop {
                Stop::Done { .. } => {}
                Stop::InProgress => {
                    return Err(err(
                        ErrorCode::Conflict,
                        format!("a drive is still unmounting; retry {action} after it finishes"),
                    ));
                }
                Stop::Blocked(message) => {
                    let id = lock(&drive.rec).id.clone();
                    self.emit(Event::Notice {
                        drive: Some(id),
                        message: message.clone(),
                    });
                    return Err(err(ErrorCode::Conflict, message));
                }
            }
        }
        Ok(())
    }

    /// Whether shutdown may write the session back to the secret store. After a sign-out in this
    /// process it may not: the sign-out wipes the local session even when the server is unreachable.
    pub fn may_save_session(&self) -> bool {
        let signed_out = self.signed_out.load(std::sync::atomic::Ordering::SeqCst);
        !(signed_out && self.auth.state() == AuthState::LoggedOut)
    }

    /// Graceful shutdown: stop background work and wait until every drive is unmounted.
    /// `shutdown_timeout` bounds each wait attempt; unlike manual unmount, process shutdown has no
    /// later caller to resume an in-progress stop, so it keeps waiting before returning.
    pub async fn shutdown(&self) {
        self.shutting_down.cancel();
        let budget = self.timings.shutdown_timeout;
        let mut told = BTreeSet::new();
        loop {
            self.request_gate.close();
            self.cancel_auth_transitions();
            self.request_gate.drain().await;
            self.stop_qr().await;
            let all: Vec<_> = lock(&self.drives).values().cloned().collect();
            // Drives are independent: stop them in parallel, each within the full budget.
            let mut set = tokio::task::JoinSet::new();
            for d in all {
                set.spawn(async move {
                    loop {
                        match Self::stop_drive(&d, budget).await {
                            Stop::Done { .. } => break None,
                            Stop::InProgress => tokio::time::sleep(Duration::from_millis(10)).await,
                            Stop::Blocked(message) => {
                                break Some((d.clone(), message));
                            }
                        }
                    }
                });
            }
            let mut blocked = Vec::new();
            while let Some(stopped) = set.join_next().await {
                blocked.extend(stopped.ok().flatten());
            }
            if blocked.is_empty() {
                break;
            }
            // Unsaved edits keep the agent alive, and the user must be able to act on them.
            self.reset_auth_cancellation();
            self.request_gate.reopen();
            for (d, message) in blocked {
                let id = lock(&d.rec).id.clone();
                if told.insert(id.clone()) {
                    self.emit_drive(&d).await;
                    tracing::error!("{message}; keeping the agent alive and retrying");
                    self.emit(Event::Notice {
                        drive: Some(id),
                        message,
                    });
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        tracing::info!("agent stopped");
    }

    // ----- request handlers -----

    fn mount_point_taken(drives: &BTreeMap<String, Arc<Drive<T>>>, mount_point: &str) -> bool {
        drives.values().any(|d| {
            lock(&d.rec)
                .options
                .mount_point
                .eq_ignore_ascii_case(mount_point)
        })
    }

    fn channel_taken(drives: &BTreeMap<String, Arc<Drive<T>>>, channel_id: i64) -> bool {
        drives
            .values()
            .any(|d| lock(&d.rec).channel_id == channel_id)
    }

    async fn add_drive(&self, mut a: AddDrive) -> Result<ResponseBody, ErrorBody> {
        self.require_login()?;
        validate_cache_limit(a.options.cache_limit)?;
        validate_cache_location(a.options.cache_dir.as_deref())?;
        if let Some(cache) = a.options.cache_dir.as_deref() {
            self.check_cache_apart_from_watched(&[Path::new(cache)])?;
        }
        // One place decides which id form a request used; everything below sees the raw id.
        a.channel = a.channel.map(raw_channel_id).transpose()?;
        if Self::mount_point_taken(&lock(&self.drives), &a.options.mount_point) {
            return Err(err(
                ErrorCode::Conflict,
                "another drive already uses that mount point",
            ));
        }
        if a.channel
            .is_some_and(|id| Self::channel_taken(&lock(&self.drives), id))
        {
            return Err(err(
                ErrorCode::Conflict,
                "another drive already uses that Telegram channel",
            ));
        }
        let cm = ChannelManager::new(self.transport.clone());
        let fresh_channel = a.channel.is_none();
        let channel = match a.channel {
            Some(id) => {
                let found = cm
                    .discover()
                    .await
                    .map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
                let v = found
                    .into_iter()
                    .find(|v| v.channel.channel.id == id)
                    .ok_or_else(|| {
                        err(
                            ErrorCode::NotFound,
                            "that channel is not a TeleFS volume of this account",
                        )
                    })?;
                if v.unsupported {
                    return Err(err(
                        ErrorCode::Unsupported,
                        "that volume was written by a newer version",
                    ));
                }
                v.channel.channel
            }
            None => {
                cm.create(&a.name)
                    .await
                    .map_err(|e| err(ErrorCode::Internal, e.to_string()))?
                    .0
                    .channel
            }
        };
        let rec = DriveRecord {
            id: new_drive_id(),
            name: a.name,
            channel_id: channel.id,
            access_hash: channel.access_hash,
            options: a.options,
            encrypted: false,
            snapshot_interval_secs: self
                .timings
                .snapshot_every
                .as_secs()
                .clamp(MIN_SNAPSHOT_INTERVAL_SECS, MAX_SNAPSHOT_INTERVAL_SECS),
            snapshot_daily_at: None,
            encrypted_data: false,
            folder_channels: BTreeMap::new(),
            known_channels: Vec::new(),
            pending_remote_view_removals: Vec::new(),
        };
        if fresh_channel {
            // a channel made just now holds no snapshot: nothing needs to be kept for one
            if let Err(e) = Ledger::default().save(&self.ledger_path(&rec.id)) {
                tracing::warn!("cannot write the snapshot ledger of {}: {e}", rec.id);
            }
        }
        let d = Arc::new(Drive::new(rec.clone(), None));
        if fresh_channel {
            lock(&self.reserved_channels).insert(channel.id);
        }
        let registered = self.register_drive(d.clone(), fresh_channel);
        if let Err(error) = registered {
            if fresh_channel {
                // The reservation is still held, so nobody can register this channel now:
                // delete it only if no registered drive got it before the reservation.
                if Self::channel_taken(&lock(&self.drives), channel.id) {
                    tracing::warn!(
                        "keeping channel {}: another drive registered it first",
                        channel.id
                    );
                } else if let Err(cleanup_error) = self.transport.delete_channel(channel).await {
                    tracing::error!(
                        "cannot delete unregistered channel {} after AddDrive failed: {cleanup_error}",
                        channel.id
                    );
                }
                if let Err(cleanup_error) = std::fs::remove_file(self.ledger_path(&rec.id))
                    && cleanup_error.kind() != std::io::ErrorKind::NotFound
                {
                    tracing::warn!(
                        "cannot remove snapshot ledger for failed drive {}: {cleanup_error}",
                        rec.id
                    );
                }
                lock(&self.reserved_channels).remove(&channel.id);
            }
            return Err(error);
        }
        if fresh_channel {
            lock(&self.reserved_channels).remove(&channel.id);
        }
        self.resize_buffers().await;
        if !fresh_channel {
            let storage = TelegramStorage::new(
                self.transport.clone(),
                channel,
                StorageConfig::default(),
                CancellationToken::new(),
            );
            let store = SnapshotStore::new(storage, None);
            let latest = store.latest().await;
            // A drive whose password was removed opens with none.
            if store.open_key_seen().is_some()
                && let Some(key) = self.clear_key(&d).await
            {
                d.run.lock().await.key = Some(key);
            }
            // only a convenience: what fails here does not undo the drive
            if let Ok(Some((_, head))) = latest
                && let Some(hint) = head.password_hint
                && let Err(e) = keep_hint(&self.paths.drive_dir(&rec.id), &hint)
            {
                tracing::warn!("{}", e.message);
            }
        }
        let info = self.info(&d).await;
        self.emit(Event::Drive(info.clone()));
        Ok(ResponseBody::Drive(info))
    }

    fn ensure_upgraded(&self, id: &str, refusal: &str) -> Result<(), ErrorBody> {
        if not_upgraded(&self.paths.drive_dir(id))
            .map_err(|e| err(ErrorCode::Internal, e.to_string()))?
        {
            return Err(err(ErrorCode::Conflict, refusal));
        }
        Ok(())
    }

    async fn remove_drive(&self, id: &str) -> Result<ResponseBody, ErrorBody> {
        let d = self.need_drive(id)?;
        let _lifecycle = d.lifecycle.lock().await;
        let mut run = d.run.lock().await;
        if run.removed {
            return Err(err(ErrorCode::NotFound, "no such drive"));
        }
        self.ensure_available()?;
        if run.active() {
            return Err(err(ErrorCode::Conflict, "unmount the drive first"));
        }
        if run.volume.is_some() {
            return Err(err(
                ErrorCode::Conflict,
                "pending writes are still in memory; save them to disk before removing the drive",
            ));
        }
        // The local folders are deleted only when nothing is waiting to upload; the check and
        // the folder list come before anything changes, so a refusal leaves everything as it was.
        let options = lock(&d.rec).options.clone();
        let folders = local_data_dirs(&self.paths.root().join("drives"), &options, id)
            .map_err(|m| err(ErrorCode::Internal, m))?;
        let drive_dir = self.paths.drive_dir(id);
        let root = self.paths.volume_dir(id);
        self.ensure_upgraded(
            id,
            "the drive is not upgraded yet; free disk space and restart TeleFS to remove it",
        )?;
        // the whole drive folder goes, the other releases' volumes with it
        if let Some(folder) =
            only_copy_elsewhere(&drive_dir).map_err(|e| err(ErrorCode::Internal, e.to_string()))?
        {
            return Err(err(
                ErrorCode::Conflict,
                format!(
                    "copy your files with the older TeleFS version, delete this folder, then \
                     remove the drive: {}",
                    folder.display()
                ),
            ));
        }
        let mut incomplete_dirs = vec![root.clone()];
        incomplete_dirs.extend(
            folders
                .iter()
                .filter(|dir| dir.as_path() != drive_dir.as_path())
                .cloned(),
        );
        let catalog_missing =
            !try_holds_a_catalog(&root).map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
        let ledger = self.ledger_path(id);
        let (pending, saved, incomplete) = tokio::task::spawn_blocking(move || {
            let incomplete = catalog_missing && local_dirs_have_entries(&incomplete_dirs)?;
            if incomplete {
                return Ok::<_, CoreError>((false, false, true));
            }
            let pending = has_unconfirmed_local_data(&root)?;
            // The catalog is the only copy of every change after the newest published snapshot.
            let saved = match catalog_identity(&root)? {
                None => true,
                Some(identity) => Ledger::load(&ledger).is_published(&identity),
            };
            Ok((pending, saved, false))
        })
        .await
        .map_err(|e| err(ErrorCode::Internal, e.to_string()))?
        .map_err(core_err)?;
        if incomplete {
            return Err(err(
                ErrorCode::Conflict,
                "the local drive data is incomplete; its registration and files were kept",
            ));
        }
        if pending {
            return Err(err(
                ErrorCode::Conflict,
                "files are still waiting to upload; mount the drive and let them finish first",
            ));
        }
        if !saved {
            return Err(err(
                ErrorCode::Conflict,
                "the drive's latest file list is not saved on Telegram yet; mount the drive and save a snapshot first",
            ));
        }
        // Marked and unregistered under the lifecycle lock, so a Mount that already holds this
        // drive sees `removed` instead of mounting a drive nobody can list or shut down.
        run.removed = true;
        let removed = lock(&self.drives).remove(id);
        if let Err(e) = self.save() {
            run.removed = false;
            if let Some(removed) = removed {
                lock(&self.drives).insert(id.to_owned(), removed);
            }
            return Err(e);
        }
        if let Err(error) = self.forget_password(id) {
            tracing::warn!("drive {id} removed, its saved password was not: {error:?}");
        }
        if let Err(error) = self.forget_recovery(id, false) {
            tracing::warn!("drive {id} removed, its recovery secret was not: {error:?}");
        }
        // the other drives' automatic buffers get this one's part
        drop(run);
        self.resize_buffers().await;
        // Telegram is never touched: only this PC's own copy of the drive goes away.
        let failures = remove_dirs(folders).await;
        if !failures.is_empty() {
            let message = format!(
                "could not delete the local files of the removed drive: {}",
                failures.join("; ")
            );
            tracing::warn!("{message}");
            self.emit(Event::Notice {
                drive: None,
                message,
            });
        }
        Ok(ResponseBody::Ack)
    }

    /// What the confirmation of a deletion has to say. Nothing here goes to Telegram.
    async fn delete_drive_info(&self, id: &str) -> Result<ResponseBody, ErrorBody> {
        let d = self.need_drive(id)?;
        let rec = lock(&d.rec).clone();
        // a volume kept by a refused unmount holds edits that are not sent
        let in_memory = {
            let mut run = d.run.lock().await;
            // a new confirmation is warned again
            run.channel_missing_told = false;
            run.volume.is_some()
        };
        // a setting that cannot be read may well be on: warn
        let synced = match saved_sync_setting(&sync_file(&self.paths.drive_dir(id))) {
            Ok(saved) => saved.is_some_and(|(on, _)| on),
            Err(_) => true,
        };
        let unsent = self.unsent_files(id, in_memory).await?;
        let linked_folders = rec
            .folder_channels
            .iter()
            .filter(|(_, route)| route.channel.id != rec.channel_id)
            .map(|(folder, _)| format!("/{folder}"))
            .collect();
        Ok(ResponseBody::DeleteDriveInfo {
            drive: rec.id,
            synced,
            unsent,
            linked_folders,
        })
    }

    /// Whether some files of a stopped drive are only on this PC. What cannot be read counts.
    async fn unsent_files(&self, id: &str, in_memory: bool) -> Result<bool, ErrorBody> {
        let root = self.paths.volume_dir(id);
        Ok(in_memory
            || tokio::task::spawn_blocking(move || {
                has_unconfirmed_local_data(&root).unwrap_or(true)
            })
            .await
            .map_err(|e| err(ErrorCode::Internal, e.to_string()))?)
    }

    /// The name of another drive that keeps folder files in `channel`, now or before: a route
    /// that was changed leaves what was already sent there.
    fn other_drive_using(&self, id: &str, channel: i64) -> Option<String> {
        lock(&self.drives)
            .iter()
            .filter(|(other, _)| other.as_str() != id)
            .find_map(|(_, other)| {
                let rec = lock(&other.rec);
                let uses = rec
                    .folder_channels
                    .values()
                    .map(|route| route.channel)
                    .chain(rec.known_channels.iter().copied())
                    .any(|used| used.id == channel);
                uses.then(|| rec.name.clone())
            })
    }

    /// Whether another drive keeps folder files in `channel`: by the routes this PC has of it,
    /// and by its latest file list, which is all there is of a drive never mounted here. A drive
    /// whose own channel is gone has no list left to read; one that cannot be read refuses.
    async fn used_by_another(&self, id: &str, channel: i64) -> Result<OtherUse, ErrorBody> {
        if let Some(name) = self.other_drive_using(id, channel) {
            return Ok(OtherUse::Used(name));
        }
        let others: Vec<DriveRecord> = lock(&self.drives)
            .iter()
            .filter(|(other, _)| other.as_str() != id)
            .map(|(_, other)| lock(&other.rec).clone())
            .collect();
        let mut answer = OtherUse::Unused;
        for other in others {
            let theirs = Self::channel_of(&other);
            let storage = TelegramStorage::new(
                self.transport.clone(),
                theirs,
                StorageConfig::default(),
                CancellationToken::new(),
            );
            let latest = SnapshotStore::new(storage, None)
                .latest_unless_newer()
                .await;
            match latest {
                Ok(latest) => {
                    let opened = try_holds_a_catalog(&self.paths.volume_dir(&other.id))
                        .map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
                    // A list posted after the last one this PC restored or published may route
                    // where its record does not.
                    let cursor = self.paths.drive_dir(&other.id).join(BACKUP_CURSOR);
                    let seen = load_snapshot_cursor(&cursor)
                        .ok()
                        .and_then(|cursor| cursor.head_message_id);
                    let newer =
                        (seen.zip(latest.as_ref())).is_some_and(|(seen, (id, _))| *id > seen);
                    let head = latest.as_ref().map(|(_, head)| head);
                    match published_use(head, opened && !newer, channel, &other.name) {
                        used @ OtherUse::Used(_) => return Ok(used),
                        OtherUse::Unknown => answer = OtherUse::Unknown,
                        OtherUse::Unused => {}
                    }
                }
                Err(SnapshotError::Transport(error)) => {
                    let gone = self
                        .channel_gone(theirs, &error)
                        .await
                        .map_err(|e| list_unread(Some(&e)))?;
                    if !gone {
                        return Err(list_unread(Some(&error)));
                    }
                }
                Err(SnapshotError::UnsupportedVersion(_)) => {
                    return Err(err(
                        ErrorCode::Unsupported,
                        format!(
                            "Another drive on this PC, {}, was saved by a newer version of \
                             TeleFS, so it cannot be checked. Nothing was deleted; update TeleFS \
                             on this PC and try again.",
                            other.name
                        ),
                    ));
                }
                Err(error) => {
                    tracing::warn!(
                        "reading the file list of drive {} failed: {error}",
                        other.id
                    );
                    return Err(list_unread(None));
                }
            }
        }
        Ok(answer)
    }

    /// Whether `error` came from a channel that is gone: see [`may_be_gone`].
    async fn channel_gone(&self, channel: ChannelRef, error: &TgError) -> Result<bool, TgError> {
        if !may_be_gone(error) {
            return Ok(false);
        }
        let own = self.transport.owned_channels().await?;
        Ok(own.iter().all(|info| info.channel.id != channel.id))
    }

    /// Delete the drive's own channel; `true` when it was already gone.
    async fn delete_own_channel(&self, channel: ChannelRef) -> Result<bool, TgError> {
        let Err(error) = self.transport.delete_channel(channel).await else {
            return Ok(false);
        };
        if self.channel_gone(channel, &error).await? {
            return Ok(true);
        }
        Err(error)
    }

    /// Delete the drive on Telegram, then everything of it on this PC. There is no undo.
    /// Telegram comes first: if it does not agree, nothing here is touched. The drive's record
    /// goes last, so that trying again finishes a deletion that was cut short. Linked channels
    /// and imported chats are never deleted.
    async fn delete_drive(&self, id: &str, name: &str) -> Result<ResponseBody, ErrorBody> {
        self.require_login()?;
        let d = self.need_drive(id)?;
        let _lifecycle = d.lifecycle.lock().await;
        let run = d.run.lock().await;
        if run.removed {
            return Err(err(ErrorCode::NotFound, "no such drive"));
        }
        self.ensure_available()?;
        if run.active() {
            return Err(err(ErrorCode::Conflict, "unmount the drive first"));
        }
        let rec = lock(&d.rec).clone();
        if name.trim() != rec.name.trim() {
            return Err(err(
                ErrorCode::BadRequest,
                "the typed name is not the drive's name",
            ));
        }
        let folders = local_data_dirs(&self.paths.root().join("drives"), &rec.options, id)
            .map_err(|m| err(ErrorCode::Internal, m))?;
        self.ensure_upgraded(
            id,
            "the drive is not upgraded yet; free disk space and restart TeleFS to delete it",
        )?;
        if let Some(folder) = only_copy_elsewhere(&self.paths.drive_dir(id))
            .map_err(|e| err(ErrorCode::Internal, e.to_string()))?
        {
            return Err(err(
                ErrorCode::Conflict,
                format!(
                    "copy your files with the older TeleFS version, delete this folder, then \
                     delete the drive: {}",
                    folder.display()
                ),
            ));
        }
        let (run, used) = self
            .off_lock(&d, run, self.used_by_another(id, rec.channel_id))
            .await?;
        match used? {
            OtherUse::Used(other) => {
                return Err(err(
                    ErrorCode::Conflict,
                    format!(
                        "another drive keeps folder files in this drive's channel; remove that \
                         drive from this PC first: {other}"
                    ),
                ));
            }
            // Not known is let through: a warning about it belongs here.
            OtherUse::Unknown => {}
            OtherUse::Unused => {}
        }
        let (mut run, deleted) = self
            .off_lock(&d, run, self.delete_own_channel(Self::channel_of(&rec)))
            .await?;
        let already_gone = deleted.map_err(|e| {
            tracing::warn!("deleting the channel of drive {id} failed: {e}");
            let message = match classify(&e) {
                telefs_telegram::error::Action::Flood(_) => {
                    "Telegram is limiting requests right now. Nothing was deleted; try again in a few minutes."
                }
                // the answer may be what was lost: only this PC is sure to be untouched
                _ if matches!(e, TgError::Io(_)) => {
                    "Could not reach Telegram. Nothing on this PC was deleted; try again."
                }
                _ => "Telegram did not delete the drive's channel. Nothing was deleted.",
            };
            err(ErrorCode::Internal, message)
        })?;
        // A channel of another account answers like a deleted one: files that are only here
        // are not dropped before the person has read that.
        if already_gone
            && !run.channel_missing_told
            && self.unsent_files(id, run.volume.is_some()).await?
        {
            run.channel_missing_told = true;
            return Err(err(
                ErrorCode::Conflict,
                "The drive's channel is not in this Telegram account: it was already deleted, or it belongs to another account. Some files are only on this PC. Nothing was deleted; delete again to lose them with this PC's copy.",
            ));
        }
        // The channel is gone: what was still to be sent has nowhere to go.
        run.removed = true;
        if let Some((token, task)) = run.drain.take() {
            token.cancel();
            task.abort();
            let _ = task.await;
        }
        for task in std::mem::take(&mut run.tasks) {
            task.abort();
            let _ = task.await;
        }
        if let Some(cancel) = run.cancel.take() {
            cancel.cancel();
        }
        if let Some(cancel) = run.storage_cancel.take() {
            cancel.cancel();
        }
        let volume = run.volume.take();
        run.storage = None;
        run.sync_send_gate = None;
        run.provisional = None;
        drop(run);
        if let Some(volume) = volume {
            volume.stop_part_uploads(Duration::ZERO).await;
        }
        let failures = remove_dirs(folders).await;
        if !failures.is_empty() {
            // kept in the list, to be deleted again
            d.run.lock().await.removed = false;
            return Err(err(
                ErrorCode::Internal,
                format!(
                    "could not delete the local files of the drive: {}",
                    failures.join("; ")
                ),
            ));
        }
        let removed = lock(&self.drives).remove(id);
        if let Err(e) = self.save() {
            d.run.lock().await.removed = false;
            if let Some(removed) = removed {
                lock(&self.drives).insert(id.to_owned(), removed);
            }
            return Err(e);
        }
        if let Err(error) = self.forget_password(id) {
            tracing::warn!("drive {id} deleted, its saved password was not: {error:?}");
        }
        if let Err(error) = self.forget_recovery(id, false) {
            tracing::warn!("drive {id} deleted, its recovery secret was not: {error:?}");
        }
        self.resize_buffers().await;
        if already_gone {
            // it may be in another account: do not let this pass for a deletion there
            self.emit(Event::Notice {
                drive: None,
                message: "The drive's channel was not in this Telegram account, so only this PC's copy was deleted.".into(),
            });
        }
        Ok(ResponseBody::Ack)
    }

    async fn transfers(&self, only: Option<String>) -> Result<ResponseBody, ErrorBody> {
        let all: Vec<_> = lock(&self.drives)
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let mut out = Vec::new();
        for (id, d) in all {
            if only.as_ref().is_some_and(|o| *o != id) {
                continue;
            }
            if let Some(vol) = d.run.lock().await.volume.clone() {
                let s = off_runtime(move || vol.stats()).await?;
                out.push(DriveTransfers {
                    drive: id,
                    stats: transfer_info(&s),
                });
            }
        }
        if only.is_some() && out.is_empty() {
            return Err(err(ErrorCode::Conflict, "the drive is not mounted"));
        }
        Ok(ResponseBody::Transfers { transfers: out })
    }

    async fn upload_progress(&self, only: Option<String>) -> Result<ResponseBody, ErrorBody> {
        let all: Vec<_> = lock(&self.drives)
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let sampled_at = Instant::now();
        let sampled_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| {
                duration.as_millis().min(i64::MAX as u128) as i64
            });
        let day_start_ms = day_start_ms(sampled_at_ms);
        let mut out = Vec::new();
        for (id, drive) in all {
            if only.as_ref().is_some_and(|selected| *selected != id) {
                continue;
            }
            let volume = drive.run.lock().await.volume.clone();
            let Some(volume) = volume else {
                continue;
            };
            let reader = volume.clone();
            // a transfer that began before midnight keeps what it sent then
            let from_ms = lock(&self.transfers)
                .get(&id)
                .map_or(day_start_ms, |&since| since.min(day_start_ms));
            // what transfer_since answers if the drive still has unsent files
            let kept_since = lock(&self.transfers)
                .get(&id)
                .map_or(sampled_at_ms.saturating_sub(RECENT_FINISHED_MS), |&at| at);
            let grouping = volume.bundle_limit() > 0;
            let (stats, window, confirmed_today) = off_runtime(move || {
                Ok((
                    reader.stats()?,
                    reader.upload_progress_window(
                        from_ms,
                        grouping.then_some(BUNDLE_MAX_FILE),
                        kept_since,
                        sampled_at_ms.saturating_sub(RECENT_FINISHED_MS),
                        ROWS_LISTED,
                    )?,
                    reader.confirmed_since(day_start_ms)?,
                ))
            })
            .await?;
            // the journal counts a part whole when it is sent: only a fallback for the rate
            let current_bytes = volume.uploaded_bytes().unwrap_or_else(|| {
                window
                    .files
                    .iter()
                    .filter(|file| file.state != CoreUploadFileState::Confirmed)
                    .fold(stats.queue.confirmed_bytes, |total, file| {
                        total.saturating_add(file.bytes_sent)
                    })
            });
            let bytes_per_sec = {
                let mut rates = lock(&self.upload_rates);
                let previous = rates.insert(
                    id.clone(),
                    UploadRateBaseline {
                        sampled_at,
                        cumulative_bytes: current_bytes,
                    },
                );
                previous.map_or(0, |previous| {
                    let elapsed = sampled_at.saturating_duration_since(previous.sampled_at);
                    if elapsed.is_zero() || elapsed > Duration::from_secs(300) {
                        0
                    } else {
                        let bytes = current_bytes.saturating_sub(previous.cumulative_bytes);
                        (bytes as f64 / elapsed.as_secs_f64()).min(u64::MAX as f64) as u64
                    }
                })
            };
            let since = transfer_since(
                &mut lock(&self.transfers),
                &id,
                window_has_unsent(&window),
                sampled_at_ms,
            );
            let (mut files, packs, omitted) = drive_rows(window, grouping, sampled_at_ms, since);
            for ((cached_drive, node), file) in lock(&self.cancelled_uploads).iter() {
                if cached_drive == &id && !files.iter().any(|active| active.node == *node) {
                    files.push(file.clone());
                }
            }
            out.push(DriveUploadProgress {
                drive: id,
                stats: transfer_info(&stats),
                files,
                sample: UploadThroughputSample {
                    sampled_at_ms,
                    bytes_per_sec,
                },
                confirmed_today,
                telegram_wait_secs: volume.wait_remaining().map_or(0, |left| {
                    left.as_secs() + u64::from(left.subsec_nanos() > 0)
                }),
                omitted,
                transfer_since_ms: since,
                packs,
            });
        }
        if only.is_some() && out.is_empty() {
            return Err(err(ErrorCode::Conflict, "the drive is not mounted"));
        }
        fit_one_frame(&mut out, sampled_at_ms);
        Ok(ResponseBody::UploadProgress { drives: out })
    }

    /// One page of a package of small files, in the order they were copied.
    async fn upload_pack_files(
        &self,
        drive: String,
        pack: u64,
        offset: u64,
    ) -> Result<ResponseBody, ErrorBody> {
        let (_, volume) = self.volume_of(&drive).await?;
        let day_start_ms = day_start_ms(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |duration| {
                    duration.as_millis().min(i64::MAX as u128) as i64
                }),
        );
        let mut files =
            off_runtime(move || volume.upload_pack_progress(day_start_ms, pack)).await?;
        files.retain(|file| file.size <= BUNDLE_MAX_FILE);
        files.sort_by_key(|file| file.node);
        let total = files.len() as u64;
        let files = files
            .into_iter()
            .skip(usize::try_from(offset).unwrap_or(usize::MAX))
            .take(UPLOAD_PACK_PAGE)
            .map(upload_file_info)
            .collect();
        Ok(ResponseBody::UploadPackFiles {
            pack,
            offset,
            total,
            files,
        })
    }

    async fn resume_upload_pack(
        &self,
        drive: String,
        pack: u64,
    ) -> Result<ResponseBody, ErrorBody> {
        let (_, volume) = self.volume_of(&drive).await?;
        off_runtime(move || volume.resume_upload_pack(pack)).await?;
        Ok(ResponseBody::Ack)
    }

    async fn pause_all_uploads(&self, only: Option<String>) -> Result<ResponseBody, ErrorBody> {
        if let Some(id) = only {
            let (_, volume) = self.volume_of(&id).await?;
            volume.pause_all_uploads().map_err(core_err)?;
            return Ok(ResponseBody::Ack);
        }
        let drives: Vec<_> = lock(&self.drives)
            .iter()
            .map(|(id, drive)| (id.clone(), drive.clone()))
            .collect();
        for (_, drive) in drives {
            if let Some(volume) = drive.run.lock().await.volume.clone() {
                volume.pause_all_uploads().map_err(core_err)?;
            }
        }
        Ok(ResponseBody::Ack)
    }

    async fn resume_all_uploads(&self, only: Option<String>) -> Result<ResponseBody, ErrorBody> {
        let volumes = if let Some(id) = only {
            vec![self.volume_of(&id).await?.1]
        } else {
            let drives: Vec<_> = lock(&self.drives).values().cloned().collect();
            let mut volumes = Vec::new();
            for drive in drives {
                volumes.extend(drive.run.lock().await.volume.clone());
            }
            volumes
        };
        // a drive that refuses does not keep the others paused
        let mut outcome = Ok(ResponseBody::Ack);
        for volume in volumes {
            if let Err(error) = off_runtime(move || volume.resume_all_uploads()).await {
                outcome = Err(error);
            }
        }
        outcome
    }

    async fn cancel_all_uploads(&self, only: Option<String>) -> Result<ResponseBody, ErrorBody> {
        let volumes = if let Some(id) = only {
            vec![self.volume_of(&id).await?.1]
        } else {
            let drives: Vec<_> = lock(&self.drives).values().cloned().collect();
            let mut volumes = Vec::new();
            for drive in drives {
                volumes.extend(drive.run.lock().await.volume.clone());
            }
            volumes
        };
        for volume in volumes {
            off_runtime(move || volume.cancel_all_uploads()).await?;
        }
        Ok(ResponseBody::Ack)
    }

    /// Start uploading a file or folder of this PC straight into a drive. Returns at once.
    async fn import_path(
        &self,
        drive: String,
        source: String,
        dest: String,
        replace: bool,
    ) -> Result<ResponseBody, ErrorBody> {
        let d = self.need_drive(&drive)?;
        // An import belongs to its drive: it is cancelled when the drive stops, and the stop waits
        // for its task. A drive that is not mounted (or already stopping) takes no import.
        let mut run = d.run.lock().await;
        let vol = run
            .volume
            .clone()
            .ok_or_else(|| err(ErrorCode::Conflict, "the drive is not mounted"))?;
        let drive_cancel = run
            .cancel
            .clone()
            .ok_or_else(|| err(ErrorCode::Conflict, "the drive is not mounted"))?;
        let src = PathBuf::from(&source);
        let meta = std::fs::metadata(&src)
            .map_err(|e| err(ErrorCode::NotFound, format!("cannot read the source: {e}")))?;
        let id = self
            .next_import
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let job = Arc::new(ImportJob {
            drive: drive.clone(),
            info: Mutex::new(ImportInfo {
                id,
                state: ImportState::Running,
                files: 0,
                bytes: 0,
                total_bytes: 0,
                message: None,
            }),
            cancel: drive_cancel.child_token(),
        });
        {
            let mut jobs = lock(&self.imports);
            while jobs.len() >= KEPT_IMPORTS {
                let finished = jobs
                    .iter()
                    .find(|(_, j)| lock(&j.info).state != ImportState::Running)
                    .map(|(k, _)| *k);
                match finished {
                    Some(k) => jobs.remove(&k),
                    None => {
                        return Err(err(ErrorCode::Conflict, "too many imports are running"));
                    }
                };
            }
            jobs.insert(id, job.clone());
        }
        let events = self.events.clone();
        let task_job = job.clone();
        let is_dir = meta.is_dir();
        let task = tokio::spawn(async move {
            let job = task_job;
            let total = {
                let src = src.clone();
                tokio::task::spawn_blocking(move || tree_size(&src))
                    .await
                    .unwrap_or(0)
            };
            lock(&job.info).total_bytes = total;
            // progress is reported per file: sum the finished ones
            let finished = Arc::new(Mutex::new(0u64));
            let progress: Arc<dyn Fn(u64, u64) + Send + Sync> = {
                let (job, finished) = (job.clone(), finished.clone());
                Arc::new(move |sent, size| {
                    let mut done = lock(&finished);
                    let mut info = lock(&job.info);
                    if sent >= size {
                        *done += size;
                        info.files += 1;
                        info.bytes = *done;
                    } else {
                        info.bytes = *done + sent;
                    }
                })
            };
            let opts = ImportOptions {
                resume: false,
                pause: Default::default(),
                cancel: job.cancel.clone(),
                replace,
                progress: Some(progress),
            };
            let result = if meta.is_dir() {
                vol.import_dir(&src, &dest, &opts).await
            } else {
                vol.import_file(&src, &dest, &opts).await
            };
            let mut info = lock(&job.info);
            match result {
                Ok(report) => {
                    info.state = ImportState::Done;
                    info.files = report.files;
                    info.bytes = report.bytes;
                }
                Err(CoreError::Cancelled) => {
                    info.state = ImportState::Cancelled;
                    info.message = Some(if is_dir {
                        "cancelled; the files that finished before the cancel stay published".into()
                    } else {
                        "cancelled; nothing of it was published".into()
                    });
                }
                Err(e) => {
                    info.state = ImportState::Failed;
                    info.message = Some(e.to_string());
                    let _ = events.send(Event::Notice {
                        drive: Some(job.drive.clone()),
                        message: format!("import failed: {e}"),
                    });
                }
            }
        });
        // The drive keeps the task, so stopping the drive waits for the import to finish.
        run.tasks.retain(|t| !t.is_finished());
        run.tasks.push(task);
        drop(run);
        let info = lock(&job.info).clone();
        Ok(ResponseBody::Import(info))
    }

    fn import_job(&self, id: u64) -> Result<Arc<ImportJob>, ErrorBody> {
        lock(&self.imports)
            .get(&id)
            .cloned()
            .ok_or_else(|| err(ErrorCode::NotFound, "no such import"))
    }

    /// Stop the imports of a drive that is about to go away.
    fn cancel_imports_of(&self, drive: &str) {
        for job in lock(&self.imports).values().filter(|j| j.drive == drive) {
            job.cancel.cancel();
        }
    }

    /// A folder that is safe to read from and, on a move, to delete from: not a whole disk, not
    /// TeleFS's own data and not one of the drives.
    fn check_watch_folder(&self, path: &str) -> Result<(), ErrorBody> {
        let folder = Path::new(path);
        let refuse = |why: &str| Err(err(ErrorCode::BadRequest, why));
        if !folder.is_absolute() || !folder.is_dir() {
            return refuse("Choose a folder that exists, with its full path.");
        }
        if folder.parent().is_none() {
            return refuse("Choose a folder, not a whole disk.");
        }
        if overlap(folder, self.paths.root()) {
            return refuse("That folder holds TeleFS's own data.");
        }
        let records: Vec<_> = lock(&self.drives)
            .values()
            .map(|d| lock(&d.rec).clone())
            .collect();
        let holds_a_cache = records.iter().any(|rec| {
            custom_cache_base(&rec.options, &rec.id).is_some_and(|base| {
                // the drive's folder, and the ones releases add a suffix to
                overlap(folder, &base)
                    || overlap(
                        folder,
                        &cache_dir_for_drive(&rec.options, self.paths.root(), &rec.id),
                    )
            })
        });
        if holds_a_cache {
            return refuse("That folder holds a drive's cache.");
        }
        let chosen = PathBuf::from(folder.to_string_lossy().to_lowercase());
        let target = real(folder);
        let target = PathBuf::from(target.to_string_lossy().trim_start_matches("\\\\?\\"));
        let on_a_drive = records.iter().any(|rec| {
            let mount = rec.options.mount_point.to_lowercase();
            let mount = mount.trim_end_matches('\\');
            chosen.starts_with(mount) || target.starts_with(mount)
        });
        if on_a_drive {
            return refuse("Choose a folder outside the TeleFS drives.");
        }
        Ok(())
    }

    /// A move deletes what is in a watched folder, so no cache goes into or around one.
    fn check_cache_apart_from_watched(&self, caches: &[&Path]) -> Result<(), ErrorBody> {
        let drives: Vec<String> = lock(&self.drives).keys().cloned().collect();
        let watched = drives
            .iter()
            .filter_map(|id| folder_watch::load(&self.paths.drive_dir(id)))
            .any(|watch| {
                let watch = Path::new(&watch.path);
                caches.iter().any(|cache| overlap(watch, cache))
            });
        if watched {
            return Err(err(
                ErrorCode::Conflict,
                "Choose a cache folder away from the watched folders.",
            ));
        }
        Ok(())
    }

    async fn volume_of(&self, id: &str) -> Result<(Arc<Drive<T>>, Vol<T>), ErrorBody> {
        let d = self.need_drive(id)?;
        let vol = d
            .run
            .lock()
            .await
            .volume
            .clone()
            .ok_or_else(|| err(ErrorCode::Conflict, "the drive is not mounted"))?;
        Ok((d, vol))
    }

    async fn list_unverified(&self, id: &str) -> Result<ResponseBody, ErrorBody> {
        let (_, vol) = self.volume_of(id).await?;
        let ids: HashSet<u64> = vol
            .unverified()
            .map_err(core_err)?
            .into_iter()
            .map(|n| n.id)
            .collect();
        let paths = tokio::task::spawn_blocking(move || paths_of(&vol, &ids))
            .await
            .map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
        Ok(ResponseBody::Unverified { paths })
    }

    /// Stop a mounted drive so that a setting read at mount can change; `true` when the caller
    /// has to mount it again. Refused, with the drive untouched, while uploads live only in RAM.
    async fn stop_for_change(&self, d: &Arc<Drive<T>>) -> Result<bool, ErrorBody> {
        {
            let run = d.run.lock().await;
            if !run.active() {
                return Ok(false);
            }
            if run.ram_buffer
                && let Some(volume) = run.volume.as_ref()
                && !matches!(volume.ram_only_uploads(), Ok((0, _)))
            {
                return Err(err(
                    ErrorCode::Conflict,
                    "Uploads are still running from memory; change this after they finish.",
                ));
            }
        }
        let id = lock(&d.rec).id.clone();
        self.cancel_imports_of(&id);
        let stop = Self::stop_drive(d, self.timings.shutdown_timeout).await;
        self.emit_drive(d).await;
        match stop {
            Stop::InProgress => Err(err(
                ErrorCode::Conflict,
                "the unmount is still in progress (files may be open); unmount again to wait for it",
            )),
            Stop::Blocked(message) => Err(err(ErrorCode::Conflict, message)),
            Stop::Done { .. } => Ok(true),
        }
    }

    /// Change encryption, mounting a running drive again whether or not the change was accepted.
    async fn change_encryption(
        &self,
        id: &str,
        enabled: bool,
        password: &Secret,
        delete_encrypted: bool,
    ) -> Result<ResponseBody, ErrorBody> {
        let d = self.need_drive(id)?;
        // Turning it off may delete files that open without a password, so a removal made on
        // another device is looked for first.
        if removal::removed(&self.paths.drive_dir(id))
            || (!enabled && self.clear_key(&d).await.is_some())
        {
            return Err(err(ErrorCode::Conflict, PASSWORD_REMOVED));
        }
        let mounted = self.stop_for_change(&d).await?;
        let changed = self
            .set_encryption(id, enabled, password, delete_encrypted)
            .await;
        if mounted {
            self.do_mount(&d, true).await?;
        }
        changed?;
        Ok(ResponseBody::Drive(self.info(&d).await))
    }

    async fn set_encryption(
        &self,
        id: &str,
        enabled: bool,
        password: &Secret,
        delete_encrypted: bool,
    ) -> Result<(), ErrorBody> {
        let d = self.need_drive(id)?;
        let _lifecycle = d.lifecycle.lock().await;
        let mut run = d.run.lock().await;
        if run.active() {
            return Err(err(
                ErrorCode::Conflict,
                "unmount the drive before changing encryption",
            ));
        }
        if run.volume.is_some() {
            return Err(err(
                ErrorCode::Conflict,
                "save pending writes to disk before changing encryption",
            ));
        }
        self.ensure_available()?;
        let ks = FileKeyStore(self.paths.drive_dir(id).join("key.bin"));
        if enabled {
            if password.expose().is_empty() {
                return Err(err(ErrorCode::BadRequest, "a password is required"));
            }
            let kdf = self.timings.kdf;
            // Reuse the password-wrapped key published with an encrypted snapshot when this
            // drive was adopted on a new device. Generate a key only for a new volume.
            let key = match ks.load().map_err(core_err)? {
                Some(_) => unlock_key(&ks, password.expose()).map_err(core_err)?,
                None => {
                    let rec = lock(&d.rec).clone();
                    let storage = TelegramStorage::new(
                        self.transport.clone(),
                        Self::channel_of(&rec),
                        StorageConfig::default(),
                        CancellationToken::new(),
                    );
                    let store = SnapshotStore::new(storage, None);
                    let (relocked, latest) = self.off_lock(&d, run, store.latest()).await?;
                    run = relocked;
                    let latest = latest.map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
                    if store.open_key_seen().is_some() {
                        let (relocked, found) = self.off_lock(&d, run, self.clear_key(&d)).await?;
                        run = relocked;
                        if found.is_some() {
                            return Err(err(ErrorCode::Conflict, PASSWORD_REMOVED));
                        }
                    }
                    if let Some((_, head)) = latest.filter(|(_, head)| head.encrypted) {
                        if let Some(hint) = &head.password_hint {
                            keep_hint(&self.paths.drive_dir(id), hint)?;
                        }
                        let blob = head.key_envelope.ok_or_else(|| {
                            err(
                                ErrorCode::Conflict,
                                "the encrypted snapshot has no recoverable master key; use the original device to publish a recovery envelope",
                            )
                        })?;
                        let remote_key = MemoryKeyStore::new();
                        remote_key.save(&blob).map_err(core_err)?;
                        let key = unlock_key(&remote_key, password.expose()).map_err(core_err)?;
                        ks.save(&blob).map_err(core_err)?;
                        key
                    } else {
                        create_key(&ks, password.expose(), kdf).map_err(core_err)?
                    }
                }
            };
            run.key = Some(key);
            self.remember_password(&d, password);
        } else {
            let root = self.paths.volume_dir(id);
            if lock(&d.rec).encrypted_data && has_stored_data(&root).map_err(core_err)? {
                // Volumes read encrypted parts (and snapshots) only with the key: dropping it would
                // make the files written so far unreadable.
                let unknown = !try_holds_a_catalog(&root)
                    .map_err(|e| err(ErrorCode::Internal, e.to_string()))?
                    || has_unconfirmed_local_data(&root).map_err(core_err)?;
                if unknown {
                    return Err(err(
                        ErrorCode::Conflict,
                        "the drive already holds encrypted data that only its key can read; encryption cannot be turned off",
                    ));
                }
                let files = encrypted_files(&root).map_err(core_err)?;
                if !files.is_empty() {
                    if !delete_encrypted {
                        let bytes: u64 = files.iter().map(|(_, len)| len).sum();
                        return Err(err(
                            ErrorCode::Conflict,
                            format!(
                                "Files encrypted with this key: {} ({:.1} MB). Only this key can open them; delete them to turn encryption off.",
                                files.len(),
                                bytes as f64 / 1e6
                            ),
                        ));
                    }
                    delete_encrypted_files(&root).map_err(core_err)?;
                }
            }
            run.key = None;
            // the key file stays, so turning encryption on again still opens old backups
            self.forget_password(id)?;
            // a half opens nothing alone, and still serves while the head keeps its envelope
            self.forget_recovery(id, true)?;
            recovery::forget_copy(&self.paths.drive_dir(id))
                .map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
            lock(&d.rec).encrypted_data = false;
        }
        lock(&d.rec).encrypted = enabled;
        drop(run);
        self.save()?;
        self.emit_drive(&d).await;
        Ok(())
    }

    async fn snapshot_now(&self, id: &str) -> Result<ResponseBody, ErrorBody> {
        self.require_login()?;
        let d = self.need_drive(id)?;
        // No restore or remove may run beside the publication, and an Unmount cannot finish in the
        // middle of it; the drive can still be listed.
        let _lifecycle = d.lifecycle.lock().await;
        let run = d.run.lock().await;
        self.ensure_available()?;
        let ctx = self
            .snap_ctx(&d, &run)
            .ok_or_else(|| err(ErrorCode::Conflict, "the drive is not mounted"))?;
        // taken before `run` is released, so no stop can slip in between
        let _publishing = d.publishing.lock().await;
        drop(run);
        let head = match ctx
            .publish()
            .await
            .map_err(|e| err(ErrorCode::Internal, e))?
        {
            SnapshotPublish::Published(head) => *head,
            SnapshotPublish::Conflict(conflict) => {
                return Err(err(ErrorCode::Conflict, conflict.message()));
            }
            SnapshotPublish::Postponed => {
                return Err(err(ErrorCode::Conflict, BACKUP_POSTPONED));
            }
        };
        self.emit(Event::BackupPublished {
            drive: id.to_owned(),
        });
        let published_at_ms = Ledger::load(&self.ledger_path(id))
            .retained
            .last()
            .map_or(0, |(_, export_ms)| *export_ms);
        Ok(ResponseBody::Snapshot(SnapshotInfo {
            message_id: head.snapshot.msg,
            size: head.snapshot.len,
            published_at_ms,
        }))
    }

    async fn restore_catalog(&self, id: &str) -> Result<ResponseBody, ErrorBody> {
        self.require_login()?;
        let d = self.need_drive(id)?;
        let rec = lock(&d.rec).clone();
        let _lifecycle = d.lifecycle.lock().await;
        let run = d.run.lock().await;
        self.ensure_available()?;
        if run.active() {
            return Err(err(
                ErrorCode::Conflict,
                "unmount the drive before restoring",
            ));
        }
        if run.volume.is_some() {
            return Err(err(
                ErrorCode::Conflict,
                "save pending writes to disk before restoring the catalog",
            ));
        }
        if rec.encrypted && run.key.is_none() {
            return Err(err(ErrorCode::Locked, "unlock the drive first"));
        }
        // a restore would make this release's folder, and the older data would never be copied
        self.ensure_upgraded(
            id,
            "the drive is not upgraded yet: free disk space and restart TeleFS",
        )?;
        let root = self.paths.volume_dir(id);
        if pending_restore_path(&root).exists() {
            return Err(err(
                ErrorCode::Conflict,
                "an interrupted catalog restore must be recovered by restarting the agent",
            ));
        }
        // Never replace a catalog that describes data not yet confirmed remotely.
        if try_holds_a_catalog(&root).map_err(|e| err(ErrorCode::Internal, e.to_string()))? {
            let r2 = root.clone();
            let cfg = volume_config(&rec.options, &root, &rec.id);
            let storage = TelegramStorage::new(
                self.transport.clone(),
                Self::channel_of(&rec),
                StorageConfig::default(),
                CancellationToken::new(),
            );
            let q = tokio::task::spawn_blocking(move || {
                Volume::open(&r2, Arc::new(storage), cfg).and_then(|v| v.stats())
            })
            .await
            .map_err(|e| err(ErrorCode::Internal, e.to_string()))?
            .map_err(core_err)?
            .queue;
            if q.pending_bytes > 0
                || q.failed > 0
                || q.unverified > 0
                || q.staged > 0
                || q.queued > 0
            {
                return Err(err(
                    ErrorCode::Conflict,
                    "the drive has changes that were not uploaded yet; let them finish first",
                ));
            }
        }
        let storage = TelegramStorage::new(
            self.transport.clone(),
            Self::channel_of(&rec),
            StorageConfig::default(),
            CancellationToken::new(),
        );
        let tmp = self.paths.tmp_dir();
        std::fs::create_dir_all(&tmp).map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
        let staged = tmp.join(format!("restore-{id}.db"));
        let _ = std::fs::remove_file(&staged);
        let store = SnapshotStore::new(storage, run.key.clone()).with_trusted_legacy_routing(
            RemoteRouting {
                folder_channels: rec.folder_channels.clone(),
                known_channels: rec.known_channels.clone(),
            },
        );
        let (_run, restored) = self
            .off_lock(&d, run, store.restore_to_with_routing(&staged))
            .await
            .inspect_err(|_| {
                let _ = std::fs::remove_file(&staged);
            })?;
        let (_, routing, restored_head_id) =
            restored.map_err(|e| err(ErrorCode::Internal, e.to_string()))?;

        std::fs::create_dir_all(&root).map_err(|e| {
            err(
                ErrorCode::Internal,
                format!("could not prepare volume directory for restore: {e}"),
            )
        })?;
        let pending_catalog = pending_catalog_path(&root);
        remove_if_present(&pending_catalog).map_err(|e| {
            err(
                ErrorCode::Internal,
                format!("could not clear stale staged catalog: {e}"),
            )
        })?;
        std::fs::copy(&staged, &pending_catalog)
            .and_then(|_| {
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(&pending_catalog)?
                    .sync_all()
            })
            .map_err(|e| {
                err(
                    ErrorCode::Internal,
                    format!("could not persist staged catalog for restore: {e}"),
                )
            })?;
        let snapshot_bytes = std::fs::read(&pending_catalog).map_err(|e| {
            err(
                ErrorCode::Internal,
                format!("could not verify staged catalog for restore: {e}"),
            )
        })?;
        let writable = Self::failing_save();
        // Held until the journal is settled: no route change can be saved in between, to be
        // undone by the rollback below or by the journal. Nothing from here on awaits.
        let persist = lock(&self.persist);
        // The snapshot's channels, and those kept while it downloaded: files sent there already.
        let mut known_channels = routing.known_channels.clone();
        for channel in &lock(&d.rec).known_channels {
            if !rec.known_channels.contains(channel) && !known_channels.contains(channel) {
                known_channels.push(*channel);
            }
        }
        let pending = PendingRestore {
            version: 1,
            head_message_id: Some(restored_head_id),
            catalog_hash: hash_hex(&snapshot_bytes),
            folder_channels: routing.folder_channels.clone(),
            known_channels,
        };
        if let Err(e) = save_pending_restore(&root, &pending) {
            let _ = discard_pending_restore(&root);
            let _ = std::fs::remove_file(&staged);
            return Err(err(
                ErrorCode::Internal,
                format!("could not persist catalog restore journal: {e}"),
            ));
        }

        // Persist the routes from the same snapshot as the staged catalog before exposing the
        // restored catalog to the next mount. The on-disk journal makes this pair recoverable if
        // the process stops before installation completes.
        // Only the routes: other settings may change meanwhile. The record gets them once the
        // catalog is in, so nobody sees them before.
        let set_routes = |current: &mut DriveRecord| {
            current.folder_channels = pending.folder_channels.clone();
            current.known_channels = pending.known_channels.clone();
            Some(())
        };
        // A journal left behind would apply, after a restart, a restore reported as failed.
        // Without a catalog it is what keeps the next mount from starting an empty one.
        let discard_journal = || {
            if try_holds_a_catalog(&root).unwrap_or(false) {
                discard_pending_restore(&root)
            } else {
                Ok(())
            }
        };
        if let Err(e) = writable.and_then(|()| self.save_changed(&persist, &d, set_routes)) {
            if let Err(cleanup) = discard_journal() {
                return Err(err(
                    ErrorCode::Internal,
                    format!(
                        "could not persist routes for catalog restore ({}); could not clear its recovery journal ({cleanup})",
                        e.message
                    ),
                ));
            }
            let _ = std::fs::remove_file(&staged);
            return Err(err(
                ErrorCode::Internal,
                format!(
                    "could not persist routes for catalog restore: {}",
                    e.message
                ),
            ));
        }
        #[cfg(test)]
        if let Some(step) = BEFORE_INSTALL.with(|step| step.borrow_mut().take()) {
            step();
        }
        let installed = install_catalog(&root, &pending_catalog);
        if let Err(e) = installed {
            if let Err(rollback) = self.save_held(&persist) {
                return Err(err(
                    ErrorCode::Internal,
                    format!(
                        "could not install the restored catalog ({e}); could not restore its route record ({})",
                        rollback.message
                    ),
                ));
            }
            if let Err(cleanup) = discard_journal() {
                return Err(err(
                    ErrorCode::Internal,
                    format!(
                        "could not install the restored catalog ({e}); could not clear its recovery journal ({cleanup})"
                    ),
                ));
            }
            let _ = std::fs::remove_file(&staged);
            return Err(err(
                ErrorCode::Internal,
                format!("could not install the restored catalog (the current one is kept): {e}"),
            ));
        }
        set_routes(&mut lock(&d.rec));
        install_routes(&d, None);
        recovery::forget_copy(&self.paths.drive_dir(id))
            .map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
        save_snapshot_cursor(
            &self.paths.drive_dir(id).join(BACKUP_CURSOR),
            &SnapshotCursor {
                head_message_id: Some(restored_head_id),
                catalog_hash: Some(hash_hex(&snapshot_bytes)),
                ..SnapshotCursor::default()
            },
        )
        .map_err(|e| {
            err(
                ErrorCode::Internal,
                format!("could not persist restore cursor: {e}"),
            )
        })?;
        clear_pending_restore(&root).map_err(|e| {
            err(
                ErrorCode::Internal,
                format!("catalog restored, but its recovery journal could not be cleared: {e}"),
            )
        })?;
        drop(persist);
        *lock(&d.restore_error) = None;
        let _ = std::fs::remove_file(&staged);
        let _ = std::fs::remove_dir_all(root.join("cache")); // cache files belonged to the old catalog
        tracing::info!("catalog of drive {id} restored from the remote snapshot");
        Ok(ResponseBody::Ack)
    }
}

/// Paths of the nodes in `ids`, found by walking the tree (rare, user-driven action).
fn paths_of<S: telefs_core::storage::RemoteStorage>(
    vol: &Volume<S>,
    ids: &HashSet<u64>,
) -> Vec<String> {
    fn walk<S: telefs_core::storage::RemoteStorage>(
        vol: &Volume<S>,
        dir: &str,
        ids: &HashSet<u64>,
        out: &mut Vec<String>,
        depth: u32,
    ) {
        if depth > 64 || out.len() >= MAX_LIST {
            return;
        }
        for n in vol.list(dir).unwrap_or_default() {
            let p = format!("{}/{}", dir.trim_end_matches('/'), n.name);
            if ids.contains(&n.id) {
                out.push(p.clone());
            }
            if n.kind == telefs_core::catalog::NodeKind::Dir {
                walk(vol, &p, ids, out, depth + 1);
            }
        }
    }
    let mut out = Vec::new();
    walk(vol, "/", ids, &mut out, 0);
    out
}

/// Telegram clients show a channel as `-100` followed by its raw id; the agent stores and
/// compares the raw id. Accept both forms from a request and refuse anything that cannot be a
/// channel id (zero, small negatives, values that would overflow the conversion).
fn raw_channel_id(id: i64) -> Result<i64, ErrorBody> {
    const BOT_API_CHANNEL_PREFIX: i64 = 1_000_000_000_000;
    let raw = if id > 0 {
        Some(id)
    } else {
        id.checked_neg()
            .and_then(|positive| positive.checked_sub(BOT_API_CHANNEL_PREFIX))
            .filter(|raw| *raw > 0)
    };
    raw.ok_or_else(|| {
        err(
            ErrorCode::BadRequest,
            "that is not a Telegram channel id; use the number or the -100... form",
        )
    })
}

/// A pending removal is the path of an imported view, or this prefix and the node of a mapped
/// folder whose `Telegram` view goes. Paths start with `/`, so the two never meet.
const FOLDER_VIEW: &str = "node:";

fn remove_pending_view<S: telefs_core::storage::RemoteStorage>(
    volume: &Volume<S>,
    view: &str,
) -> telefs_core::error::Result<()> {
    match view
        .strip_prefix(FOLDER_VIEW)
        .and_then(|id| id.parse().ok())
    {
        Some(folder) => volume.remove_readonly_remote_child(folder, "Telegram"),
        None => volume.remove_readonly_remote_tree(view),
    }
}

fn path_for_node<S: telefs_core::storage::RemoteStorage>(
    vol: &Volume<S>,
    id: telefs_core::catalog::NodeId,
) -> Option<String> {
    let node = vol.stat_id(id).ok()?;
    if node.parent != Some(telefs_core::catalog::ROOT_ID)
        || node.kind != telefs_core::catalog::NodeKind::Dir
    {
        return None;
    }
    Some(format!("/{}", node.name))
}

impl<T: Transport, M: Mounter<TelegramStorage<T>>> Handler for Agent<T, M> {
    async fn handle(&self, body: RequestBody) -> Result<ResponseBody, ErrorBody> {
        let _request = self
            .request_gate
            .enter()
            .ok_or_else(|| err(ErrorCode::Conflict, "agent is shutting down"))?;
        use RequestBody::*;
        match body {
            CheckForUpdates => {
                let deadline = std::time::Instant::now() + UPDATE_CHECK_BUDGET;
                let task =
                    tokio::task::spawn_blocking(move || distribution::check_for_updates(deadline));
                let update = tokio::time::timeout(UPDATE_CHECK_BUDGET, task)
                    .await
                    .map_err(|_| {
                        err(
                            ErrorCode::Internal,
                            "Checking for updates took too long. Try again.".to_owned(),
                        )
                    })?
                    .map_err(|error| err(ErrorCode::Internal, error.to_string()))?
                    .map_err(|message| err(ErrorCode::Internal, message))?;
                let info = match update {
                    distribution::UpdateCheck::UpToDate { current_version } => UpdateInfo {
                        current_version,
                        available: None,
                    },
                    distribution::UpdateCheck::Available {
                        current_version,
                        latest_version,
                        release_notes,
                    } => UpdateInfo {
                        current_version,
                        available: Some(AvailableUpdate {
                            version: latest_version,
                            release_notes,
                        }),
                    },
                };
                Ok(ResponseBody::UpdateCheck(info))
            }
            PrepareUpdate { version } => {
                let prepared_version = version.clone();
                let deadline = std::time::Instant::now() + UPDATE_PREPARE_BUDGET;
                let task = tokio::task::spawn_blocking(move || {
                    distribution::prepare_update(&version, deadline)
                });
                // a blocking task cannot be cancelled: it checks the deadline before writing
                let path = tokio::time::timeout(UPDATE_PREPARE_BUDGET, task)
                    .await
                    .map_err(|_| {
                        err(
                            ErrorCode::Internal,
                            "Preparing the update took too long. Try again.".to_owned(),
                        )
                    })?
                    .map_err(|error| err(ErrorCode::Internal, error.to_string()))?
                    .map_err(|message| err(ErrorCode::Internal, message))?;
                Ok(ResponseBody::UpdatePrepared {
                    version: prepared_version,
                    installer_path: path.to_string_lossy().into_owned(),
                })
            }
            Status => {
                let all: Vec<_> = lock(&self.drives).values().cloned().collect();
                let mut mounted = 0;
                for d in &all {
                    if d.run.lock().await.active() {
                        mounted += 1;
                    }
                }
                Ok(ResponseBody::Status(StatusInfo {
                    protocol: PROTOCOL_VERSION,
                    agent_version: agent_version(),
                    uptime_secs: self.started.elapsed().as_secs(),
                    auth: self.auth_info(),
                    drives: all.len() as u32,
                    mounted,
                }))
            }
            ListDrives => {
                let all: Vec<_> = lock(&self.drives).values().cloned().collect();
                let mut out = Vec::new();
                for d in &all {
                    out.push(self.info(d).await);
                }
                Ok(ResponseBody::Drives { drives: out })
            }
            AddDrive(a) => self.add_drive(a).await,
            RemoveDrive { drive } => self.remove_drive(&drive).await,
            DeleteDriveInfo { drive } => self.delete_drive_info(&drive).await,
            DeleteDrive { drive, name } => self.delete_drive(&drive, &name).await,
            Mount { drive } => {
                let d = self.need_drive(&drive)?;
                self.do_mount(&d, false).await?;
                Ok(ResponseBody::Drive(self.info(&d).await))
            }
            Unmount { drive } => {
                let d = self.need_drive(&drive)?;
                self.cancel_imports_of(&drive);
                let stop = Self::stop_drive(&d, self.timings.shutdown_timeout).await;
                self.emit_drive(&d).await;
                match stop {
                    Stop::InProgress => {
                        return Err(err(
                            ErrorCode::Conflict,
                            "the unmount is still in progress (files may be open); unmount again to wait for it",
                        ));
                    }
                    Stop::Blocked(message) => {
                        self.emit(Event::Notice {
                            drive: Some(drive.clone()),
                            message: message.clone(),
                        });
                        return Err(err(ErrorCode::Conflict, message));
                    }
                    Stop::Done { .. } => {}
                }
                Ok(ResponseBody::Drive(self.info(&d).await))
            }
            AuthStatus => Ok(ResponseBody::Auth(self.auth_info())),
            AuthStartQr => {
                self.with_auth_transition(async {
                    let token = CancellationToken::new();
                    let auth = self.auth.clone();
                    let ev = self.events.clone();
                    let task_token = token.clone();
                    let task = tokio::spawn(async move {
                        if let Err(e) = auth.run_qr(&task_token).await
                            && let Some(message) = qr_failure_notice(&e)
                        {
                            let _ = ev.send(Event::Notice {
                                drive: None,
                                message,
                            });
                        }
                    });
                    *lock(&self.qr) = Some(QrRun {
                        cancel: token,
                        task,
                    });
                    Ok(ResponseBody::Auth(self.auth_info()))
                })
                .await
            }
            AuthRequestCode { phone } => {
                self.with_auth_transition(async {
                    self.auth
                        .request_code(phone.expose())
                        .await
                        .map_err(|e| err(ErrorCode::BadRequest, e.to_string()))?;
                    Ok(ResponseBody::Auth(self.auth_info()))
                })
                .await
            }
            AuthSubmitCode { code } => {
                self.with_auth_transition(async {
                    self.auth
                        .submit_code(code.expose())
                        .await
                        .map_err(|e| err(ErrorCode::BadRequest, e.to_string()))?;
                    Ok(ResponseBody::Auth(self.auth_info()))
                })
                .await
            }
            AuthSubmitPassword { password } => {
                self.with_auth_transition(async {
                    self.auth
                        .submit_password(password.expose())
                        .await
                        .map_err(|e| err(ErrorCode::BadRequest, e.to_string()))?;
                    Ok(ResponseBody::Auth(self.auth_info()))
                })
                .await
            }
            AuthCodeInfo => Ok(self.code_delivery().await),
            AuthResendCode => {
                self.with_auth_transition(async {
                    self.auth
                        .resend_code()
                        .await
                        .map_err(|e| err(ErrorCode::BadRequest, e.to_string()))?;
                    Ok(self.code_delivery().await)
                })
                .await
            }
            AuthLoginEmail { email } => {
                self.with_auth_transition(async {
                    self.auth
                        .send_login_email(email.expose())
                        .await
                        .map_err(|e| err(ErrorCode::BadRequest, e.to_string()))?;
                    Ok(self.code_delivery().await)
                })
                .await
            }
            AuthConfirmLoginEmail { code } => {
                self.with_auth_transition(async {
                    self.auth
                        .confirm_login_email(code.expose())
                        .await
                        .map_err(|e| err(ErrorCode::BadRequest, e.to_string()))?;
                    Ok(self.code_delivery().await)
                })
                .await
            }
            AuthLogout => {
                self.cancel_auth_transitions();
                let _auth_reset = AuthCancellationReset {
                    auth_cancellation: &self.auth_cancellation,
                    request_gate: &self.request_gate,
                };
                let _auth_transition = self.lock_auth_transition().await;
                self.stop_qr().await;
                let _ending = self.ending();
                // Fence: a mounted drive would keep uploading with the session being revoked. A
                // drive that cannot stop keeps the session, so nothing is wiped from under it.
                self.stop_all_drives("sign-out").await?;
                let ids: Vec<_> = lock(&self.drives).keys().cloned().collect();
                for id in ids {
                    self.forget_password(&id)?;
                    self.forget_recovery(&id, true)?;
                }
                let outcome = self.auth.logout().await;
                self.signed_out
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                // signed out: nothing is left to check
                self.end_session_check();
                outcome.map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
                Ok(ResponseBody::Auth(self.auth_info()))
            }
            Transfers { drive } => self.transfers(drive).await,
            UploadProgress { drive } => self.upload_progress(drive).await,
            UploadPackFiles {
                drive,
                pack,
                offset,
            } => self.upload_pack_files(drive, pack, offset).await,
            ListUnverified { drive } => self.list_unverified(&drive).await,
            ListTrash { drive } => {
                let (_, vol) = self.volume_of(&drive).await?;
                let entries = trash_listing(vol.trash().map_err(core_err)?);
                Ok(ResponseBody::Trash { entries })
            }
            RestoreTrash { drive, id } => {
                let (_, vol) = self.volume_of(&drive).await?;
                vol.restore(id).map_err(core_err)?;
                Ok(ResponseBody::Ack)
            }
            EmptyTrash { drive } => {
                let (_, vol) = self.volume_of(&drive).await?;
                vol.empty_trash().map_err(core_err)?;
                Ok(ResponseBody::Ack)
            }
            GetVersionSettings { drive } => {
                let (_, vol) = self.volume_of(&drive).await?;
                versions::settings(&vol)
            }
            SetVersionSettings { drive, settings } => {
                let (_, vol) = self.volume_of(&drive).await?;
                versions::set_settings(&vol, settings)
            }
            ListVersions { drive, offset } => {
                let (_, vol) = self.volume_of(&drive).await?;
                versions::list(vol, &self.version_walks, drive, offset).await
            }
            RestoreVersion { drive, id } => {
                let (_, vol) = self.volume_of(&drive).await?;
                versions::restore(&vol, id)
            }
            DeleteVersion { drive, id } => {
                let (_, vol) = self.volume_of(&drive).await?;
                vol.delete_version(id).map_err(core_err)?;
                Ok(ResponseBody::Ack)
            }
            ResolveUnverified { drive, path, keep } => {
                let (_, vol) = self.volume_of(&drive).await?;
                vol.resolve_unverified(&path, keep).map_err(core_err)?;
                Ok(ResponseBody::Ack)
            }
            ClearCache { drive } => {
                let d = self.need_drive(&drive)?;
                let vol = d.run.lock().await.volume.clone().ok_or_else(|| {
                    err(
                        ErrorCode::Conflict,
                        "mount the drive first to clear its cache",
                    )
                })?;
                let freed_bytes = tokio::task::spawn_blocking(move || vol.clear_read_cache())
                    .await
                    .map_err(|e| err(ErrorCode::Internal, e.to_string()))?
                    .map_err(core_err)?;
                Ok(ResponseBody::CacheCleared { freed_bytes })
            }
            SetKeepOffline { drive, path, keep } => {
                let (_, volume) = self.volume_of(&drive).await?;
                let short_bytes = volume.set_keep_offline(&path, keep).map_err(core_err)?;
                let paths = volume.keep_offline_paths().map_err(core_err)?;
                Ok(ResponseBody::KeepOffline {
                    paths,
                    short_bytes,
                    compress: volume.compress_offline().map_err(core_err)?,
                })
            }
            SetWatchFolder { drive, folder } => {
                self.need_drive(&drive)?;
                if let Some(folder) = &folder {
                    self.check_watch_folder(&folder.path)?;
                }
                folder_watch::save(&self.paths.drive_dir(&drive), folder.as_ref())
                    .map_err(|e| err(ErrorCode::Internal, e))?;
                Ok(ResponseBody::WatchFolder { folder })
            }
            GetWatchFolder { drive } => {
                self.need_drive(&drive)?;
                Ok(ResponseBody::WatchFolder {
                    folder: folder_watch::load(&self.paths.drive_dir(&drive)),
                })
            }
            ListKeepOffline { drive } => {
                let (_, volume) = self.volume_of(&drive).await?;
                let paths = volume.keep_offline_paths().map_err(core_err)?;
                Ok(ResponseBody::KeepOffline {
                    paths,
                    short_bytes: 0,
                    compress: volume.compress_offline().map_err(core_err)?,
                })
            }
            SetOfflineCompression { drive, on } => {
                let (_, volume) = self.volume_of(&drive).await?;
                volume.choose_compress_offline(on).map_err(core_err)?;
                // rewriting the copies already here can outlast a request
                let vol = volume.clone();
                tokio::task::spawn_blocking(move || {
                    if let Err(e) = vol.apply_compress_offline() {
                        tracing::warn!("compressing offline copies: {e}");
                    }
                });
                Ok(ResponseBody::KeepOffline {
                    paths: volume.keep_offline_paths().map_err(core_err)?,
                    short_bytes: 0,
                    compress: on,
                })
            }
            GetCacheOptions { drive } => {
                let d = self.need_drive(&drive)?;
                let limit = lock(&d.rec).options.cache_limit;
                let stats = match d.run.lock().await.volume.clone() {
                    Some(v) => Some(v.stats().map_err(core_err)?),
                    None => None,
                };
                Ok(ResponseBody::Cache(CacheInfo {
                    cache_limit: limit,
                    cache_used: stats.as_ref().map_or(0, |s| s.cache.used),
                    dirty_bytes: stats.as_ref().map_or(0, |s| s.cache.dirty_bytes),
                }))
            }
            ImportPath {
                drive,
                source,
                dest,
                replace,
            } => self.import_path(drive, source, dest, replace).await,
            ImportStatus { id } => {
                let job = self.import_job(id)?;
                let info = lock(&job.info).clone();
                Ok(ResponseBody::Import(info))
            }
            CancelImport { id } => {
                self.import_job(id)?.cancel.cancel();
                Ok(ResponseBody::Ack)
            }
            CancelUpload { drive, path } => {
                let (_, volume) = self.volume_of(&drive).await?;
                let cancelled_at_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |duration| {
                        duration.as_millis().min(i64::MAX as u128) as i64
                    });
                let day_start_ms = day_start_ms(cancelled_at_ms);
                let (files, _) = volume.upload_progress(day_start_ms).map_err(core_err)?;
                let before_delete = files.into_iter().find(|file| file.path == path);
                if let Some(file) = before_delete
                    && volume
                        .cancel_upload(&path, file.node, file.publication_id)
                        .map_err(core_err)?
                {
                    let mut file = upload_file_info(file);
                    file.state = UploadFileState::Cancelled;
                    file.finished_at_ms = Some(cancelled_at_ms);
                    lock(&self.cancelled_uploads).insert((drive, file.node), file);
                    Ok(ResponseBody::Ack)
                } else {
                    Err(err(
                        ErrorCode::Conflict,
                        "Only a queued or sending upload can be cancelled.",
                    ))
                }
            }
            CancelUploadExact {
                drive,
                path,
                node,
                publication_id,
            } => {
                let (_, volume) = self.volume_of(&drive).await?;
                let cancelled_at_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |duration| {
                        duration.as_millis().min(i64::MAX as u128) as i64
                    });
                let day_start_ms = day_start_ms(cancelled_at_ms);
                let (files, _) = volume.upload_progress(day_start_ms).map_err(core_err)?;
                let before_delete = files
                    .into_iter()
                    .find(|file| file.node == node && file.publication_id == publication_id);
                if volume
                    .cancel_upload(&path, node, publication_id)
                    .map_err(core_err)?
                {
                    if let Some(file) = before_delete {
                        let mut file = upload_file_info(file);
                        file.state = UploadFileState::Cancelled;
                        file.finished_at_ms = Some(cancelled_at_ms);
                        lock(&self.cancelled_uploads).insert((drive, file.node), file);
                    }
                    Ok(ResponseBody::UploadCancelled {
                        node,
                        publication_id,
                    })
                } else {
                    Err(err(
                        ErrorCode::Conflict,
                        "The selected upload has changed; refresh the upload list before cancelling.",
                    ))
                }
            }
            SetUploadPaused {
                drive,
                path,
                node,
                publication_id,
                paused,
            } => {
                let (_, volume) = self.volume_of(&drive).await?;
                if volume
                    .set_upload_paused(&path, node, publication_id, paused)
                    .map_err(core_err)?
                {
                    Ok(ResponseBody::Ack)
                } else {
                    Err(err(
                        ErrorCode::Conflict,
                        "The selected upload has changed or finished; refresh the upload list.",
                    ))
                }
            }
            PauseAllUploads { drive } => self.pause_all_uploads(drive).await,
            DismissLostFiles { drive } => self.dismiss_lost_files(&drive).await,
            ResumeAllUploads { drive } => self.resume_all_uploads(drive).await,
            ResumeUploadPack { drive, pack } => self.resume_upload_pack(drive, pack).await,
            CancelAllUploads { drive } => self.cancel_all_uploads(drive).await,
            SetCacheOptions { drive, cache_limit } => {
                validate_cache_limit(cache_limit)?;
                let d = self.need_drive(&drive)?;
                lock(&d.rec).options.cache_limit = cache_limit; // takes effect when the drive is mounted next
                self.save()?;
                Ok(ResponseBody::Ack)
            }
            SetStorageOptions {
                drive,
                cache_limit,
                read_cache,
                cache_dir,
                cache_unlimited,
                cache_retention,
                size_bytes,
                preview_limit,
            } => {
                validate_cache_limit(cache_limit)?;
                validate_cache_location(cache_dir.as_deref())?;
                let d = self.need_drive(&drive)?;
                let current = lock(&d.rec).options.clone();
                // a location already in use was accepted by check_watch_folder: only a new one
                // is checked, by the folders this drive would use in it
                if current.cache_dir != cache_dir
                    && let Some(cache) = cache_dir.as_deref()
                {
                    let base = Path::new(cache).join(&drive);
                    let used = telefs_core::upgrade::custom_cache_dir(&base);
                    self.check_cache_apart_from_watched(&[&base, &used])?;
                }
                // read when the drive is mounted; the size alone is applied to the running drive
                let remount = current.cache_limit != cache_limit
                    || current.read_cache != read_cache
                    || current.cache_dir != cache_dir
                    || current.cache_unlimited != cache_unlimited
                    || current.cache_retention != cache_retention
                    || preview_limit.is_some_and(|limit| limit != current.preview_limit);
                let mounted = remount && self.stop_for_change(&d).await?;
                let changed: Result<(), ErrorBody> = async {
                let mut run = d.run.lock().await;
                let old_options = lock(&d.rec).options.clone();
                let location_changed = old_options.cache_dir != cache_dir;
                if location_changed {
                    // the upgrade finds the unconfirmed files through the old location
                    self.ensure_upgraded(
                        &drive,
                        "the drive is not upgraded yet: free disk space and restart TeleFS",
                    )?;
                    let root = self.paths.volume_dir(&drive);
                    let options = old_options.clone();
                    let id = drive.clone();
                    let dirty = tokio::task::spawn_blocking(move || {
                        cache_dirty_bytes(&options, &root, &id)
                    })
                    .await
                    .map_err(|e| err(ErrorCode::Internal, e.to_string()))?
                    .map_err(core_err)?;
                    if dirty > 0 {
                        return Err(err(
                            ErrorCode::Conflict,
                            "The cache has unconfirmed data. Let uploads finish before changing its location.",
                        ));
                    }
                }
                {
                    let mut rec = lock(&d.rec);
                    rec.options.cache_limit = cache_limit;
                    rec.options.read_cache = read_cache;
                    rec.options.cache_dir = cache_dir;
                    rec.options.cache_unlimited = cache_unlimited;
                    rec.options.cache_retention = cache_retention;
                    if let Some(size) = size_bytes {
                        rec.options.size_bytes = size;
                        if let Some(mount) = run.mount.as_mut() {
                            mount.set_capacity(size);
                        }
                    }
                    if let Some(limit) = preview_limit {
                        rec.options.preview_limit = limit;
                    }
                }
                if let Err(error) = self.save() {
                    lock(&d.rec).options = old_options;
                    return Err(error);
                }
                Ok::<(), ErrorBody>(())
                }
                .await;
                if mounted {
                    self.do_mount(&d, true).await?;
                }
                changed.map(|()| ResponseBody::Ack)
            }
            SetDriveWriteBuffer {
                drive,
                write_buffer_mb,
            } => {
                let cap = telefs_ipc::write_buffer::machine_cap_mb();
                if write_buffer_mb.is_some_and(|mb| mb > cap) {
                    return Err(err(
                        ErrorCode::BadRequest,
                        format!("RAM write buffer cannot be above {cap} MB: this PC's memory."),
                    ));
                }
                let d = self.need_drive(&drive)?;
                {
                    let _run = d.run.lock().await;
                    let old = std::mem::replace(
                        &mut lock(&d.rec).options.write_buffer_mb,
                        write_buffer_mb,
                    );
                    if let Err(error) = self.save() {
                        lock(&d.rec).options.write_buffer_mb = old;
                        return Err(error);
                    }
                }
                self.resize_buffers().await;
                Ok(ResponseBody::Ack)
            }
            GetProxy => Ok(ResponseBody::Proxy {
                proxy: self.proxy.info(),
            }),
            SetProxy { proxy } => {
                self.proxy.set(proxy)?;
                Ok(ResponseBody::Ack)
            }
            TestProxy { proxy } => Ok(ResponseBody::ProxyChecked {
                result: self.proxy.test(proxy).await?,
            }),
            CheckTelegram => Ok(ResponseBody::TelegramReach {
                unreachable: self.proxy.telegram_unreachable().await,
            }),
            GetSpeedLimits => Ok(ResponseBody::SpeedLimits {
                limits: self.speed.get(),
            }),
            SetSpeedLimits { limits } => {
                limits
                    .validate()
                    .map_err(|e| err(ErrorCode::BadRequest, e))?;
                self.speed.set(limits).map_err(|e| {
                    err(
                        ErrorCode::Internal,
                        format!("could not save the speed limits: {e}"),
                    )
                })?;
                Ok(ResponseBody::Ack)
            }
            SetWriteMode {
                mode,
                buffer_limit_mb,
                ..
            } => {
                let cap = telefs_ipc::write_buffer::machine_cap_mb();
                if !(MIN_WRITE_BUFFER_MB..=MAX_WRITE_BUFFER_MB).contains(&buffer_limit_mb) {
                    return Err(err(
                        ErrorCode::BadRequest,
                        format!(
                            "RAM write buffer must be between {MIN_WRITE_BUFFER_MB} and {MAX_WRITE_BUFFER_MB} MB."
                        ),
                    ));
                }
                if buffer_limit_mb > cap {
                    return Err(err(
                        ErrorCode::BadRequest,
                        format!("RAM write buffer cannot be above {cap} MB: this PC's memory."),
                    ));
                }
                let old_mode = lock(&self.write_settings).mode;
                store_write_mode(&self.write_settings, &self.drives, mode, buffer_limit_mb);
                self.resize_buffers().await;
                if old_mode != mode {
                    let drives: Vec<_> = lock(&self.drives).values().cloned().collect();
                    for d in drives {
                        let outcome = match self.stop_for_change(&d).await {
                            Ok(true) => self.do_mount(&d, true).await,
                            other => other.map(|_| ()),
                        };
                        // the setting is saved: a drive that could not restart takes it later
                        if let Err(error) = outcome {
                            let drive = Some(lock(&d.rec).id.clone());
                            self.emit(Event::Notice {
                                drive,
                                message: error.message,
                            });
                        }
                    }
                }
                Ok(ResponseBody::Ack)
            }
            SetEncryption {
                drive,
                enabled,
                password,
                hint,
            } => {
                // refused before anything is unmounted or changed
                let chosen = checked_hint(hint.as_ref(), &[&password])?;
                let answer = self
                    .change_encryption(&drive, enabled, &password, false)
                    .await?;
                if !enabled || chosen.is_empty() {
                    return Ok(answer);
                }
                let d = self.need_drive(&drive)?;
                keep_hint(&self.paths.drive_dir(&drive), &chosen)?;
                self.emit_drive(&d).await;
                Ok(ResponseBody::Drive(self.info(&d).await))
            }
            RemoveEncryptedFiles { drive } => {
                self.change_encryption(&drive, false, &Secret::default(), true)
                    .await
            }
            ChangePassword {
                drive,
                old,
                new,
                hint,
            } => {
                let d = self.need_drive(&drive)?;
                if removal::removed(&self.paths.drive_dir(&drive)) {
                    return Err(err(ErrorCode::Conflict, NO_PASSWORD));
                }
                // the old one too: a backup may still carry the key it opens
                let chosen = checked_hint(hint.as_ref(), &[&new, &old])?;
                let run = d.run.lock().await;
                let ks = FileKeyStore(self.paths.drive_dir(&drive).join("key.bin"));
                change_password(&ks, old.expose(), new.expose(), self.timings.kdf)
                    .map_err(core_err)?;
                self.remember_password(&d, &new);
                keep_hint(&self.paths.drive_dir(&drive), &chosen)?;
                drop(run);
                self.emit_drive(&d).await;
                Ok(ResponseBody::Ack)
            }
            SetRememberPassword { drive, remember } => {
                let d = self.need_drive(&drive)?;
                {
                    // held so that no unlock saves a password while it is being forgotten
                    let _run = d.run.lock().await;
                    // deleted first: a failure leaves the preference on, to be turned off again
                    if !remember {
                        self.forget_password(&drive)?;
                    }
                    let old =
                        std::mem::replace(&mut lock(&d.rec).options.remember_password, remember);
                    if let Err(error) = self.save() {
                        lock(&d.rec).options.remember_password = old;
                        return Err(error);
                    }
                }
                self.emit_drive(&d).await;
                Ok(ResponseBody::Ack)
            }
            UnlockDrive { drive, password } => {
                let d = self.need_drive(&drive)?;
                let mut run = d.run.lock().await;
                if !lock(&d.rec).encrypted {
                    return Err(err(ErrorCode::Conflict, "the drive is not encrypted"));
                }
                let ks = FileKeyStore(self.paths.drive_dir(&drive).join("key.bin"));
                match unlock_key(&ks, password.expose()) {
                    Ok(key) => {
                        run.key = Some(key);
                        if !removal::removed(&self.paths.drive_dir(&drive)) {
                            self.remember_password(&d, &password);
                        }
                        drop(run);
                    }
                    // A drive whose password was removed opens whatever was typed.
                    Err(error) => {
                        drop(run);
                        let Some(key) = self.clear_key(&d).await else {
                            return Err(core_err(error));
                        };
                        d.run.lock().await.key = Some(key);
                    }
                }
                self.emit_drive(&d).await;
                Ok(ResponseBody::Drive(self.info(&d).await))
            }
            RemovePassword { drive, password } => self.remove_password(&drive, &password).await,
            GetRecovery { drive } => self.recovery_info(&drive).await,
            ConfirmRecoveryKey { drive } => self.confirm_recovery_key(&drive),
            RecoveryHeld { drive } => self.recovery_held(&drive),
            SetRecovery {
                drive,
                password,
                change,
            } => self.set_recovery(&drive, &password, change).await,
            RecoverDrive { drive, key, new } => {
                self.recover_drive(&drive, key.as_ref(), &new).await
            }
            SnapshotNow { drive } => self.snapshot_now(&drive).await,
            RestoreCatalog { drive } => self.restore_catalog(&drive).await,
            ListAvailableChats => self.list_available_chats().await,
            ImportChat { chat_id, options } => self.import_chat(chat_id, options).await,
            RemoveImportedChat { chat_id } => self.remove_imported_chat(chat_id).await,
            ListImportedChats => Ok(self.list_imported_chats()),
            ListImportedChatDocuments { chat_id } => {
                self.list_imported_chat_documents(chat_id).await
            }
            ForgetSyncDevice { drive, device } => {
                let (_, volume) = self.volume_of(&drive).await?;
                volume.sync_forget_device(&device).map_err(core_err)?;
                Ok(ResponseBody::Ack)
            }
            SetDriveSync { drive, enabled } => self.set_drive_sync(&drive, enabled).await,
            RenameDrive { drive, name } => self.rename_drive(&drive, &name).await,
            SetSnapshotInterval {
                drive,
                interval_secs,
                daily_at,
            } => {
                self.set_snapshot_interval(&drive, interval_secs, daily_at)
                    .await
            }
            SetFolderChannel {
                drive,
                folder,
                chat_id,
            } => self.set_folder_channel(&drive, &folder, chat_id).await,
            ListFolderChannels { drive } => self.list_folder_channels(&drive).await,
            body @ Diagnostics { .. } => Ok(ResponseBody::Logs {
                lines: logging::diagnostics(&self.paths.logs_dir(), &body),
            }),
            Subscribe => Ok(ResponseBody::Subscribed), // answered by the server loop itself
            Shutdown => {
                self.prepare_shutdown().await?;
                Ok(ResponseBody::Ack)
            }
        }
    }

    fn shutdown_prepared(&self) {
        self.shutting_down.cancel();
    }

    fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }
}

/// The notice for a QR sign-in that ended with an error. A run stopped on purpose (the user
/// switched to the phone number, or signed in another way) is not a failure.
fn qr_failure_notice(e: &telefs_telegram::auth::AuthError) -> Option<String> {
    match e {
        telefs_telegram::auth::AuthError::Cancelled => None,
        e => Some(format!("QR login: {e}")),
    }
}

mod shared_channel;
#[cfg(test)]
mod tests;
