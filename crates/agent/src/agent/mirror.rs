//! Folders as private channels, both ways: a new top-level folder gets a private channel, and a
//! private channel created in Telegram shows up as a folder. Opt-in per drive and off until the
//! person turns it on; only what appears afterwards is mirrored.

use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use telefs_telegram::channel::VolumeMarker;

/// What already existed when mirroring was turned on, plus what it has handled since. The file
/// being there is what "on" means.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Mirrored {
    folders: BTreeSet<u64>,
    channels: BTreeSet<i64>,
    /// Folders named after a channel: that name is not pushed back as the channel's title.
    #[serde(default)]
    titles: BTreeMap<u64, String>,
}

pub(super) fn keeps_title(file: &Path, folder: u64, name: &str) -> bool {
    read(file).is_some_and(|state| state.titles.get(&folder).is_some_and(|kept| kept == name))
}

fn read(file: &Path) -> Option<Mirrored> {
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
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
            .and_then(|bytes| std::fs::write(&tmp, bytes).map_err(|e| e.to_string()))
            .and_then(|()| std::fs::rename(&tmp, &path).map_err(|e| e.to_string()))
            .map_err(|e| err(ErrorCode::Internal, e))
    }

    pub(super) fn folder_mirroring(&self, id: &str) -> Result<ResponseBody, ErrorBody> {
        self.need_drive(id)?;
        Ok(ResponseBody::FolderMirroring {
            drive: id.to_owned(),
            enabled: self.mirror_file(id).exists(),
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
        } else if !self.mirror_file(id).exists() {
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
        let file = self.mirror_file(&id);
        let _mirroring = self.mirroring.lock().await;
        let Some(mut state) = read(&file) else {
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

        // Folder → channel. What is handled is recorded before it is acted on: stopped half
        // way, nothing is created twice.
        for folder in top_folders(&volume)? {
            if state.folders.contains(&folder.id) {
                continue;
            }
            let mapped = lock(&drive.rec)
                .folder_channels
                .values()
                .any(|route| route.node_id == Some(folder.id));
            if mapped {
                state.folders.insert(folder.id);
                self.save_mirrored(&id, &state)?;
                continue;
            }
            let channel = self
                .transport
                .create_channel(&folder.name, "")
                .await
                .map_err(failed)?
                .channel;
            let dialog_id = self.transport.dialog_id(channel);
            state.folders.insert(folder.id);
            state.channels.insert(dialog_id);
            self.save_mirrored(&id, &state)?;
            let route = ChannelRoute {
                dialog_id,
                channel,
                node_id: Some(folder.id),
            };
            self.apply_folder_route(drive, &folder, &folder.name, Some(route))
                .await?;
        }
        if !discover {
            return Ok(());
        }

        // Channel → folder.
        for chat in self.transport.private_channels().await.map_err(failed)? {
            let Some(channel) = chat.channel else {
                continue;
            };
            if state.channels.contains(&chat.id) || self.channel_in_use(channel) {
                continue;
            }
            let about = self
                .transport
                .channel_about(channel)
                .await
                .map_err(failed)?;
            // another PC's drive storage is not a folder
            if VolumeMarker::parse(&about).is_none() {
                let folder = folder_for(&volume, &drive.rec, &chat)?;
                state.folders.insert(folder.id);
                state.titles.insert(folder.id, folder.name.clone());
                state.channels.insert(chat.id);
                self.save_mirrored(&id, &state)?;
                let route = ChannelRoute {
                    dialog_id: chat.id,
                    channel,
                    node_id: Some(folder.id),
                };
                self.apply_folder_route(drive, &folder, &folder.name, Some(route))
                    .await?;
            } else {
                state.channels.insert(chat.id);
                self.save_mirrored(&id, &state)?;
            }
        }
        Ok(())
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

/// The folder for a channel: a free folder of that name, else a new one, told apart by ID.
fn folder_for<S: telefs_core::storage::RemoteStorage>(
    volume: &Volume<S>,
    rec: &Mutex<DriveRecord>,
    chat: &telefs_telegram::transport::DialogInfo,
) -> Result<telefs_core::catalog::Node, ErrorBody> {
    let name = safe_remote_file_name(&chat.title, chat.id);
    let free = |node: &telefs_core::catalog::Node| {
        node.kind == telefs_core::catalog::NodeKind::Dir
            && !node.readonly
            && !lock(rec)
                .folder_channels
                .values()
                .any(|route| route.node_id == Some(node.id))
    };
    for name in [name.clone(), format!("{name} ({})", chat.id)] {
        let path = format!("/{name}");
        match volume.stat(&path) {
            Ok(node) if free(&node) => return Ok(node),
            Ok(_) => {}
            Err(_) => {
                volume.mkdir(&path).map_err(core_err)?;
                return volume.stat(&path).map_err(core_err);
            }
        }
    }
    Err(err(
        ErrorCode::Conflict,
        "no free folder name for the channel",
    ))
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
