//! Folders as private channels, both ways: a new top-level folder gets a private channel, and a
//! private channel created in Telegram shows up as a folder. Opt-in per drive and off until the
//! person turns it on; only what appears afterwards is mirrored.

use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use telefs_telegram::channel::VolumeMarker;

/// Starts the description of a channel made for a folder.
const FOLDER_MARKER: &str = "telefs-folder:";

/// What already existed when mirroring was turned on, plus what it has handled since. The file
/// being there is what "on" means.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Mirrored {
    folders: BTreeSet<u64>,
    channels: BTreeSet<i64>,
    /// Folders named after a channel: that name is not pushed back as the channel's title.
    #[serde(default)]
    titles: BTreeMap<u64, String>,
    /// Channels a folder is being made for, by the name it gets: recorded before the folder
    /// exists, so it never gets a channel of its own.
    #[serde(default)]
    adopting: BTreeMap<i64, String>,
    /// The folder chosen for each in-progress adoption. `None` marks older state files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    adopting_folders: Option<BTreeMap<i64, u64>>,
    /// Channels of folders that sync has not brought here yet, by the folder's uid: the folder
    /// may arrive under another name than the channel's.
    #[serde(default)]
    awaiting: BTreeMap<String, i64>,
}

pub(super) fn keeps_title(file: &Path, folder: u64, name: &str) -> std::io::Result<bool> {
    Ok(read(file)?.is_some_and(|state| state.titles.get(&folder).is_some_and(|kept| kept == name)))
}

/// `None` only for a missing file, which is mirroring being off. A file that cannot be read or
/// holds no state is an error: neither on nor off is known.
fn read(file: &Path) -> std::io::Result<Option<Mirrored>> {
    match std::fs::read(file) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

impl<T: Transport, M: Mounter<TelegramStorage<T>>> Agent<T, M> {
    pub(super) fn mirror_file(&self, id: &str) -> PathBuf {
        self.paths.drive_dir(id).join("folder-mirroring.json")
    }

    fn save_mirrored(&self, id: &str, state: &Mirrored) -> Result<(), ErrorBody> {
        let path = self.mirror_file(id);
        let tmp = path.with_extension("json.tmp");
        serde_json::to_vec(state)
            .map_err(|e| e.to_string())
            .and_then(|bytes| telefs_core::write_synced(&tmp, &bytes).map_err(|e| e.to_string()))
            .and_then(|()| std::fs::rename(&tmp, &path).map_err(|e| e.to_string()))
            .map_err(|e| err(ErrorCode::Internal, e))
    }

    /// The saved state of a drive's mirroring, `None` while it is off.
    fn mirrored(&self, id: &str) -> Result<Option<Mirrored>, ErrorBody> {
        let file = self.mirror_file(id);
        read(&file).map_err(|e| err(ErrorCode::Internal, unreadable(&file, &e)))
    }

    pub(super) fn folder_mirroring(&self, id: &str) -> Result<ResponseBody, ErrorBody> {
        self.need_drive(id)?;
        Ok(ResponseBody::FolderMirroring {
            drive: id.to_owned(),
            enabled: self.mirrored(id)?.is_some(),
        })
    }

    pub(super) async fn set_folder_mirroring(
        &self,
        id: &str,
        enabled: bool,
    ) -> Result<ResponseBody, ErrorBody> {
        let drive = self.need_drive(id)?;
        let _mirroring = self.mirroring.lock().await;
        if !enabled {
            match std::fs::remove_file(self.mirror_file(id)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(err(ErrorCode::Internal, e.to_string()));
                }
                _ => {}
            }
        } else if self.mirrored(id)?.is_none() {
            self.require_login()?;
            let volume = drive.run.lock().await.volume.clone().ok_or_else(|| {
                err(
                    ErrorCode::Conflict,
                    "mount the drive before turning this on",
                )
            })?;
            let channels = self
                .transport
                .private_channels()
                .await
                .map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
            let state = Mirrored {
                folders: top_folders(&volume)?.iter().map(|node| node.id).collect(),
                channels: channels.iter().map(|chat| chat.id).collect(),
                titles: BTreeMap::new(),
                adopting: BTreeMap::new(),
                adopting_folders: Some(BTreeMap::new()),
                awaiting: BTreeMap::new(),
            };
            self.save_mirrored(id, &state)?;
        }
        self.folder_mirroring(id)
    }

    pub(super) fn spawn_folder_mirroring(agent: &Arc<Self>) {
        let weak = Arc::downgrade(agent);
        let stop = agent.shutting_down.clone();
        let tick = agent.timings.tick;
        let every = agent.timings.remote_check_every;
        tokio::spawn(async move {
            // channels are listed once per check; after an error, nothing until the next one
            let (mut listed, mut quiet) = (None::<tokio::time::Instant>, None);
            loop {
                tokio::select! {
                    () = stop.cancelled() => return,
                    () = tokio::time::sleep(tick) => {}
                }
                let Some(agent) = weak.upgrade() else {
                    return;
                };
                if quiet.is_some_and(|until| tokio::time::Instant::now() < until) {
                    continue;
                }
                let discover = listed.is_none_or(|at| at.elapsed() >= every);
                if discover {
                    listed = Some(tokio::time::Instant::now());
                }
                let drives: Vec<_> = lock(&agent.drives).values().cloned().collect();
                for drive in drives {
                    if let Err(error) = agent.mirror_drive(&drive, discover).await {
                        tracing::warn!("folder mirroring: {}", error.message);
                        quiet = Some(tokio::time::Instant::now() + every);
                    }
                }
            }
        });
    }

    async fn mirror_drive(&self, drive: &Arc<Drive<T>>, discover: bool) -> Result<(), ErrorBody> {
        let id = lock(&drive.rec).id.clone();
        let _mirroring = self.mirroring.lock().await;
        let Some(mut state) = self.mirrored(&id)? else {
            return Ok(());
        };
        if self.auth.state() != AuthState::LoggedIn {
            return Ok(());
        }
        let Some(volume) = drive.run.lock().await.volume.clone() else {
            return Ok(());
        };
        let failed =
            |error: telefs_telegram::error::TgError| err(ErrorCode::Internal, error.to_string());

        // Every item gets its turn; one that fails is reported and tried again on a later check.
        let mut failure: Option<ErrorBody> = None;
        let mut note = |result: Result<(), ErrorBody>| {
            if let Err(error) = result
                && let Some(earlier) = failure.replace(error)
            {
                tracing::warn!("folder mirroring: {}", earlier.message);
            }
        };

        // Folder → channel.
        for folder in top_folders(&volume)? {
            note(self.mirror_folder(drive, &volume, &mut state, folder).await);
        }
        if !discover {
            return failure.map_or(Ok(()), Err);
        }

        // Channel → folder.
        // The transport returns a complete listing or an error; only a successful listing can
        // prove that a reserved channel disappeared.
        let chats = self.transport.private_channels().await.map_err(failed)?;
        let listed: BTreeSet<_> = chats.iter().map(|chat| chat.id).collect();
        let stale: Vec<_> = state
            .adopting
            .keys()
            .filter(|chat| !listed.contains(chat))
            .copied()
            .collect();
        if !stale.is_empty() {
            let mapped: BTreeSet<_> = lock(&drive.rec)
                .folder_channels
                .values()
                .filter_map(|route| route.node_id)
                .collect();
            for chat in stale {
                state.adopting.remove(&chat);
                if let Some(folder) = state
                    .adopting_folders
                    .as_mut()
                    .and_then(|folders| folders.remove(&chat))
                    .filter(|folder| !mapped.contains(folder))
                {
                    state.folders.remove(&folder);
                    state.titles.remove(&folder);
                }
            }
            note(self.save_mirrored(&id, &state));
        }
        for chat in chats {
            note(self.adopt_channel(drive, &volume, &mut state, chat).await);
        }
        failure.map_or(Ok(()), Err)
    }

    /// Give a new top-level folder its channel. Recorded only once the route is saved: stopped
    /// half way, the next pass finishes the job with the channel it finds by its marker.
    async fn mirror_folder(
        &self,
        drive: &Arc<Drive<T>>,
        volume: &Volume<TelegramStorage<T>>,
        state: &mut Mirrored,
        folder: telefs_core::catalog::Node,
    ) -> Result<(), ErrorBody> {
        if state.folders.contains(&folder.id) {
            return Ok(());
        }
        let (id, drive_channel) = {
            let rec = lock(&drive.rec);
            (rec.id.clone(), rec.channel_id)
        };
        let mapped = lock(&drive.rec)
            .folder_channels
            .values()
            .any(|route| route.node_id == Some(folder.id));
        if mapped {
            state.folders.insert(folder.id);
            return self.save_mirrored(&id, state);
        }
        let half_made = state
            .adopting
            .iter()
            .any(|(chat, name)| folder_names(name, *chat).contains(&folder.name));
        if half_made {
            return Ok(()); // the channel side finishes it
        }
        // The same on every PC sharing the drive, so they all find the same channel.
        let uid = volume.uid(folder.id).map_err(core_err)?;
        let about = format!("{FOLDER_MARKER}v2:{drive_channel}:{uid}");
        let old_about = format!("{FOLDER_MARKER}{id}:{}", folder.id);
        let failed =
            |error: telefs_telegram::error::TgError| err(ErrorCode::Internal, error.to_string());
        let chats = self.transport.private_channels().await.map_err(failed)?;
        // the person's channel another PC made this folder for keeps its title
        let adopted = chats
            .iter()
            .find(|chat| channel_folder_uid(drive_channel, chat.id) == uid)
            .and_then(|chat| chat.channel);
        let channel = if let Some(channel) = adopted {
            state.titles.insert(folder.id, folder.name.clone());
            channel
        } else if let Some(channel) = self
            .marked_channel(state, chats, &folder.name, &uid, &about, &old_about)
            .await
            .map_err(failed)?
        {
            channel
        } else {
            self.transport
                .create_channel(&folder.name, &about)
                .await
                .map_err(failed)?
                .channel
        };
        let dialog_id = self.transport.dialog_id(channel);
        let route = ChannelRoute {
            dialog_id,
            channel,
            node_id: Some(folder.id),
        };
        if !self
            .replace_folder_route(drive, &folder, &folder.name, None, route)
            .await?
        {
            // the person chose a channel meanwhile: files already sent to this one are still read
            self.keep_channel(drive, channel).await?;
        }
        state.folders.insert(folder.id);
        state.channels.insert(dialog_id);
        state.awaiting.remove(&uid);
        self.save_mirrored(&id, state)
    }

    /// Show a private channel made in Telegram as a folder.
    async fn adopt_channel(
        &self,
        drive: &Arc<Drive<T>>,
        volume: &Volume<TelegramStorage<T>>,
        state: &mut Mirrored,
        chat: telefs_telegram::transport::DialogInfo,
    ) -> Result<(), ErrorBody> {
        let Some(channel) = chat.channel else {
            return Ok(());
        };
        if state.channels.contains(&chat.id) || self.channel_in_use(channel) {
            return Ok(());
        }
        let (id, drive_channel) = {
            let rec = lock(&drive.rec);
            (rec.id.clone(), rec.channel_id)
        };
        let about = self
            .transport
            .channel_about(channel)
            .await
            .map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
        let file = sync_file(&self.paths.drive_dir(&id));
        let syncing = saved_sync_setting(&file)
            .map_err(|e| err(ErrorCode::Internal, unreadable(&file, &e)))?
            .is_some_and(|(on, _)| on);
        let mut adopt = VolumeMarker::parse(&about).is_none(); // drive storage is not a folder
        if let Some(marker) = about.strip_prefix(FOLDER_MARKER) {
            let shared = marker.strip_prefix(&format!("v2:{drive_channel}:"));
            let own_folder = match shared {
                Some(uid) => volume.by_uid(uid).is_ok(),
                None => marker
                    .strip_prefix(&format!("{id}:"))
                    .and_then(|node| node.parse().ok())
                    .is_some_and(|node| volume.stat_id(node).is_ok()),
            };
            if own_folder {
                // the folder side routes it; another PC may have made one for the same folder
                if let Some(uid) = shared {
                    self.settle_duplicate(drive, volume, state, uid, &about, &chat)
                        .await?;
                }
                return Ok(());
            }
            // With sync on, this drive's folders arrive by sync: a folder made here from one of
            // their channels would sync back as one more. Old markers do not name the drive.
            if syncing && (shared.is_some() || !marker.starts_with("v2:")) {
                adopt = false;
                if let Some(uid) = shared {
                    let first = state.awaiting.entry(uid.to_owned()).or_insert(chat.id);
                    *first = (*first).min(chat.id); // two PCs pick the same one
                }
            }
        }
        if adopt {
            let wanted = safe_remote_file_name(&chat.title, chat.id);
            let legacy_pending_adoption =
                state.adopting_folders.is_none() && state.adopting.contains_key(&chat.id);
            state.adopting_folders.get_or_insert_with(BTreeMap::new);
            state.adopting.insert(chat.id, wanted);
            self.save_mirrored(&id, state)?;
            let uid = channel_folder_uid(drive_channel, chat.id);
            let Some(folder) = folder_for(
                volume,
                &drive.rec,
                state,
                &chat,
                legacy_pending_adoption,
                &uid,
                syncing,
            )?
            else {
                state.adopting.remove(&chat.id);
                state.channels.insert(chat.id);
                return self.save_mirrored(&id, state);
            };
            state
                .adopting_folders
                .get_or_insert_with(BTreeMap::new)
                .insert(chat.id, folder.id);
            state.folders.insert(folder.id);
            state.titles.insert(folder.id, folder.name.clone());
            self.save_mirrored(&id, state)?;
            let route = ChannelRoute {
                dialog_id: chat.id,
                channel,
                node_id: Some(folder.id),
            };
            // until this is saved the channel stays unhandled, and is tried again
            if !self
                .replace_folder_route(drive, &folder, &folder.name, None, route)
                .await?
            {
                self.keep_channel(drive, channel).await?;
            }
            state.adopting.remove(&chat.id);
            state
                .adopting_folders
                .get_or_insert_with(BTreeMap::new)
                .remove(&chat.id);
        }
        state.channels.insert(chat.id);
        self.save_mirrored(&id, state)
    }

    /// Two PCs can each make a channel for one folder before either sees the other's. Both move
    /// to the one with the lowest ID. Neither is deleted, and both stay known to the drive, so
    /// files already sent to the other one are still read from there.
    async fn settle_duplicate(
        &self,
        drive: &Arc<Drive<T>>,
        volume: &Volume<TelegramStorage<T>>,
        state: &mut Mirrored,
        uid: &str,
        about: &str,
        chat: &telefs_telegram::transport::DialogInfo,
    ) -> Result<(), ErrorBody> {
        let Some(channel) = chat.channel else {
            return Ok(());
        };
        let folder = volume.by_uid(uid).map_err(core_err)?;
        let current = lock(&drive.rec)
            .folder_channels
            .values()
            .find(|route| route.node_id == Some(folder.id))
            .copied();
        let Some(current) = current else {
            return Ok(()); // the folder side picks the lowest ID too
        };
        // a channel the person chose for the folder is not replaced
        let replace = chat.id < current.dialog_id
            && self
                .transport
                .channel_about(current.channel)
                .await
                .map_err(|e| err(ErrorCode::Internal, e.to_string()))?
                == about;
        let route = ChannelRoute {
            dialog_id: chat.id,
            channel,
            node_id: Some(folder.id),
        };
        // the route may have been changed or removed while Telegram answered
        let replaced = replace
            && self
                .replace_folder_route(drive, &folder, &folder.name, Some(current), route)
                .await?;
        if !replaced {
            self.keep_channel(drive, channel).await?;
        }
        state.channels.insert(chat.id);
        let id = lock(&drive.rec).id.clone();
        self.save_mirrored(&id, state)
    }

    /// Let the drive read from a channel that no folder is routed to.
    pub(super) async fn keep_channel(
        &self,
        drive: &Arc<Drive<T>>,
        channel: ChannelRef,
    ) -> Result<(), ErrorBody> {
        self.change_routes(drive, |rec| {
            rec.known_channels.push(channel);
            Some(())
        })?;
        apply_routes(drive).await;
        Ok(())
    }

    /// The channel already made for a folder, told by its description: by another PC sharing the
    /// drive, or here when its route was never saved. Channels known before are read only when
    /// they carry the folder's name.
    async fn marked_channel(
        &self,
        state: &Mirrored,
        mut chats: Vec<telefs_telegram::transport::DialogInfo>,
        title: &str,
        uid: &str,
        about: &str,
        old_about: &str,
    ) -> Result<Option<ChannelRef>, telefs_telegram::error::TgError> {
        // its description was already read, before the folder got here
        if let Some(chat) = chats
            .iter()
            .find(|chat| state.awaiting.get(uid) == Some(&chat.id))
        {
            return Ok(chat.channel);
        }
        chats.sort_by_key(|chat| chat.id); // two PCs pick the same one
        for chat in chats {
            let Some(channel) = chat.channel else {
                continue;
            };
            let known = state.channels.contains(&chat.id);
            if known && chat.title != title {
                continue;
            }
            match self.transport.channel_about(channel).await {
                Ok(found) if found == about || (!known && found == old_about) => {
                    return Ok(Some(channel));
                }
                // it may be the one: better no channel yet than a second one
                Err(error) if chat.title == title => return Err(error),
                _ => {}
            }
        }
        Ok(None)
    }

    /// Whether any drive already stores in or maps this channel.
    fn channel_in_use(&self, channel: ChannelRef) -> bool {
        lock(&self.drives).values().any(|drive| {
            let rec = lock(&drive.rec);
            rec.channel_id == channel.id
                || rec
                    .known_channels
                    .iter()
                    .any(|known| known.id == channel.id)
        })
    }
}

/// The uid of the folder made for a channel the person created: the same on every PC sharing the
/// drive, so that sync sees one folder, and each PC can tell which channel it came from.
fn channel_folder_uid(drive_channel: i64, chat: i64) -> String {
    format!("{drive_channel:016x}{chat:016x}")
}

/// The folder for a channel: the one already made for it, a free folder of that name, else a new
/// one, told apart by ID. `None` if it was made and then moved away or, with sync, deleted.
fn folder_for<S: telefs_core::storage::RemoteStorage>(
    volume: &Volume<S>,
    rec: &Mutex<DriveRecord>,
    state: &Mirrored,
    chat: &telefs_telegram::transport::DialogInfo,
    legacy_pending_adoption: bool,
    uid: &str,
    syncing: bool,
) -> Result<Option<telefs_core::catalog::Node>, ErrorBody> {
    let mapped = |id| {
        lock(rec)
            .folder_channels
            .values()
            .any(|route| route.node_id == Some(id))
    };
    // another PC made it and sync brought it here, maybe renamed since
    if let Ok(node) = volume.by_uid(uid) {
        let top = volume
            .stat(&format!("/{}", node.name))
            .is_ok_and(|found| found.id == node.id);
        return Ok((top && !mapped(node.id)).then_some(node));
    }
    let reserved = state
        .adopting_folders
        .as_ref()
        .and_then(|folders| folders.get(&chat.id))
        .copied();
    let free = |node: &telefs_core::catalog::Node| {
        let legacy_reserved = legacy_pending_adoption
            && state.adopting.get(&chat.id).is_some_and(|wanted| {
                state.titles.get(&node.id) == Some(&node.name)
                    && folder_names(wanted, chat.id).contains(&node.name)
            });
        node.kind == telefs_core::catalog::NodeKind::Dir
            && !node.readonly
            && (reserved == Some(node.id)
                || (!state.folders.contains(&node.id) && reserved.is_none())
                || legacy_reserved)
            && !mapped(node.id)
    };
    for name in folder_names(&safe_remote_file_name(&chat.title, chat.id), chat.id) {
        let path = format!("/{name}");
        match volume.stat(&path) {
            Ok(node) if free(&node) => return Ok(Some(node)),
            Ok(_) => {}
            Err(_) => {
                return match volume.mkdir_with_uid(&path, uid).map_err(core_err)? {
                    Some(node) => Ok(Some(node)),
                    // the person deleted it on another PC
                    None if syncing => Ok(None),
                    None => volume.mkdir(&path).map(Some).map_err(core_err),
                };
            }
        }
    }
    Err(err(
        ErrorCode::Conflict,
        "no free folder name for the channel",
    ))
}

/// The names a channel's folder can take: its own, else told apart by ID.
fn folder_names(name: &str, chat: i64) -> [String; 2] {
    [name.to_owned(), format!("{name} ({chat})")]
}

/// The person's own top-level folders: imported views are read-only.
fn top_folders<S: telefs_core::storage::RemoteStorage>(
    volume: &Volume<S>,
) -> Result<Vec<telefs_core::catalog::Node>, ErrorBody> {
    Ok(volume
        .list("/")
        .map_err(core_err)?
        .into_iter()
        .filter(|node| node.kind == telefs_core::catalog::NodeKind::Dir && !node.readonly)
        .collect())
}
