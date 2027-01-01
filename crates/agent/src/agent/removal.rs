//! Taking a drive's password off this PC, and opening a drive that has none any more: see
//! docs/rust/RECOVERY.md. The field in the head and the order of the steps are the phone's.

use super::*;
use telefs_telegram::open_key::believes;

/// The drive's key, on a PC that knows its password was removed: this file is how it knows.
const OPEN_KEY_FILE: &str = "open.key";

/// Whether this PC knows that the drive's password was removed.
pub(super) fn removed(drive_dir: &Path) -> bool {
    drive_dir.join(OPEN_KEY_FILE).is_file()
}

/// The key of a drive whose password was removed, as this PC keeps it.
pub(super) fn open_key(drive_dir: &Path) -> Option<MasterKey> {
    MasterKey::from_clear(&std::fs::read(drive_dir.join(OPEN_KEY_FILE)).ok()?)
}

/// What this PC does once the channel has the drive's key in the clear: forget what belonged to
/// the password, then keep the key. The key goes last, so that a stop before it has all of this
/// done again.
fn forget_password_of(
    drive_dir: &Path,
    secrets: &dyn SecretStore,
    drive: &str,
    key: &MasterKey,
) -> Result<(), String> {
    for file in [HINT_FILE].into_iter().chain(recovery::FILES) {
        remove_if_present(&drive_dir.join(file)).map_err(|e| e.to_string())?;
    }
    for secret in [recovery::secret_key(drive), password_key(drive)] {
        secrets.remove(&secret).map_err(|e| e.to_string())?;
    }
    std::fs::create_dir_all(drive_dir).map_err(|e| e.to_string())?;
    write_file_atomically(&drive_dir.join(OPEN_KEY_FILE), &key.to_clear())
}

fn internal(e: impl std::fmt::Display) -> ErrorBody {
    err(ErrorCode::Internal, e.to_string())
}

impl<T: Transport> SnapCtx<T> {
    /// Take in that the head `store` just read says the password was removed, if it says so
    /// with the key this PC has. A drive that is open then sends in the clear from now on.
    pub(super) async fn learn_removal(
        &self,
        store: &SnapshotStore<T>,
        latest: Option<&(i32, Head)>,
    ) {
        let (Some((_, head)), Some(open), Some(known)) =
            (latest, store.open_key_seen(), self.key.as_ref())
        else {
            return;
        };
        if removed(&self.drive_dir) {
            return;
        }
        let believed = believes(&self.storage, head, &open, Some(known), &self.drive_dir);
        if !believed.await.unwrap_or(false) {
            return;
        }
        match forget_password_of(&self.drive_dir, &*self.secrets, &self.id, &open) {
            Ok(()) => self.volume.set_sealing(false),
            Err(e) => tracing::warn!("drive {}: {e}", self.id),
        }
    }

    async fn publish_clear(&self) -> Result<(), ErrorBody> {
        match self.publish_held(None, true).await.map_err(internal)? {
            SnapshotPublish::Published(_) => Ok(()),
            SnapshotPublish::Conflict(conflict) => {
                Err(err(ErrorCode::Conflict, conflict.message()))
            }
            SnapshotPublish::Postponed => Err(err(ErrorCode::Conflict, BACKUP_POSTPONED)),
        }
    }

    /// Put the key in the drive's head, and see it there. `lock` is held.
    async fn publish_removal(&self, key: &MasterKey) -> Result<(), ErrorBody> {
        self.publish_clear().await?;
        let store = SnapshotStore::new(self.storage.clone(), None);
        store.latest().await.map_err(internal)?;
        if store.open_key_seen().as_ref() != Some(key) {
            return Err(err(
                ErrorCode::Conflict,
                "the channel did not take the change; try again",
            ));
        }
        // Once more, so that the head with the hint and the recovery envelope is deleted.
        let _ = self.publish_clear().await;
        Ok(())
    }
}

impl<T: Transport, M: Mounter<TelegramStorage<T>>> Agent<T, M> {
    /// The key of a drive whose password was removed: what this PC keeps of it, else what the
    /// channel says, once it may be believed. Call with the drive's `run` released.
    pub(super) async fn clear_key(&self, d: &Drive<T>) -> Option<MasterKey> {
        let rec = lock(&d.rec).clone();
        let drive_dir = self.paths.drive_dir(&rec.id);
        if let Some(key) = open_key(&drive_dir) {
            return Some(key);
        }
        let storage = TelegramStorage::new(
            self.transport.clone(),
            Self::channel_of(&rec),
            StorageConfig::default(),
            CancellationToken::new(),
        );
        storage.configure_routes(&rec.folder_channels, &rec.known_channels);
        let store = SnapshotStore::new(storage.clone(), None);
        let (_, head) = store.latest().await.ok()??;
        let open = store.open_key_seen()?;
        let volume = self.paths.volume_dir(&rec.id);
        let known = d.run.lock().await.key.clone();
        let believed = believes(&storage, &head, &open, known.as_ref(), &volume).await;
        if !believed.unwrap_or(false) {
            return None;
        }
        if let Err(e) = forget_password_of(&drive_dir, &*self.secrets, &rec.id, &open) {
            tracing::warn!("drive {}: {e}", rec.id);
            return None;
        }
        // A drive added from another device is not marked encrypted here until now.
        if !rec.encrypted {
            lock(&d.rec).encrypted = true;
            if let Err(e) = self.save() {
                tracing::warn!("drive {}: {}", rec.id, e.message);
            }
        }
        Some(open)
    }

    /// Take a mounted drive's password off: old files stay sealed and open without it, new ones
    /// are not encrypted, and nothing is uploaded again.
    pub(super) async fn remove_password(
        &self,
        id: &str,
        password: &Secret,
    ) -> Result<ResponseBody, ErrorBody> {
        self.require_login()?;
        let d = self.need_drive(id)?;
        let _lifecycle = d.lifecycle.lock().await;
        let run = d.run.lock().await;
        self.ensure_available()?;
        let rec = lock(&d.rec).clone();
        let drive_dir = self.paths.drive_dir(id);
        if !rec.encrypted || removed(&drive_dir) {
            return Err(err(ErrorCode::Conflict, NO_PASSWORD));
        }
        // Asked for even when the drive is open or its password is remembered.
        let keys = FileKeyStore(drive_dir.join("key.bin"));
        let key = unlock_key(&keys, password.expose()).map_err(core_err)?;
        let ctx = self
            .snap_ctx(&d, &run)
            .ok_or_else(|| err(ErrorCode::Conflict, "the drive is not mounted"))?;
        // taken before `run` is released, so no stop can slip in between
        let _publishing = d.publishing.lock().await;
        drop(run);
        {
            // Held across the steps, so that no backup sees it half done.
            let _one = ctx.lock.lock().await;
            ctx.ensure_publisher().await?;
            ctx.publish_removal(&key).await?;
            forget_password_of(&drive_dir, &*self.secrets, id, &key).map_err(internal)?;
            ctx.volume.set_sealing(false);
        }
        self.emit_drive(&d).await;
        Ok(ResponseBody::Ack)
    }
}
