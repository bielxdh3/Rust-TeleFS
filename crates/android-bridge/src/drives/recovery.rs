//! Setting a new password without the old one: see docs/rust/RECOVERY.md.

use super::{
    DriveRecord, Registry, Result, SyncState, cancellable, head_is_ours, lock, removal,
    restore_error, write_atomic,
};
use crate::error::ErrorCode;
use crate::runtime::{Cancellation, wait};
use std::path::Path;
use telefs_core::crypto::recovery::{
    PhoneHalf, PhoneSecret, RecoveryKey, needs_phone, open as open_envelope, seal, set_password,
};
use telefs_core::crypto::{KdfParams, KeyStore, MasterKey, unlock_key};
use telefs_core::error::CoreError;
use telefs_telegram::secrets::SecretStore;
use telefs_telegram::snapshot::SnapshotStore;
use telefs_telegram::transport::{ChannelRef, Transport};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

/// The recovery envelope this phone publishes, empty for none: a copy of what the head holds,
/// to put back if an older release drops it.
pub(super) const RECOVERY_FILE: &str = "recovery";

/// What of a drive can set a new password without the old one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, uniffi::Record)]
pub struct Recovery {
    /// A recovery key does.
    pub key: bool,
    /// This phone does, or takes part.
    pub this_phone: bool,
    /// Only the two together do.
    pub both: bool,
}

/// The envelope to publish from `folder`; `None` leaves the head's as it is.
pub(super) fn kept(folder: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(folder.join(RECOVERY_FILE)) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(CoreError::Io(e).into()),
    }
}

fn keep(folder: &Path, envelope: &[u8]) -> Result<()> {
    write_atomic(folder, RECOVERY_FILE, envelope).map_err(|e| CoreError::Io(e).into())
}

/// The name of the drive's entry in the phone's secret store.
pub(super) fn entry(id: &str) -> String {
    format!("recovery:{id}")
}

fn phone_secret(secrets: &dyn SecretStore, id: &str) -> Result<Option<PhoneSecret>> {
    let bytes = secrets.get(&entry(id))?.map(Zeroizing::new);
    Ok(bytes
        .map(|bytes| PhoneSecret::from_bytes(&bytes))
        .transpose()?)
}

fn is_both(envelope: &[u8]) -> bool {
    matches!(needs_phone(envelope), Ok(true))
}

fn channel_of(record: &DriveRecord) -> ChannelRef {
    ChannelRef {
        id: record.channel_id,
        access_hash: record.access_hash,
    }
}

impl<T: Transport> Registry<T> {
    /// What the channel's head and this phone can do now: nothing is reported as on that the
    /// head does not carry.
    pub fn recovery(
        &self,
        id: &str,
        secrets: &dyn SecretStore,
        cancel: &Cancellation,
    ) -> Result<Recovery> {
        let record = self.record(id)?;
        if record.password_removed {
            // One learned from another device still has this phone's secret.
            self.forget_phone_secret(id, secrets)?;
        }
        if !record.encrypted || record.password_removed {
            return Ok(Recovery::default());
        }
        let posted = self.posted_recovery(&record, &cancel.token())?;
        // `None` without a usable envelope.
        let shape = needs_phone(&posted).ok();
        let both = shape == Some(true);
        // An entry that cannot be read is no reason to hide the recovery key.
        let this_phone = match phone_secret(secrets, id).ok().flatten() {
            Some(PhoneSecret::Master(_)) => !both,
            Some(PhoneSecret::Half(_)) => both && kept(&self.folder(id))? == Some(posted),
            None => false,
        };
        Ok(Recovery {
            key: shape.is_some(),
            this_phone,
            both,
        })
    }

    /// Whether this phone holds half of a required pair, from what it has here alone: asked
    /// before the drive is removed, which destroys it, with or without the channel.
    pub fn holds_half(&self, id: &str, secrets: &dyn SecretStore) -> Result<bool> {
        // A drive without a password has nothing to recover, and no half to lose.
        if removal::open_key(&self.folder(id))?.is_some() {
            return Ok(false);
        }
        if !matches!(phone_secret(secrets, id)?, Some(PhoneSecret::Half(_))) {
            return Ok(false);
        }
        // Without a copy there is nothing to tell a half that was given up by.
        Ok(kept(&self.folder(id))?.is_none_or(|envelope| is_both(&envelope)))
    }

    /// Make a recovery key, in place of any before, and return it to be shown once. While both
    /// are required it still needs this phone.
    pub fn new_recovery_key(
        &self,
        id: &str,
        store: &dyn KeyStore,
        secrets: &dyn SecretStore,
        password: &str,
        cancel: &Cancellation,
    ) -> Result<Zeroizing<String>> {
        let (record, master) = self.master(id, store, password, cancel)?;
        let current = self.publisher(&record, cancel)?;
        let half = if is_both(&current) {
            match phone_secret(secrets, id)? {
                Some(PhoneSecret::Half(half)) => Some(half),
                _ => return Err(ErrorCode::KeyUnavailable.into()),
            }
        } else {
            None
        };
        let key = RecoveryKey::new()?;
        let envelope = seal(&master, &key, half.as_ref(), record.channel_id)?;
        self.publish_recovery(&record, &current, &envelope, cancel)?;
        Ok(key.text())
    }

    /// Let this phone set a new password by itself, or stop. Nothing of it is published. While
    /// both are required, that has to be turned off before the phone can be.
    pub fn trust_this_phone(
        &self,
        id: &str,
        store: &dyn KeyStore,
        secrets: &dyn SecretStore,
        password: &str,
        on: bool,
        cancel: &Cancellation,
    ) -> Result<()> {
        let (record, master) = self.master(id, store, password, cancel)?;
        if on {
            let current = self.publisher(&record, cancel)?;
            if is_both(&current) {
                // Already part of it, or the half is gone and only a new set-up brings it back.
                return match phone_secret(secrets, id)? {
                    Some(PhoneSecret::Half(_)) => Ok(()),
                    _ => Err(ErrorCode::WrongState.into()),
                };
            }
            secrets.put(&entry(id), &PhoneSecret::Master(master).to_bytes())?;
            return Ok(());
        }
        // Taking a secret away needs no head of this phone's; a damaged one goes too.
        // The copy kept here counts too: it opens with the half, and the next sync puts it back
        // in a head that lost it.
        if matches!(phone_secret(secrets, id), Ok(Some(PhoneSecret::Half(_))))
            && (kept(&self.folder(id))?.is_some_and(|envelope| is_both(&envelope))
                || is_both(&self.posted_recovery(&record, &cancel.token())?))
        {
            return Err(ErrorCode::WrongState.into());
        }
        secrets.remove(&entry(id))?;
        Ok(())
    }

    /// Require the recovery key and this phone together, or either alone. Returns the new
    /// recovery key when one had to be made.
    pub fn require_both(
        &self,
        id: &str,
        store: &dyn KeyStore,
        secrets: &dyn SecretStore,
        password: &str,
        on: bool,
        cancel: &Cancellation,
    ) -> Result<Option<Zeroizing<String>>> {
        let (record, master) = self.master(id, store, password, cancel)?;
        let current = self.publisher(&record, cancel)?;
        let already = on == is_both(&current)
            && (!on || matches!(phone_secret(secrets, id)?, Some(PhoneSecret::Half(_))));
        if already {
            return Ok(None);
        }
        let key = RecoveryKey::new()?;
        let half = if on { Some(PhoneHalf::new()?) } else { None };
        let envelope = seal(&master, &key, half.as_ref(), record.channel_id)?;
        match half {
            Some(half) => {
                // Saved first, as the envelope is of no use without it; it takes the place of
                // the master key, and is put back if the channel does not get the envelope.
                let name = entry(id);
                let before = secrets.get(&name)?.map(Zeroizing::new);
                secrets.put(&name, &PhoneSecret::Half(half).to_bytes())?;
                if let Err(error) = self.publish_recovery(&record, &current, &envelope, cancel) {
                    match before {
                        Some(before) => secrets.put(&name, &before)?,
                        None => secrets.remove(&name)?,
                    }
                    return Err(error);
                }
            }
            None => {
                self.publish_recovery(&record, &current, &envelope, cancel)?;
                // After: until the channel has the new key, this phone alone is not enough. An
                // error now would lose the new key unshown, with the old pair already over: the
                // phone is then just not trusted, as `recovery` reports.
                let _ = secrets.put(&entry(id), &PhoneSecret::Master(master).to_bytes());
            }
        }
        Ok(Some(key.text()))
    }

    /// Take the recovery key out of the channel.
    pub fn remove_recovery_key(
        &self,
        id: &str,
        store: &dyn KeyStore,
        password: &str,
        cancel: &Cancellation,
    ) -> Result<()> {
        let (record, _) = self.master(id, store, password, cancel)?;
        let current = self.publisher(&record, cancel)?;
        if is_both(&current) {
            return Err(ErrorCode::WrongState.into());
        }
        self.publish_recovery(&record, &current, &[], cancel)
    }

    /// Set a new password without the old one, with a recovery key, this phone (`key` is `None`)
    /// or both. It is in use on this phone once saved here; `true` when the channel has it too,
    /// which on a phone that publishes the drive otherwise happens at the next sync.
    pub fn recover(
        &self,
        id: &str,
        store: &dyn KeyStore,
        secrets: &dyn SecretStore,
        key: Option<&str>,
        new_password: &str,
        cancel: &Cancellation,
    ) -> Result<bool> {
        let record = self.encrypted(id)?;
        if new_password.chars().count() < 6 {
            return Err(ErrorCode::BadPassword.into());
        }
        let token = cancel.token();
        let phone = phone_secret(secrets, id);
        let master = match key {
            Some(typed) => {
                let half = match phone {
                    Ok(Some(PhoneSecret::Half(half))) => Some(half),
                    _ => None,
                };
                self.master_from_key(&record, typed, half.as_ref(), &token)?
            }
            None => match phone? {
                Some(PhoneSecret::Master(master)) => master,
                _ => return Err(ErrorCode::KeyUnavailable.into()),
            },
        };
        {
            let _one = lock(&self.deriving);
            set_password(store, &master, new_password, KdfParams::default())?;
        }
        // The old password's hint goes with it.
        self.keep_hint(id, "")?;
        let envelope = store.load()?;
        if let Some(opened) = lock(&self.open).get_mut(id) {
            opened.envelope.clone_from(&envelope);
        }
        // What follows only takes the new password to the channel.
        if self.open(id, Some((store, new_password)), cancel).is_ok() {
            let _ = self.sync(id, cancel);
        }
        let head = self.head(channel_of(&record), &token).ok().flatten();
        Ok(head.is_some_and(|(_, head)| head.key_envelope == envelope))
    }

    fn encrypted(&self, id: &str) -> Result<DriveRecord> {
        let record = self.record(id)?;
        if !record.encrypted || record.password_removed {
            return Err(ErrorCode::WrongState.into());
        }
        Ok(record)
    }

    /// The drive's master key, if `password` is its password. Every set-up starts here.
    fn master(
        &self,
        id: &str,
        store: &dyn KeyStore,
        password: &str,
        cancel: &Cancellation,
    ) -> Result<(DriveRecord, MasterKey)> {
        let record = self.encrypted(id)?;
        // Also fetches the wrapped key on a phone that has not opened the drive.
        self.open(id, Some((store, password)), cancel)?;
        // The open may have found the password removed on another device.
        self.encrypted(id)?;
        let _one = lock(&self.deriving);
        Ok((record, unlock_key(store, password)?))
    }

    /// The envelope of the channel's head, empty for none.
    fn posted_recovery(&self, record: &DriveRecord, cancel: &CancellationToken) -> Result<Vec<u8>> {
        Ok(self.posted_head(record, cancel)?.0)
    }

    /// [`Registry::posted_recovery`], and whether that head is this phone's (or there is none).
    fn posted_head(
        &self,
        record: &DriveRecord,
        cancel: &CancellationToken,
    ) -> Result<(Vec<u8>, bool)> {
        let storage = self.storage(
            channel_of(record),
            &self.volume_config(),
            CancellationToken::new(),
        );
        let store = SnapshotStore::new(storage, None);
        let latest = wait(cancellable(cancel, store.latest_with_recovery()))?;
        let latest = latest.map_err(restore_error)?;
        let (head, envelope) = latest.map_or((None, None), |(head, it)| (Some(head), it));
        let ours = head_is_ours(&self.folder(&record.id), head.as_ref());
        Ok((envelope.unwrap_or_default(), ours))
    }

    /// Only the phone that publishes the drive's head sets recovery up, and with nothing left
    /// to send. Returns the envelope the head has.
    fn publisher(&self, record: &DriveRecord, cancel: &Cancellation) -> Result<Vec<u8>> {
        self.require_ours(record, cancel)?;
        if self.sync(&record.id, cancel)? != SyncState::UpToDate {
            return Err(ErrorCode::WrongState.into());
        }
        self.posted_recovery(record, &cancel.token())
    }

    /// [`Registry::replace_recovery`], with other syncs of the drive held off meanwhile.
    fn publish_recovery(
        &self,
        record: &DriveRecord,
        previous: &[u8],
        envelope: &[u8],
        cancel: &Cancellation,
    ) -> Result<()> {
        if !lock(&self.setting_up).insert(record.id.clone()) {
            return Err(ErrorCode::WrongState.into());
        }
        let replaced = self.replace_recovery(record, previous, envelope, cancel);
        lock(&self.setting_up).remove(&record.id);
        replaced
    }

    /// Publish `envelope` in place of `previous`, and keep it once the channel has it.
    fn replace_recovery(
        &self,
        record: &DriveRecord,
        previous: &[u8],
        envelope: &[u8],
        cancel: &Cancellation,
    ) -> Result<()> {
        let folder = self.folder(&record.id);
        // Cut short before the end, the next sync puts this back.
        keep(&folder, previous)?;
        self.sync_with(&record.id, Some(envelope), false, cancel)?;
        if self.posted_recovery(record, &cancel.token())? != envelope {
            return Err(ErrorCode::WrongState.into());
        }
        // Once more, so that the head with what was replaced is deleted.
        let _ = self.sync_with(&record.id, Some(envelope), false, cancel);
        keep(&folder, envelope)
    }

    fn master_from_key(
        &self,
        record: &DriveRecord,
        typed: &str,
        half: Option<&PhoneHalf>,
        cancel: &CancellationToken,
    ) -> Result<MasterKey> {
        let key = RecoveryKey::parse(typed)?;
        // The channel's envelope, then this phone's copy: an older release drops the first. Not
        // over another device's head, where a replaced or removed key stays so.
        let posted = self.posted_head(record, cancel);
        let copy = match posted {
            Ok((_, false)) => None,
            _ => kept(&self.folder(&record.id))?,
        };
        let mut refused = None;
        let envelopes = posted.as_ref().ok().map(|(envelope, _)| envelope);
        let envelopes = envelopes.into_iter().chain(copy.as_ref());
        for envelope in envelopes.filter(|envelope| !envelope.is_empty()) {
            match open_envelope(envelope, &key, half, record.channel_id) {
                Ok(master) => return Ok(master),
                Err(error) => {
                    refused.get_or_insert(error);
                }
            }
        }
        match refused {
            Some(error) => Err(error.into()),
            None => {
                posted?;
                Err(ErrorCode::NotFound.into())
            }
        }
    }
}
