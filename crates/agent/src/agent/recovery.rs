//! Setting a new password without the old one on this PC: see docs/rust/RECOVERY.md. The
//! envelope in the head, the secrets and the order of the steps are the phone's.

use super::*;
use telefs_core::crypto::recovery::{
    PhoneHalf, PhoneSecret, RecoveryKey, needs_phone, open as open_envelope, seal, set_password,
};
use zeroize::Zeroizing;

/// The recovery envelope this PC publishes, empty for none: a copy of what the head holds, to put
/// back if an older release drops it.
const RECOVERY_FILE: &str = "recovery";
const HALF_LOST: &str =
    "this PC no longer has its half of the recovery; turn the requirement off and on again";
const BOTH_FIRST: &str = "turn off requiring both first";

/// The name of a drive's entry in the secret store: the master key, or this PC's half.
fn secret_key(drive: &str) -> String {
    format!("recovery-{drive}")
}

fn internal(e: impl std::fmt::Display) -> ErrorBody {
    err(ErrorCode::Internal, e.to_string())
}

fn kept(drive_dir: &Path) -> Result<Option<Vec<u8>>, String> {
    let file = drive_dir.join(RECOVERY_FILE);
    match std::fs::read(&file) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(unreadable(&file, &e)),
    }
}

fn keep(drive_dir: &Path, envelope: &[u8]) -> Result<(), String> {
    std::fs::create_dir_all(drive_dir).map_err(|e| e.to_string())?;
    write_file_atomically(&drive_dir.join(RECOVERY_FILE), envelope)
}

/// Drop the copy: the next head keeps whatever the channel's has.
pub(super) fn forget_copy(drive_dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(drive_dir.join(RECOVERY_FILE)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The envelope the next head gets (empty for none), `None` to leave the head's as it is.
/// `ours` is whether the head being replaced was posted by this PC, by this release or an older
/// one that drops the field. Over another's head this PC's copy follows it instead, so that a key
/// removed elsewhere never comes back.
pub(super) fn to_publish(
    drive_dir: &Path,
    posted: Option<&[u8]>,
    ours: bool,
) -> Result<Option<Vec<u8>>, String> {
    let Some(copy) = kept(drive_dir)? else {
        return Ok(None);
    };
    if ours {
        return Ok(Some(copy));
    }
    match posted {
        Some(envelope) => keep(drive_dir, envelope)?,
        None => forget_copy(drive_dir).map_err(|e| e.to_string())?,
    }
    Ok(None)
}

fn phone_secret(secrets: &dyn SecretStore, drive: &str) -> Result<Option<PhoneSecret>, ErrorBody> {
    let bytes = secrets.get(&secret_key(drive)).map_err(internal)?;
    let bytes = bytes.map(Zeroizing::new);
    bytes
        .map(|bytes| PhoneSecret::from_bytes(&bytes))
        .transpose()
        .map_err(core_err)
}

fn is_both(envelope: &[u8]) -> bool {
    matches!(needs_phone(envelope), Ok(true))
}

fn refused(error: CoreError) -> ErrorBody {
    match error {
        CoreError::BadPassword => err(
            ErrorCode::Locked,
            "that recovery key does not open this drive",
        ),
        CoreError::KeyUnavailable => err(
            ErrorCode::Locked,
            "this drive also needs the PC that was set up for it",
        ),
        CoreError::Integrity(_) => err(ErrorCode::Internal, "the drive's recovery data is damaged"),
        other => core_err(other),
    }
}

impl<T: Transport> SnapCtx<T> {
    /// Whether this PC may publish the drive's head. `lock` is held.
    async fn ensure_publisher(&self) -> Result<(), ErrorBody> {
        let store = SnapshotStore::new(self.storage.clone(), self.key.clone());
        let latest = store.latest().await.map_err(internal)?;
        match self.preserve_if_stale(latest).await.map_err(internal)? {
            None => Ok(()),
            Some(conflict) => Err(err(ErrorCode::Conflict, conflict.message())),
        }
    }

    async fn publish_envelope(&self, envelope: &[u8]) -> Result<(), ErrorBody> {
        match self.publish_held(Some(envelope)).await.map_err(internal)? {
            SnapshotPublish::Published(_) => Ok(()),
            SnapshotPublish::Conflict(conflict) => {
                Err(err(ErrorCode::Conflict, conflict.message()))
            }
            SnapshotPublish::Postponed => Err(err(ErrorCode::Conflict, BACKUP_POSTPONED)),
        }
    }

    /// Publish `envelope` in place of `previous` (empty for none), and keep it once the channel
    /// has it. Stopped before the end, the next backup puts `previous` back. `lock` is held.
    async fn publish_recovery(&self, previous: &[u8], envelope: &[u8]) -> Result<(), ErrorBody> {
        keep(&self.drive_dir, previous).map_err(internal)?;
        self.publish_envelope(envelope).await?;
        let store = SnapshotStore::new(self.storage.clone(), None);
        let posted = store.latest_with_recovery().await.map_err(internal)?;
        let posted = posted.and_then(|(_, envelope)| envelope);
        if posted.unwrap_or_default() != envelope {
            return Err(err(
                ErrorCode::Conflict,
                "the channel did not take the change; try again",
            ));
        }
        // Once more, so that the head with what was replaced is deleted.
        let _ = self.publish_envelope(envelope).await;
        keep(&self.drive_dir, envelope).map_err(internal)
    }
}

impl<T: Transport, M: Mounter<TelegramStorage<T>>> Agent<T, M> {
    /// The channel's head: whether it is encrypted, and its recovery envelope (empty for none).
    async fn posted_recovery(&self, rec: &DriveRecord) -> Result<(bool, Vec<u8>), ErrorBody> {
        let storage = TelegramStorage::new(
            self.transport.clone(),
            Self::channel_of(rec),
            StorageConfig::default(),
            CancellationToken::new(),
        );
        let store = SnapshotStore::new(storage, None);
        let latest = store.latest_with_recovery().await.map_err(internal)?;
        Ok(latest.map_or((false, Vec::new()), |((_, head), envelope)| {
            (head.encrypted, envelope.unwrap_or_default())
        }))
    }

    /// What the head's `posted` envelope and this PC can do: nothing is reported as on that the
    /// head does not carry.
    fn recovery_now(&self, id: &str, posted: &[u8]) -> Result<RecoveryInfo, ErrorBody> {
        // `None` without a usable envelope.
        let shape = needs_phone(posted).ok();
        let both = shape == Some(true);
        let this_pc = match phone_secret(&*self.secrets, id)? {
            Some(PhoneSecret::Master(_)) => !both,
            Some(PhoneSecret::Half(_)) => {
                let copy = kept(&self.paths.drive_dir(id)).map_err(internal)?;
                both && copy.as_deref() == Some(posted)
            }
            None => false,
        };
        Ok(RecoveryInfo {
            key: shape.is_some(),
            this_pc,
            both,
            unconfirmed: false,
        })
    }

    pub(super) async fn recovery_info(&self, id: &str) -> Result<ResponseBody, ErrorBody> {
        self.require_login()?;
        let d = self.need_drive(id)?;
        let rec = lock(&d.rec).clone();
        let (encrypted, posted) = self.posted_recovery(&rec).await?;
        // A drive added from another device is not marked encrypted here until it is unlocked.
        let info = if rec.encrypted || encrypted {
            self.recovery_now(id, &posted)?
        } else {
            RecoveryInfo::default()
        };
        Ok(ResponseBody::Recovery { info, key: None })
    }

    /// Change how a mounted drive's password can be recovered. Only the PC that publishes the
    /// drive's head sets it up, with its password and nothing left to upload.
    pub(super) async fn set_recovery(
        &self,
        id: &str,
        password: &Secret,
        change: RecoveryChange,
    ) -> Result<ResponseBody, ErrorBody> {
        self.require_login()?;
        let d = self.need_drive(id)?;
        let _lifecycle = d.lifecycle.lock().await;
        let run = d.run.lock().await;
        self.ensure_available()?;
        let rec = lock(&d.rec).clone();
        if !rec.encrypted {
            return Err(err(ErrorCode::Conflict, "the drive is not encrypted"));
        }
        let keys = FileKeyStore(self.paths.drive_dir(id).join("key.bin"));
        let master = unlock_key(&keys, password.expose()).map_err(core_err)?;
        let name = secret_key(id);

        // Taking this PC's secret away needs no head of its own; a damaged one goes too.
        if change == RecoveryChange::TrustThisPc(false) {
            drop(run);
            if matches!(
                phone_secret(&*self.secrets, id),
                Ok(Some(PhoneSecret::Half(_)))
            ) && is_both(&self.posted_recovery(&rec).await?.1)
            {
                return Err(err(ErrorCode::Conflict, BOTH_FIRST));
            }
            self.secrets.remove(&name).map_err(internal)?;
            return self.recovery_info(id).await;
        }

        let ctx = self
            .snap_ctx(&d, &run)
            .ok_or_else(|| err(ErrorCode::Conflict, "the drive is not mounted"))?;
        // taken before `run` is released, so no stop can slip in between
        let _publishing = d.publishing.lock().await;
        drop(run);
        // Held across the steps: a periodic backup between two of them would publish the copy.
        let _one = ctx.lock.lock().await;
        let queue = ctx.volume.stats().map_err(core_err)?.queue;
        if queue.pending_bytes != 0 || queue.failed_bytes != 0 || queue.unverified != 0 {
            return Err(err(
                ErrorCode::Conflict,
                "files are still uploading; change this after they finish",
            ));
        }
        let mut posted = self.posted_recovery(&rec).await?.1;
        let mut made = None;
        match change {
            RecoveryChange::NewKey => {
                let half = match (is_both(&posted), phone_secret(&*self.secrets, id)?) {
                    (false, _) => None,
                    (true, Some(PhoneSecret::Half(half))) => Some(half),
                    (true, _) => return Err(err(ErrorCode::Conflict, HALF_LOST)),
                };
                let key = RecoveryKey::new().map_err(core_err)?;
                let envelope =
                    seal(&master, &key, half.as_ref(), rec.channel_id).map_err(core_err)?;
                ctx.publish_recovery(&posted, &envelope).await?;
                posted = envelope;
                made = Some(key);
            }
            RecoveryChange::RemoveKey => {
                if is_both(&posted) {
                    return Err(err(ErrorCode::Conflict, BOTH_FIRST));
                }
                ctx.publish_recovery(&posted, &[]).await?;
                posted = Vec::new();
            }
            // Turning it off returned above. Nothing of it is published.
            RecoveryChange::TrustThisPc(_) => {
                ctx.ensure_publisher().await?;
                if !is_both(&posted) {
                    let secret = PhoneSecret::Master(master).to_bytes();
                    self.secrets.put(&name, &secret).map_err(internal)?;
                } else if !matches!(
                    phone_secret(&*self.secrets, id)?,
                    Some(PhoneSecret::Half(_))
                ) {
                    return Err(err(ErrorCode::Conflict, HALF_LOST));
                }
            }
            RecoveryChange::RequireBoth(on) => {
                let already = on == is_both(&posted)
                    && (!on
                        || matches!(
                            phone_secret(&*self.secrets, id)?,
                            Some(PhoneSecret::Half(_))
                        ));
                if !already {
                    let key = RecoveryKey::new().map_err(core_err)?;
                    let half = if on {
                        Some(PhoneHalf::new().map_err(core_err)?)
                    } else {
                        None
                    };
                    let envelope =
                        seal(&master, &key, half.as_ref(), rec.channel_id).map_err(core_err)?;
                    if let Some(half) = half {
                        // Saved first, as the envelope is of no use without it; it takes the
                        // place of the master key, and is put back if the channel does not get
                        // the envelope.
                        let before = self.secrets.get(&name).map_err(internal)?;
                        let before = before.map(Zeroizing::new);
                        let secret = PhoneSecret::Half(half).to_bytes();
                        self.secrets.put(&name, &secret).map_err(internal)?;
                        if let Err(error) = ctx.publish_recovery(&posted, &envelope).await {
                            match before {
                                Some(before) => self.secrets.put(&name, &before),
                                None => self.secrets.remove(&name),
                            }
                            .map_err(internal)?;
                            return Err(error);
                        }
                    } else {
                        ctx.publish_recovery(&posted, &envelope).await?;
                        // After: until the channel has the new key, this PC alone is not enough.
                        let secret = PhoneSecret::Master(master).to_bytes();
                        self.secrets.put(&name, &secret).map_err(internal)?;
                    }
                    posted = envelope;
                    made = Some(key);
                }
            }
        }
        Ok(ResponseBody::Recovery {
            // nothing may fail once a key was made: this answer is the only time it is shown
            info: self.recovery_now(id, &posted).unwrap_or_default(),
            key: made.map(|key| Secret::new(key.text().as_str())),
        })
    }

    /// Set a new password without the old one, with a recovery key, this PC (`typed` is `None`)
    /// or both, and unlock the drive with it. The next backup takes it to the channel.
    pub(super) async fn recover_drive(
        &self,
        id: &str,
        typed: Option<&Secret>,
        new: &Secret,
    ) -> Result<ResponseBody, ErrorBody> {
        if new.expose().chars().count() < 6 {
            return Err(err(
                ErrorCode::BadRequest,
                "a password needs at least 6 characters",
            ));
        }
        let key = typed
            .map(|typed| RecoveryKey::parse(typed.expose()))
            .transpose()
            .map_err(|_| err(ErrorCode::BadRequest, "this is not a recovery key"))?;
        let d = self.need_drive(id)?;
        let _lifecycle = d.lifecycle.lock().await;
        let rec = lock(&d.rec).clone();
        let drive_dir = self.paths.drive_dir(id);
        let posted = self.posted_recovery(&rec).await;
        if !rec.encrypted && !posted.clone()?.0 {
            return Err(err(ErrorCode::Conflict, "the drive is not encrypted"));
        }
        let secret = phone_secret(&*self.secrets, id);
        let master = match key {
            Some(key) => {
                let half = match secret {
                    Ok(Some(PhoneSecret::Half(half))) => Some(half),
                    _ => None,
                };
                // The channel's envelope, then this PC's copy: an older release drops the first.
                let copy = kept(&drive_dir).map_err(internal)?;
                let envelopes = posted.as_ref().ok().map(|(_, envelope)| envelope);
                let mut opened = None;
                let mut error = None;
                for envelope in envelopes
                    .into_iter()
                    .chain(copy.as_ref())
                    .filter(|envelope| !envelope.is_empty())
                {
                    match open_envelope(envelope, &key, half.as_ref(), rec.channel_id) {
                        Ok(master) => {
                            opened = Some(master);
                            break;
                        }
                        Err(e) => {
                            error.get_or_insert(e);
                        }
                    }
                }
                match (opened, error) {
                    (Some(master), _) => master,
                    (None, Some(error)) => return Err(refused(error)),
                    (None, None) => {
                        posted?;
                        return Err(err(
                            ErrorCode::NotFound,
                            "no recovery key is set up for this drive",
                        ));
                    }
                }
            }
            None => match secret? {
                Some(PhoneSecret::Master(master)) => master,
                _ => {
                    return Err(err(
                        ErrorCode::Locked,
                        "this PC cannot set a new password by itself",
                    ));
                }
            },
        };
        let mut run = d.run.lock().await;
        self.ensure_available()?;
        if run.active() {
            return Err(err(
                ErrorCode::Conflict,
                "unmount the drive before setting a new password",
            ));
        }
        let keys = FileKeyStore(drive_dir.join("key.bin"));
        // One file, written aside and renamed: until then the old password opens the drive.
        set_password(&keys, &master, new.expose(), self.timings.kdf).map_err(core_err)?;
        // The old password's hint goes with it.
        keep_hint(&drive_dir, "")?;
        run.key = Some(master);
        drop(run);
        if !rec.encrypted {
            lock(&d.rec).encrypted = true;
            self.save()?;
        }
        self.remember_password(&d, new);
        self.emit_drive(&d).await;
        Ok(ResponseBody::Drive(self.info(&d).await))
    }

    /// Take this PC's recovery secret away with the drive, its encryption or the sign-in.
    /// `keep_half` leaves a half: it opens nothing alone, and only a new set-up brings it back.
    pub(super) fn forget_recovery(&self, id: &str, keep_half: bool) -> Result<(), ErrorBody> {
        if keep_half
            && matches!(
                phone_secret(&*self.secrets, id),
                Ok(Some(PhoneSecret::Half(_)))
            )
        {
            return Ok(());
        }
        self.secrets.remove(&secret_key(id)).map_err(internal)
    }
}
