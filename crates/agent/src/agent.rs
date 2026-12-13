//! The agent proper: drive registry, mounting, background work and the IPC handler.
//!
//! No lock is held across an `.await` except a drive's own `run` mutex (operations on ONE drive
//! are serialised on purpose); the drive map is a plain mutex only held for short lookups.

use crate::config::Paths;
use crate::drive::{
    DriveRecord, FileKeyStore, load_drives, new_drive_id, save_drives, volume_config,
};
use crate::logging;
use crate::mounter::{MountHandle, Mounter};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use telefs_core::crypto::{
    KdfParams, KeyStore, MasterKey, change_password, create_key, unlock_key,
};
use telefs_core::error::{CoreError, ErrorKind};
use telefs_core::volume::{Volume, VolumeConfig, VolumeStats};
use telefs_ipc::conn::Handler;
use telefs_ipc::protocol::*;
use telefs_telegram::auth::{Auth, AuthState};
use telefs_telegram::channel::ChannelManager;
use telefs_telegram::secrets::{ApiCreds, SecretStore};
use telefs_telegram::snapshot::{
    MAX_ROUTING_ENTRIES, RemoteRouting, SnapshotError, SnapshotStore, catalog_bytes,
};
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use telefs_telegram::transport::{ChannelRef, ChannelRoute, DialogKind, Transport};
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

type Vol<T> = Volume<TelegramStorage<T>>;

struct SnapshotControl {
    interval: watch::Receiver<Duration>,
    routing: Arc<Mutex<RemoteRouting>>,
    publication: Arc<tokio::sync::Mutex<()>>,
}

#[derive(Serialize, Deserialize)]
struct ImportedChatsFile {
    version: u32,
    chats: Vec<ImportedChatInfo>,
}

fn load_imported_chats(path: &Path) -> Result<BTreeMap<i64, ImportedChatInfo>, String> {
    match std::fs::read(path) {
        Ok(bytes) => {
            let file: ImportedChatsFile =
                serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            if file.version != 1 {
                return Err(format!(
                    "imported chats have unsupported version {}",
                    file.version
                ));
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
    let bytes = serde_json::to_vec(&ImportedChatsFile {
        version: 1,
        chats: chats.to_vec(),
    })
    .map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

#[derive(Debug, Clone)]
pub struct Timings {
    /// How often the upload / deletion loop wakes up.
    pub tick: Duration,
    pub snapshot_every: Duration,
    pub purge_every: Duration,
    /// Total time `shutdown` may spend flushing and unmounting.
    pub shutdown_timeout: Duration,
    pub kdf: KdfParams,
}

impl Default for Timings {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(5),
            snapshot_every: Duration::from_secs(DEFAULT_SNAPSHOT_INTERVAL_SECS),
            purge_every: Duration::from_secs(3600),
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

struct Running<T: Transport> {
    volume: Option<Vol<T>>,
    storage: Option<TelegramStorage<T>>,
    mount: Option<Box<dyn MountHandle>>,
    key: Option<MasterKey>,
    cancel: Option<CancellationToken>,
    /// Given to the storage; fired only after the final flush (cancelling it earlier would refuse the flush).
    storage_cancel: Option<CancellationToken>,
    tasks: Vec<JoinHandle<()>>,
    last_error: Option<String>,
}

struct Drive<T: Transport> {
    rec: Mutex<DriveRecord>,
    routing: Arc<Mutex<RemoteRouting>>,
    run: tokio::sync::Mutex<Running<T>>,
    snap: Arc<tokio::sync::Mutex<()>>,
    snapshot_interval: watch::Sender<Duration>,
}

pub struct Agent<T: Transport, M: Mounter<TelegramStorage<T>>> {
    transport: Arc<T>,
    auth: Arc<Auth<T>>,
    mounter: Arc<M>,
    paths: Paths,
    timings: Timings,
    events: broadcast::Sender<Event>,
    drives: Mutex<BTreeMap<String, Arc<Drive<T>>>>,
    imported_chats: Mutex<BTreeMap<i64, ImportedChatInfo>>,
    /// Serialize writes that share registry files and temporary paths.
    persist: Mutex<()>,
    started: Instant,
    shutting_down: CancellationToken,
    qr: Mutex<Option<CancellationToken>>,
}

fn lock<X>(m: &Mutex<X>) -> std::sync::MutexGuard<'_, X> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn err(code: ErrorCode, m: impl Into<String>) -> ErrorBody {
    ErrorBody::new(code, m)
}

fn core_err(e: CoreError) -> ErrorBody {
    let code = match e.kind() {
        ErrorKind::NotFound => ErrorCode::NotFound,
        ErrorKind::AlreadyExists | ErrorKind::NotEmpty => ErrorCode::Conflict,
        ErrorKind::BadPassword | ErrorKind::KeyUnavailable => ErrorCode::Locked,
        ErrorKind::InvalidName => ErrorCode::BadRequest,
        ErrorKind::TooLarge => ErrorCode::TooLarge,
        _ => ErrorCode::Internal,
    };
    err(code, e.to_string())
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

fn transfer_info(s: &VolumeStats) -> TransferInfo {
    TransferInfo {
        staged: s.queue.staged,
        queued: s.queue.queued,
        uploading: s.queue.uploading,
        failed: s.queue.failed,
        unverified: s.queue.unverified,
        pending_bytes: s.queue.pending_bytes,
        failed_bytes: s.queue.failed_bytes,
        confirmed_bytes: s.queue.confirmed_bytes,
        retries: s.queue.retries,
        obsolete_parts: s.queue.obsolete_parts,
        cache_used: s.cache.used,
        cache_limit: s.cache.limit,
        cache_dirty_bytes: s.cache.dirty_bytes,
    }
}

impl<T: Transport> Running<T> {
    fn empty() -> Self {
        Self {
            volume: None,
            storage: None,
            mount: None,
            key: None,
            cancel: None,
            storage_cancel: None,
            tasks: Vec::new(),
            last_error: None,
        }
    }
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
            secrets,
            telefs_telegram::auth::system_clock(),
        ));
        let mut map = BTreeMap::new();
        for rec in load_drives(&paths.drives_file())? {
            let locked_key = None;
            let (snapshot_interval, _) =
                watch::channel(Duration::from_secs(rec.snapshot_interval_secs));
            let routing = RemoteRouting {
                folder_channels: rec.folder_channels.clone(),
                known_channels: rec.known_channels.clone(),
            };
            map.insert(
                rec.id.clone(),
                Arc::new(Drive {
                    rec: Mutex::new(rec),
                    routing: Arc::new(Mutex::new(routing)),
                    run: tokio::sync::Mutex::new(Running {
                        key: locked_key,
                        ..Running::empty()
                    }),
                    snap: Arc::new(tokio::sync::Mutex::new(())),
                    snapshot_interval,
                }),
            );
        }
        let imported_chats = load_imported_chats(&paths.imported_chats_file())?;
        let agent = Arc::new(Self {
            transport,
            auth,
            mounter: Arc::new(mounter),
            paths,
            timings,
            events,
            drives: Mutex::new(map),
            imported_chats: Mutex::new(imported_chats),
            persist: Mutex::new(()),
            started: Instant::now(),
            shutting_down: CancellationToken::new(),
            qr: Mutex::new(None),
        });
        // Forward login state changes to subscribers.
        let mut rx = agent.auth.subscribe();
        let ev = agent.events.clone();
        let stop = agent.shutting_down.clone();
        let weak = Arc::downgrade(&agent);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = stop.cancelled() => return,
                    r = rx.changed() => if r.is_err() { return },
                }
                if matches!(&*rx.borrow(), AuthState::LoggedOut)
                    && let Some(agent) = weak.upgrade()
                    && let Err(error) = agent.clear_imported_chats()
                {
                    tracing::error!(
                        "could not clear chat imports after logout: {}",
                        error.message
                    );
                }
                let _ = ev.send(Event::Auth(map_auth(&rx.borrow())));
            }
        });
        Ok(agent)
    }

    /// Fired when a `Shutdown` request arrives; the process should then call [`Agent::shutdown`].
    pub fn shutdown_requested(&self) -> CancellationToken {
        self.shutting_down.clone()
    }

    /// Check the stored session and mount every auto-mount drive that needs no password.
    pub async fn start(self: &Arc<Self>) {
        if let Err(e) = self.auth.check().await {
            tracing::warn!("session check failed: {e}");
        }
        let ids: Vec<String> = lock(&self.drives).keys().cloned().collect();
        for id in ids {
            let Some(d) = self.drive(&id) else { continue };
            let (auto, enc) = {
                let r = lock(&d.rec);
                (r.options.auto_mount, r.encrypted)
            };
            if auto && !enc && self.auth.state() == AuthState::LoggedIn {
                if let Err(e) = self.do_mount(&d).await {
                    tracing::warn!("auto-mount of {id} failed: {}", e.message);
                    d.run.lock().await.last_error = Some(e.message);
                }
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

    fn save(&self) -> Result<(), ErrorBody> {
        let _persist = lock(&self.persist);
        let recs: Vec<DriveRecord> = lock(&self.drives)
            .values()
            .map(|d| lock(&d.rec).clone())
            .collect();
        save_drives(&self.paths.drives_file(), &recs).map_err(|e| err(ErrorCode::Internal, e))
    }

    fn clear_imported_chats(&self) -> Result<(), ErrorBody> {
        let _persist = lock(&self.persist);
        lock(&self.imported_chats).clear();
        match std::fs::remove_file(self.paths.imported_chats_file()) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(err(
                ErrorCode::Internal,
                format!("could not clear imported chat state: {error}"),
            )),
        }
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

    async fn import_chat(&self, chat_id: i64) -> Result<ResponseBody, ErrorBody> {
        self.require_login()?;
        if let Some(chat) = lock(&self.imported_chats).get(&chat_id).cloned() {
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
        let _persist = lock(&self.persist);
        self.require_login()?;
        let imported = ImportedChatInfo {
            id: chat.id,
            title: chat.title,
            kind: match chat.kind {
                telefs_telegram::transport::DialogKind::SavedMessages => ChatKind::SavedMessages,
                telefs_telegram::transport::DialogKind::Group => ChatKind::Group,
                telefs_telegram::transport::DialogKind::Channel => ChatKind::Channel,
            },
        };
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
        Ok(ResponseBody::ImportedChat(imported))
    }

    fn list_imported_chats(&self) -> ResponseBody {
        ResponseBody::ImportedChats {
            drives: lock(&self.imported_chats).values().cloned().collect(),
        }
    }

    async fn list_imported_chat_documents(&self, chat_id: i64) -> Result<ResponseBody, ErrorBody> {
        self.require_login()?;
        if !lock(&self.imported_chats).contains_key(&chat_id) {
            return Err(err(
                ErrorCode::NotFound,
                "import the chat before listing its documents",
            ));
        }
        let documents = self
            .transport
            .list_documents(chat_id, 2000)
            .await
            .map_err(|e| err(ErrorCode::Internal, e.to_string()))?
            .into_iter()
            .map(|document| ChatDocumentInfo {
                message_id: document.message_id,
                name: document.name,
                size: document.size,
            })
            .collect();
        Ok(ResponseBody::ChatDocuments { documents })
    }

    async fn set_snapshot_interval(
        &self,
        id: &str,
        interval_secs: u64,
    ) -> Result<ResponseBody, ErrorBody> {
        if !(MIN_SNAPSHOT_INTERVAL_SECS..=MAX_SNAPSHOT_INTERVAL_SECS).contains(&interval_secs) {
            return Err(err(
                ErrorCode::BadRequest,
                "snapshot interval is outside allowed bounds",
            ));
        }
        let d = self.need_drive(id)?;
        let previous = {
            let mut rec = lock(&d.rec);
            let previous = rec.snapshot_interval_secs;
            rec.snapshot_interval_secs = interval_secs;
            previous
        };
        if let Err(e) = self.save() {
            lock(&d.rec).snapshot_interval_secs = previous;
            return Err(e);
        }
        d.snapshot_interval
            .send_replace(Duration::from_secs(interval_secs));
        let info = self.info(&d).await;
        self.emit(Event::Drive(info.clone()));
        Ok(ResponseBody::Drive(info))
    }

    async fn list_folder_channels(&self, id: &str) -> Result<ResponseBody, ErrorBody> {
        let drive = self.need_drive(id)?;
        let rec = lock(&drive.rec);
        let mappings = rec
            .folder_channels
            .iter()
            .map(|(folder, route)| FolderChannelInfo {
                folder: format!("/{folder}"),
                chat_id: route.dialog_id,
                channel_id: route.channel.id,
            })
            .collect();
        Ok(ResponseBody::FolderChannels {
            drive: rec.id.clone(),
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
        RequestBody::SetFolderChannel {
            drive: id.to_owned(),
            folder: folder.to_owned(),
            chat_id,
        }
        .validate()
        .map_err(|message| err(ErrorCode::BadRequest, message))?;
        let drive = self.need_drive(id)?;
        let name = folder
            .strip_prefix('/')
            .expect("validated folder starts with a slash");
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
            })
        } else {
            None
        };

        let previous = {
            let mut rec = lock(&drive.rec);
            let key = telefs_core::path::name_key(name);
            let folder_exists = rec
                .folder_channels
                .keys()
                .any(|existing| telefs_core::path::name_key(existing) == key);
            if selected.is_some()
                && !folder_exists
                && rec.folder_channels.len() >= MAX_ROUTING_ENTRIES
            {
                return Err(err(
                    ErrorCode::TooLarge,
                    format!("a drive supports at most {MAX_ROUTING_ENTRIES} folder routes"),
                ));
            }
            if selected.is_some_and(|route| !rec.known_channels.contains(&route.channel))
                && rec.known_channels.len() >= MAX_ROUTING_ENTRIES
            {
                return Err(err(
                    ErrorCode::TooLarge,
                    format!(
                        "a drive can retain at most {MAX_ROUTING_ENTRIES} Telegram channels in its route history"
                    ),
                ));
            }
            let previous = (rec.folder_channels.clone(), rec.known_channels.clone());
            rec.folder_channels
                .retain(|existing, _| telefs_core::path::name_key(existing) != key);
            if let Some(route) = selected {
                rec.folder_channels.insert(name.to_owned(), route);
                if !rec.known_channels.contains(&route.channel) {
                    rec.known_channels.push(route.channel);
                }
            }
            previous
        };
        if let Err(error) = self.save() {
            let mut rec = lock(&drive.rec);
            rec.folder_channels = previous.0;
            rec.known_channels = previous.1;
            return Err(error);
        }

        let routing = {
            let rec = lock(&drive.rec);
            RemoteRouting {
                folder_channels: rec.folder_channels.clone(),
                known_channels: rec.known_channels.clone(),
            }
        };
        *lock(&drive.routing) = routing.clone();
        if let Some(storage) = drive.run.lock().await.storage.clone() {
            storage.configure_routes(&routing.folder_channels, &routing.known_channels);
        }
        self.list_folder_channels(id).await
    }

    fn emit(&self, e: Event) {
        let _ = self.events.send(e);
    }

    async fn info(&self, d: &Drive<T>) -> DriveInfo {
        let rec = lock(&d.rec).clone();
        let run = d.run.lock().await;
        let state = if run.mount.is_some() {
            DriveState::Mounted
        } else if rec.encrypted && run.key.is_none() {
            DriveState::Locked
        } else if run.last_error.is_some() {
            DriveState::Error
        } else {
            DriveState::Stopped
        };
        DriveInfo {
            id: rec.id,
            name: rec.name,
            state,
            options: rec.options,
            encrypted: rec.encrypted,
            snapshot_interval_secs: rec.snapshot_interval_secs,
            mounted_at: run.mount.as_ref().map(|m| m.mount_point()),
            last_error: run.last_error.clone(),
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

    // ----- mounting -----

    async fn do_mount(&self, d: &Arc<Drive<T>>) -> Result<(), ErrorBody> {
        self.require_login()?;
        let mut rec = lock(&d.rec).clone();
        let mut run = d.run.lock().await;
        if run.mount.is_some() {
            return Ok(());
        }
        if rec.encrypted && run.key.is_none() {
            return Err(err(
                ErrorCode::Locked,
                "unlock the drive with its password first",
            ));
        }
        let cancel = CancellationToken::new();
        let storage_cancel = CancellationToken::new();
        let storage = TelegramStorage::new(
            self.transport.clone(),
            Self::channel_of(&rec),
            StorageConfig::default(),
            storage_cancel.clone(),
        );
        storage.configure_routes(&rec.folder_channels, &rec.known_channels);
        let _ = storage.detect_premium().await; // best effort: only raises the size limit
        let cfg = volume_config(rec.options.cache_limit);
        let root = self.paths.drive_dir(&rec.id).join("vol");
        if !root.join("catalog.db").exists() {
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
            match SnapshotStore::new(storage.clone(), run.key.clone())
                .restore_to_with_routing(&staged)
                .await
            {
                Ok((_, routing)) => {
                    if routing != RemoteRouting::default() {
                        let previous = rec.clone();
                        rec.folder_channels = routing.folder_channels.clone();
                        rec.known_channels = routing.known_channels.clone();
                        *lock(&d.rec) = rec.clone();
                        if let Err(error) = self.save() {
                            *lock(&d.rec) = previous.clone();
                            return Err(error);
                        }
                        *lock(&d.routing) = routing.clone();
                        storage.configure_routes(&routing.folder_channels, &routing.known_channels);
                    }
                    std::fs::create_dir_all(&root)
                        .and_then(|()| install_catalog(&root, &staged))
                        .map_err(|e| {
                            err(
                                ErrorCode::Internal,
                                format!("could not install the remote catalog: {e}"),
                            )
                        })?;
                }
                Err(SnapshotError::NoSnapshot) => {}
                Err(e) => return Err(err(ErrorCode::Internal, e.to_string())),
            }
            let _ = std::fs::remove_file(staged);
        }
        let key = run.key.clone();
        let st = storage.clone();
        let volume = tokio::task::spawn_blocking(move || match &key {
            Some(k) => Volume::open_encrypted(&root, Arc::new(st), cfg, k),
            None => Volume::open(&root, Arc::new(st), cfg),
        })
        .await
        .map_err(|e| err(ErrorCode::Internal, e.to_string()))?
        .map_err(core_err)?;
        let mounter = self.mounter.clone();
        let (vol2, opts) = (volume.clone(), rec.options.clone());
        let mount = tokio::task::spawn_blocking(move || mounter.mount(vol2, &opts))
            .await
            .map_err(|e| err(ErrorCode::Internal, e.to_string()))?
            .map_err(|e| err(ErrorCode::Internal, format!("mount failed: {e}")))?;
        let tasks = self.spawn_background(
            &rec.id,
            volume.clone(),
            storage.clone(),
            run.key.clone(),
            cancel.clone(),
            SnapshotControl {
                interval: d.snapshot_interval.subscribe(),
                routing: d.routing.clone(),
                publication: d.snap.clone(),
            },
        );
        run.volume = Some(volume);
        run.storage = Some(storage);
        run.mount = Some(mount);
        run.cancel = Some(cancel);
        run.storage_cancel = Some(storage_cancel);
        run.tasks = tasks;
        run.last_error = None;
        drop(run);
        tracing::info!("drive {} mounted", rec.id);
        self.emit_drive(d).await;
        Ok(())
    }

    /// Uploads, deletions, purge and periodic catalog snapshots for one mounted drive.
    fn spawn_background(
        &self,
        id: &str,
        volume: Vol<T>,
        storage: TelegramStorage<T>,
        key: Option<MasterKey>,
        cancel: CancellationToken,
        snapshot: SnapshotControl,
    ) -> Vec<JoinHandle<()>> {
        let SnapshotControl {
            interval,
            routing,
            publication,
        } = snapshot;
        let mut snapshot_interval = interval;
        let snap = publication;
        let (tick, purge_every) = (self.timings.tick, self.timings.purge_every);
        let (events, id_s) = (self.events.clone(), id.to_owned());
        let (vol, c) = (volume.clone(), cancel.clone());
        let work = tokio::spawn(async move {
            let mut last: Option<TransferInfo> = None;
            let mut last_purge = Instant::now();
            loop {
                tokio::select! {
                    () = c.cancelled() => return,
                    () = tokio::time::sleep(tick) => {}
                }
                if let Err(e) = vol.run_uploads_cancellable(2, &c).await {
                    tracing::warn!("uploads on {id_s}: {e}");
                }
                if let Err(e) = vol.process_deletions(16).await {
                    tracing::warn!("deletions on {id_s}: {e}");
                }
                if last_purge.elapsed() >= purge_every {
                    last_purge = Instant::now();
                    if let Err(e) = vol.purge_tombstones() {
                        tracing::warn!("purge on {id_s}: {e}");
                    }
                }
                if let Ok(s) = vol.stats() {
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
        let snap = {
            let tmp = self.paths.tmp_dir();
            let (events, id_s, vol) = (self.events.clone(), id.to_owned(), volume);
            let (routing, snap) = (routing, snap);
            tokio::spawn(async move {
                let _ = std::fs::create_dir_all(&tmp);
                let store = SnapshotStore::new(storage, key);
                let mut every = *snapshot_interval.borrow_and_update();
                loop {
                    tokio::select! {
                        biased;
                        () = cancel.cancelled() => return,
                        changed = snapshot_interval.changed() => {
                            if changed.is_err() { return; }
                            every = *snapshot_interval.borrow_and_update();
                            continue;
                        }
                        () = tokio::time::sleep(every) => {}
                    }
                    let _snapshot = snap.lock().await;
                    let (vol, tmp) = (vol.clone(), tmp.clone());
                    let bytes =
                        tokio::task::spawn_blocking(move || catalog_bytes(&vol, &tmp)).await;
                    let result = match bytes {
                        Ok(Ok(bytes)) => {
                            let routing = lock(&routing).clone();
                            store.publish_with_routing(&bytes, routing).await
                        }
                        Ok(Err(error)) => {
                            tracing::warn!("snapshot of {id_s} failed: {error}");
                            let _ = events.send(Event::Notice {
                                drive: Some(id_s.clone()),
                                message: format!("snapshot failed: {error}"),
                            });
                            continue;
                        }
                        Err(error) => {
                            tracing::warn!("snapshot of {id_s} failed: {error}");
                            let _ = events.send(Event::Notice {
                                drive: Some(id_s.clone()),
                                message: format!("snapshot failed: {error}"),
                            });
                            continue;
                        }
                    };
                    match result {
                        Ok(head) => tracing::info!("snapshot {} of {id_s} published", head.seq),
                        Err(error) => {
                            tracing::warn!("snapshot of {id_s} failed: {error}");
                            let _ = events.send(Event::Notice {
                                drive: Some(id_s.clone()),
                                message: format!("snapshot failed: {error}"),
                            });
                        }
                    }
                }
            })
        };
        vec![work, snap]
    }

    /// Stop background work, unmount, then try one last upload pass within `budget`.
    async fn stop_drive(d: &Arc<Drive<T>>, budget: Duration) -> bool {
        let deadline = Instant::now() + budget;
        let mut run = d.run.lock().await;
        if let Some(c) = run.cancel.take() {
            c.cancel();
        }
        for t in run.tasks.drain(..) {
            let left = deadline.saturating_duration_since(Instant::now());
            if tokio::time::timeout(left, t).await.is_err() {
                tracing::warn!("a background task did not stop in time");
            }
        }
        let mut drained = true;
        if let Some(mut m) = run.mount.take() {
            let left = deadline.saturating_duration_since(Instant::now());
            let r =
                tokio::time::timeout(left, tokio::task::spawn_blocking(move || m.unmount(left)))
                    .await;
            drained = matches!(r, Ok(Ok(true)));
            if r.is_err() {
                tracing::warn!("unmount did not finish in time");
            }
        }
        if let Some(vol) = run.volume.take() {
            let left = deadline.saturating_duration_since(Instant::now());
            let _ = tokio::time::timeout(left, async {
                let _ = vol.run_uploads(2).await;
                let _ = vol.process_deletions(16).await;
            })
            .await;
        }
        run.storage = None;
        if let Some(c) = run.storage_cancel.take() {
            c.cancel();
        }
        drained
    }

    /// Graceful shutdown: every drive is flushed and unmounted within `timings.shutdown_timeout`.
    pub async fn shutdown(&self) {
        self.shutting_down.cancel();
        if let Some(q) = lock(&self.qr).take() {
            q.cancel();
        }
        let all: Vec<_> = lock(&self.drives).values().cloned().collect();
        let budget = self.timings.shutdown_timeout;
        // Drives are independent: stop them in parallel, each within the full budget.
        let mut set = tokio::task::JoinSet::new();
        for d in all {
            set.spawn(async move { Self::stop_drive(&d, budget).await });
        }
        while set.join_next().await.is_some() {}
        tracing::info!("agent stopped");
    }

    // ----- request handlers -----

    async fn add_drive(&self, a: AddDrive) -> Result<ResponseBody, ErrorBody> {
        self.require_login()?;
        {
            let drives = lock(&self.drives);
            if drives.values().any(|d| {
                lock(&d.rec)
                    .options
                    .mount_point
                    .eq_ignore_ascii_case(&a.options.mount_point)
            }) {
                return Err(err(
                    ErrorCode::Conflict,
                    "another drive already uses that mount point",
                ));
            }
        }
        let cm = ChannelManager::new(self.transport.clone());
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
            encrypted_data: false,
            folder_channels: BTreeMap::new(),
            known_channels: Vec::new(),
        };
        let (snapshot_interval, _) =
            watch::channel(Duration::from_secs(rec.snapshot_interval_secs));
        let routing = RemoteRouting::default();
        let d = Arc::new(Drive {
            rec: Mutex::new(rec.clone()),
            routing: Arc::new(Mutex::new(routing)),
            run: tokio::sync::Mutex::new(Running::empty()),
            snap: Arc::new(tokio::sync::Mutex::new(())),
            snapshot_interval,
        });
        lock(&self.drives).insert(rec.id.clone(), d.clone());
        self.save()?;
        let info = self.info(&d).await;
        self.emit(Event::Drive(info.clone()));
        Ok(ResponseBody::Drive(info))
    }

    async fn remove_drive(&self, id: &str) -> Result<ResponseBody, ErrorBody> {
        let d = self.need_drive(id)?;
        if d.run.lock().await.mount.is_some() {
            return Err(err(ErrorCode::Conflict, "unmount the drive first"));
        }
        // Only the registration goes away. Local files stay: they may hold data that was never confirmed remotely.
        lock(&self.drives).remove(id);
        self.save()?;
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
                let s = vol.stats().map_err(core_err)?;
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

    async fn set_encryption(
        &self,
        id: &str,
        enabled: bool,
        password: &Secret,
    ) -> Result<ResponseBody, ErrorBody> {
        let d = self.need_drive(id)?;
        let mut run = d.run.lock().await;
        if run.mount.is_some() {
            return Err(err(
                ErrorCode::Conflict,
                "unmount the drive before changing encryption",
            ));
        }
        let ks = FileKeyStore(self.paths.drive_dir(id).join("key.bin"));
        if enabled {
            if password.expose().is_empty() {
                return Err(err(ErrorCode::BadRequest, "a password is required"));
            }
            let kdf = self.timings.kdf;
            // First time: create the key. Afterwards the same password re-enables it.
            let key = match create_key(&ks, password.expose(), kdf) {
                Ok(k) => k,
                Err(CoreError::AlreadyExists) => {
                    unlock_key(&ks, password.expose()).map_err(core_err)?
                }
                Err(e) => return Err(core_err(e)),
            };
            run.key = Some(key);
        } else {
            if lock(&d.rec).encrypted || run.key.is_some() || ks.load().map_err(core_err)?.is_some()
            {
                return Err(err(
                    ErrorCode::Conflict,
                    "encryption cannot be disabled because the drive may contain encrypted files",
                ));
            }
            run.key = None;
        }
        lock(&d.rec).encrypted = enabled;
        drop(run);
        self.save()?;
        self.emit_drive(&d).await;
        Ok(ResponseBody::Drive(self.info(&d).await))
    }

    async fn snapshot_now(&self, id: &str) -> Result<ResponseBody, ErrorBody> {
        self.require_login()?;
        let d = self.need_drive(id)?;
        let (vol, storage, key) = {
            let r = d.run.lock().await;
            match (&r.volume, &r.storage) {
                (Some(v), Some(s)) => (v.clone(), s.clone(), r.key.clone()),
                _ => return Err(err(ErrorCode::Conflict, "the drive is not mounted")),
            }
        };
        let _snapshot = d.snap.lock().await;
        let tmp = self.paths.tmp_dir();
        std::fs::create_dir_all(&tmp).map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
        let bytes = tokio::task::spawn_blocking(move || catalog_bytes(&vol, &tmp))
            .await
            .map_err(|e| err(ErrorCode::Internal, e.to_string()))?
            .map_err(|e| err(ErrorCode::Internal, e))?;
        let routing = lock(&d.routing).clone();
        let head = SnapshotStore::new(storage, key)
            .publish_with_routing(&bytes, routing)
            .await
            .map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
        Ok(ResponseBody::Snapshot(SnapshotInfo {
            message_id: head.snapshot.msg,
            size: head.snapshot.len,
        }))
    }

    async fn restore_catalog(&self, id: &str) -> Result<ResponseBody, ErrorBody> {
        self.require_login()?;
        let d = self.need_drive(id)?;
        let mut rec = lock(&d.rec).clone();
        let run = d.run.lock().await;
        if run.mount.is_some() {
            return Err(err(
                ErrorCode::Conflict,
                "unmount the drive before restoring",
            ));
        }
        if rec.encrypted && run.key.is_none() {
            return Err(err(ErrorCode::Locked, "unlock the drive first"));
        }
        let root = self.paths.drive_dir(id).join("vol");
        // Never replace a catalog that describes data not yet confirmed remotely.
        if root.join("catalog.db").exists() {
            let r2 = root.clone();
            let cfg = VolumeConfig {
                cache_limit: rec.options.cache_limit,
                ..Default::default()
            };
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
        storage.configure_routes(&rec.folder_channels, &rec.known_channels);
        let tmp = self.paths.tmp_dir();
        std::fs::create_dir_all(&tmp).map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
        let staged = tmp.join(format!("restore-{id}.db"));
        let _ = std::fs::remove_file(&staged);
        let (_, routing) = SnapshotStore::new(storage, run.key.clone())
            .restore_to_with_routing(&staged)
            .await
            .map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
        let update_routes = routing != RemoteRouting::default();
        let previous = rec.clone();
        let previous_routing = RemoteRouting {
            folder_channels: rec.folder_channels.clone(),
            known_channels: rec.known_channels.clone(),
        };
        if update_routes {
            rec.folder_channels = routing.folder_channels.clone();
            rec.known_channels = routing.known_channels.clone();
            *lock(&d.rec) = rec.clone();
            if let Err(error) = self.save() {
                *lock(&d.rec) = previous.clone();
                return Err(error);
            }
            *lock(&d.routing) = routing.clone();
        }
        std::fs::create_dir_all(&root).map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
        if let Err(error) = install_catalog(&root, &staged) {
            if update_routes {
                *lock(&d.rec) = previous.clone();
                *lock(&d.routing) = previous_routing;
                if let Err(rollback_error) = self.save() {
                    return Err(err(
                        ErrorCode::Internal,
                        format!(
                            "catalog restore failed ({error}); route rollback also failed ({})",
                            rollback_error.message
                        ),
                    ));
                }
            }
            return Err(err(ErrorCode::Internal, error.to_string()));
        }
        let _ = std::fs::remove_dir_all(root.join("cache")); // cache files belonged to the old catalog
        tracing::info!("catalog of drive {id} restored from the remote snapshot");
        Ok(ResponseBody::Ack)
    }
}

/// Paths of the nodes in `ids`, found by walking the tree (rare, user-driven action).
/// Set the active catalog and its SQLite sidecars aside as `*.before-restore`, then install the
/// verified staged database. If any move fails, restore everything already moved so a mount never
/// sees a missing or half-replaced catalog.
fn install_catalog(root: &Path, staged: &Path) -> std::io::Result<()> {
    use std::path::PathBuf;
    fn roll_back(moved: &[(PathBuf, PathBuf)]) {
        for (from, to) in moved.iter().rev() {
            if let Err(error) = std::fs::rename(to, from) {
                tracing::error!(
                    "could not move {} back to {}: {error}",
                    to.display(),
                    from.display()
                );
            }
        }
    }
    let mut moved = Vec::new();
    for ext in ["", "-wal", "-shm"] {
        let from = root.join(format!("catalog.db{ext}"));
        if !from.exists() {
            continue;
        }
        let to = root.join(format!("catalog.db{ext}.before-restore"));
        if let Err(error) = std::fs::rename(&from, &to) {
            roll_back(&moved);
            return Err(error);
        }
        moved.push((from, to));
    }
    if let Err(error) = std::fs::rename(staged, root.join("catalog.db")) {
        roll_back(&moved);
        return Err(error);
    }
    Ok(())
}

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

impl<T: Transport, M: Mounter<TelegramStorage<T>>> Handler for Agent<T, M> {
    async fn handle(&self, body: RequestBody) -> Result<ResponseBody, ErrorBody> {
        use RequestBody::*;
        match body {
            Status => {
                let all: Vec<_> = lock(&self.drives).values().cloned().collect();
                let mut mounted = 0;
                for d in &all {
                    if d.run.lock().await.mount.is_some() {
                        mounted += 1;
                    }
                }
                Ok(ResponseBody::Status(StatusInfo {
                    protocol: PROTOCOL_VERSION,
                    agent_version: env!("CARGO_PKG_VERSION").to_owned(),
                    uptime_secs: self.started.elapsed().as_secs(),
                    auth: map_auth(&self.auth.state()),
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
            Mount { drive } => {
                let d = self.need_drive(&drive)?;
                self.do_mount(&d).await?;
                Ok(ResponseBody::Drive(self.info(&d).await))
            }
            Unmount { drive } => {
                let d = self.need_drive(&drive)?;
                Self::stop_drive(&d, self.timings.shutdown_timeout).await;
                self.emit_drive(&d).await;
                Ok(ResponseBody::Drive(self.info(&d).await))
            }
            AuthStatus => Ok(ResponseBody::Auth(map_auth(&self.auth.state()))),
            AuthStartQr => {
                let token = CancellationToken::new();
                if let Some(old) = lock(&self.qr).replace(token.clone()) {
                    old.cancel();
                }
                let auth = self.auth.clone();
                let ev = self.events.clone();
                tokio::spawn(async move {
                    if let Err(e) = auth.run_qr(&token).await {
                        let _ = ev.send(Event::Notice {
                            drive: None,
                            message: format!("QR login: {e}"),
                        });
                    }
                });
                Ok(ResponseBody::Auth(map_auth(&self.auth.state())))
            }
            AuthRequestCode { phone } => {
                self.auth
                    .request_code(phone.expose())
                    .await
                    .map_err(|e| err(ErrorCode::BadRequest, e.to_string()))?;
                Ok(ResponseBody::Auth(map_auth(&self.auth.state())))
            }
            AuthSubmitCode { code } => {
                self.auth
                    .submit_code(code.expose())
                    .await
                    .map_err(|e| err(ErrorCode::BadRequest, e.to_string()))?;
                Ok(ResponseBody::Auth(map_auth(&self.auth.state())))
            }
            AuthSubmitPassword { password } => {
                self.auth
                    .submit_password(password.expose())
                    .await
                    .map_err(|e| err(ErrorCode::BadRequest, e.to_string()))?;
                Ok(ResponseBody::Auth(map_auth(&self.auth.state())))
            }
            AuthLogout => {
                self.auth
                    .logout()
                    .await
                    .map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
                self.clear_imported_chats()?;
                Ok(ResponseBody::Auth(map_auth(&self.auth.state())))
            }
            Transfers { drive } => self.transfers(drive).await,
            ListUnverified { drive } => self.list_unverified(&drive).await,
            ResolveUnverified { drive, path, keep } => {
                let (_, vol) = self.volume_of(&drive).await?;
                vol.resolve_unverified(&path, keep).map_err(core_err)?;
                Ok(ResponseBody::Ack)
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
            SetCacheOptions { drive, cache_limit } => {
                let d = self.need_drive(&drive)?;
                lock(&d.rec).options.cache_limit = cache_limit; // takes effect when the drive is mounted next
                self.save()?;
                Ok(ResponseBody::Ack)
            }
            SetEncryption {
                drive,
                enabled,
                password,
            } => self.set_encryption(&drive, enabled, &password).await,
            ChangePassword { drive, old, new } => {
                let d = self.need_drive(&drive)?;
                let _run = d.run.lock().await;
                let ks = FileKeyStore(self.paths.drive_dir(&drive).join("key.bin"));
                change_password(&ks, old.expose(), new.expose(), self.timings.kdf)
                    .map_err(core_err)?;
                Ok(ResponseBody::Ack)
            }
            UnlockDrive { drive, password } => {
                let d = self.need_drive(&drive)?;
                if !lock(&d.rec).encrypted {
                    return Err(err(ErrorCode::Conflict, "the drive is not encrypted"));
                }
                let ks = FileKeyStore(self.paths.drive_dir(&drive).join("key.bin"));
                let key = unlock_key(&ks, password.expose()).map_err(core_err)?;
                d.run.lock().await.key = Some(key);
                self.emit_drive(&d).await;
                Ok(ResponseBody::Drive(self.info(&d).await))
            }
            SnapshotNow { drive } => self.snapshot_now(&drive).await,
            RestoreCatalog { drive } => self.restore_catalog(&drive).await,
            SetSnapshotInterval {
                drive,
                interval_secs,
            } => self.set_snapshot_interval(&drive, interval_secs).await,
            SetFolderChannel {
                drive,
                folder,
                chat_id,
            } => self.set_folder_channel(&drive, &folder, chat_id).await,
            ListFolderChannels { drive } => self.list_folder_channels(&drive).await,
            ListAvailableChats => self.list_available_chats().await,
            ImportChat { chat_id } => self.import_chat(chat_id).await,
            ListImportedChats => {
                self.require_login()?;
                Ok(self.list_imported_chats())
            }
            ListImportedChatDocuments { chat_id } => {
                self.list_imported_chat_documents(chat_id).await
            }
            Diagnostics { max_lines } => Ok(ResponseBody::Logs {
                lines: logging::tail(&self.paths.logs_dir(), max_lines as usize),
            }),
            Subscribe => Ok(ResponseBody::Subscribed), // answered by the server loop itself
            Shutdown => {
                self.shutting_down.cancel();
                Ok(ResponseBody::Ack)
            }
        }
    }

    fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }
}
