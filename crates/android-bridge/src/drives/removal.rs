//! Taking a drive's password off, and opening a drive that has none any more: see
//! docs/rust/RECOVERY.md.

use super::{
    DriveRecord, HINT_FILE, Registry, Result, SyncState, cancellable, channel_of, lock,
    restore_error, write_atomic,
};
use crate::error::{BridgeError, ErrorCode};
use crate::runtime::{Cancellation, wait};
use std::path::Path;
use telefs_core::crypto::{KeyStore, MasterKey};
use telefs_core::error::CoreError;
use telefs_telegram::open_key::believes;
use telefs_telegram::secrets::SecretStore;
use telefs_telegram::snapshot::Head;
use telefs_telegram::storage::TelegramStorage;
use telefs_telegram::transport::Transport;
use tokio_util::sync::CancellationToken;

/// The drive's key, on a phone that knows its password was removed: this file is how it knows.
pub(super) const OPEN_KEY_FILE: &str = "open.key";

/// The key of the drive in `folder`, if its password was removed.
pub(super) fn open_key(folder: &Path) -> Result<Option<MasterKey>> {
    match std::fs::read(folder.join(OPEN_KEY_FILE)) {
        Ok(bytes) => Ok(Some(
            MasterKey::from_clear(&bytes).ok_or(ErrorCode::Integrity)?,
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(CoreError::Io(e).into()),
    }
}

impl<T: Transport> Registry<T> {
    /// Take the password off: old files stay sealed and open without it, new ones are not
    /// encrypted, and nothing is uploaded again. Only for a drive whose file list this phone
    /// publishes, with nothing left to send, and with the password typed.
    pub fn remove_password(
        &self,
        id: &str,
        store: &dyn KeyStore,
        secrets: &dyn SecretStore,
        password: &str,
        cancel: &Cancellation,
    ) -> Result<()> {
        let record = self.record(id)?;
        if !record.encrypted || record.password_removed {
            return Err(ErrorCode::WrongState.into());
        }
        // Also fetches the wrapped key on a phone that has not opened the drive.
        self.open(id, Some((store, password)), cancel)?;
        // The password is asked for, whether the drive was open or not.
        let token = cancel.token();
        let key = self.unlock(id, channel_of(&record), store, password, &token)?;
        if self.record(id)?.password_removed {
            return Err(ErrorCode::WrongState.into());
        }
        self.require_ours(&record, cancel)?;
        if !lock(&self.setting_up).insert(record.id.clone()) {
            return Err(ErrorCode::WrongState.into());
        }
        let published = self.publish_removal(&record, &key, cancel);
        lock(&self.setting_up).remove(&record.id);
        published?;
        self.forget_password_of(id, &key)?;
        self.forget_phone_secret(id, secrets)
    }

    /// Put the key in the drive's head, and see it there.
    fn publish_removal(
        &self,
        record: &DriveRecord,
        key: &MasterKey,
        cancel: &Cancellation,
    ) -> Result<()> {
        if self.sync_with(&record.id, None, true, cancel)? != SyncState::UpToDate {
            return Err(ErrorCode::WrongState.into());
        }
        let list = self.lists(channel_of(record));
        wait(cancellable(&cancel.token(), list.latest()))?.map_err(restore_error)?;
        if list.open_key_seen().as_ref() != Some(key) {
            return Err(ErrorCode::WrongState.into());
        }
        // Once more, so that the head with the hint and the recovery envelope is deleted.
        let _ = self.sync_with(&record.id, None, true, cancel);
        Ok(())
    }

    /// What this phone does once the channel has the drive's key in the clear: forget what
    /// belonged to the password, then keep the key. The key goes last, so that a stop before
    /// it has all of this done again.
    fn forget_password_of(&self, id: &str, key: &MasterKey) -> Result<()> {
        let folder = self.folder(id);
        for file in [HINT_FILE, super::recovery::RECOVERY_FILE] {
            match std::fs::remove_file(folder.join(file)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(CoreError::Io(e).into());
                }
                _ => {}
            }
        }
        write_atomic(&folder, OPEN_KEY_FILE, &key.to_clear())
            .map_err(|e| BridgeError::from(CoreError::Io(e)))?;
        self.update(id, |drive| drive.encrypted = true)?;
        if let Some(opened) = lock(&self.open).get_mut(id) {
            opened.volume.set_sealing(false);
            opened.key = Some(key.clone());
        }
        Ok(())
    }

    /// Take in that the channel says the drive's password was removed, if this phone may
    /// believe it. `known` is the drive's key when this phone has it. Returns the key; what
    /// cannot be checked now is not believed now.
    pub(super) fn learn_removal(
        &self,
        id: &str,
        storage: &TelegramStorage<T>,
        head: &Head,
        open: MasterKey,
        known: Option<&MasterKey>,
        cancel: &CancellationToken,
    ) -> Result<Option<MasterKey>> {
        let root = self.folder(id).join("vol");
        let checking = believes(storage, head, &open, known, &root);
        if !wait(cancellable(cancel, checking))?.unwrap_or(false) {
            return Ok(None);
        }
        self.forget_password_of(id, &open)?;
        Ok(Some(open))
    }

    /// Delete the phone's recovery secret of a drive that has no password.
    pub(super) fn forget_phone_secret(&self, id: &str, secrets: &dyn SecretStore) -> Result<()> {
        secrets.remove(&super::recovery::entry(id))?;
        Ok(())
    }
}
