//! Setting a new password without the old one on this PC: see docs/rust/RECOVERY.md. The
//! envelope in the head, the secrets and the order of the steps are the phone's.

use super::*;
use telefs_core::crypto::recovery::{
    PhoneHalf, PhoneSecret, RecoveryKey, needs_phone, open as open_envelope, seal, set_password,
};
use zeroize::{Zeroize, Zeroizing};

/// The recovery envelope this PC publishes, empty for none: a copy of what the head holds, to put
/// back if an older release drops it.
const RECOVERY_FILE: &str = "recovery";
/// Which envelopes were sealed with the half this PC holds, a hash a line: a half that another
/// device has replaced opens none of the channel's.
const HALF_FILE: &str = "recovery-half";
/// The envelopes of keys made here that nobody has said they wrote down, a hash a line.
const UNSEEN_FILE: &str = "recovery-unseen";
/// What this PC keeps of a drive's recovery, all of which goes with the password.
pub(super) const FILES: [&str; 3] = [RECOVERY_FILE, HALF_FILE, UNSEEN_FILE];
const HALF_LOST: &str =
    "this PC no longer has its half of the recovery; turn the requirement off and on again";
const BOTH_FIRST: &str = "turn off requiring both first";

/// The name of a drive's entry in the secret store: the master key, or this PC's half.
pub(super) fn secret_key(drive: &str) -> String {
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
    remove_if_present(&drive_dir.join(RECOVERY_FILE))
}

fn tag(parts: &[&[u8]]) -> String {
    let mut hash = blake3::Hasher::new_derive_key("telefs-recovery-tag-v1");
    for part in parts {
        hash.update(part);
    }
    let tag = hash.finalize().to_hex().to_string();
    // one of the parts is this PC's half
    hash.zeroize();
    tag
}

fn listed(drive_dir: &Path, file: &str, tag: &str) -> bool {
    std::fs::read_to_string(drive_dir.join(file))
        .is_ok_and(|list| list.lines().any(|line| line == tag))
}

fn list(drive_dir: &Path, file: &str, tag: &str) -> Result<(), String> {
    std::fs::create_dir_all(drive_dir).map_err(|e| e.to_string())?;
    let file = drive_dir.join(file);
    let mut lines = match std::fs::read_to_string(&file) {
        Ok(lines) => lines,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(unreadable(&file, &e)),
    };
    lines.push_str(tag);
    lines.push('\n');
    write_file_atomically(&file, lines.as_bytes())
}

/// Whether `envelope` was sealed with the half `secret` stores.
fn half_fits(drive_dir: &Path, secret: &[u8], envelope: &[u8]) -> bool {
    listed(drive_dir, HALF_FILE, &tag(&[secret, envelope]))
}

fn unseen(drive_dir: &Path, envelope: &[u8]) -> bool {
    !envelope.is_empty() && listed(drive_dir, UNSEEN_FILE, &tag(&[envelope]))
}

/// Whether the head `head` was posted by this PC, by this release or an older one that drops the
/// field: its catalog is recorded then, which one only followed through sync has not.
pub(super) fn head_is_ours(cursor_file: &Path, head: Option<i32>) -> Result<bool, String> {
    let cursor = load_snapshot_cursor(cursor_file)?;
    Ok(head.is_none() || cursor.head_message_id == head && cursor.catalog_hash.is_some())
}

/// What the channel's head says of a drive.
#[derive(Clone)]
struct Posted {
    encrypted: bool,
    /// Its recovery envelope, empty for none.
    envelope: Vec<u8>,
    ours: bool,
}

/// The envelope the next head gets (empty for none), `None` to leave the head's as it is.
/// `ours` is [`head_is_ours`] of the head being replaced. Over another's head this PC's copy
/// follows it instead, so that a key removed elsewhere never comes back.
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
    pub(super) async fn ensure_publisher(&self) -> Result<(), ErrorBody> {
        let store = SnapshotStore::new(self.storage.clone(), self.key.clone());
        let latest = store.latest().await.map_err(internal)?;
        match self.preserve_if_stale(latest).await.map_err(internal)? {
            None => Ok(()),
            Some(conflict) => Err(err(ErrorCode::Conflict, conflict.message())),
        }
    }

    async fn publish_envelope(&self, envelope: &[u8]) -> Result<(), ErrorBody> {
        let published = self.publish_held(Some(envelope), false).await;
        match published.map_err(internal)? {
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
    async fn posted_recovery(&self, rec: &DriveRecord) -> Result<Posted, ErrorBody> {
        let storage = TelegramStorage::new(
            self.transport.clone(),
            Self::channel_of(rec),
            StorageConfig::default(),
            CancellationToken::new(),
        );
        let store = SnapshotStore::new(storage, None);
        let latest = store.latest_with_recovery().await.map_err(internal)?;
        let head = latest.as_ref().map(|((id, _), _)| *id);
        let cursor = self.paths.drive_dir(&rec.id).join(BACKUP_CURSOR);
        let ours = head_is_ours(&cursor, head).map_err(internal)?;
        let (encrypted, envelope) = latest.map_or((false, None), |((_, head), envelope)| {
            (head.encrypted, envelope)
        });
        Ok(Posted {
            encrypted,
            envelope: envelope.unwrap_or_default(),
            ours,
        })
    }

    /// The envelope the channel will carry after the next backup: over this PC's own head its
    /// copy is published again, which an older release may have dropped meanwhile.
    fn standing(&self, id: &str, posted: &Posted) -> Result<Vec<u8>, ErrorBody> {
        let copy = if posted.ours {
            kept(&self.paths.drive_dir(id)).map_err(internal)?
        } else {
            None
        };
        Ok(copy.unwrap_or_else(|| posted.envelope.clone()))
    }

    /// This PC's half, if `envelope` was sealed with it.
    fn fitting_half(&self, id: &str, envelope: &[u8]) -> Result<Option<PhoneHalf>, ErrorBody> {
        let bytes = self.secrets.get(&secret_key(id)).map_err(internal)?;
        let Some(bytes) = bytes.map(Zeroizing::new) else {
            return Ok(None);
        };
        Ok(match PhoneSecret::from_bytes(&bytes).map_err(core_err)? {
            PhoneSecret::Half(half) if half_fits(&self.paths.drive_dir(id), &bytes, envelope) => {
                Some(half)
            }
            _ => None,
        })
    }

    /// What the head's `posted` envelope and this PC can do: nothing is reported as on that the
    /// head does not carry.
    fn recovery_now(&self, id: &str, posted: &[u8]) -> Result<RecoveryInfo, ErrorBody> {
        // `None` without a usable envelope.
        let shape = needs_phone(posted).ok();
        let both = shape == Some(true);
        let this_pc = match phone_secret(&*self.secrets, id)? {
            Some(PhoneSecret::Master(_)) => !both,
            Some(PhoneSecret::Half(_)) => both && self.fitting_half(id, posted)?.is_some(),
            None => false,
        };
        Ok(RecoveryInfo {
            key: shape.is_some(),
            this_pc,
            both,
            unconfirmed: unseen(&self.paths.drive_dir(id), posted),
        })
    }

    pub(super) async fn recovery_info(&self, id: &str) -> Result<ResponseBody, ErrorBody> {
        self.require_login()?;
        let d = self.need_drive(id)?;
        let rec = lock(&d.rec).clone();
        let posted = self.posted_recovery(&rec).await?;
        // A drive added from another device is not marked encrypted here until it is unlocked.
        let removed = removal::removed(&self.paths.drive_dir(id));
        let info = if !removed && (rec.encrypted || posted.encrypted) {
            self.recovery_now(id, &posted.envelope)?
        } else {
            RecoveryInfo::default()
        };
        Ok(ResponseBody::Recovery { info, key: None })
    }

    /// Whether this PC holds half of a required pair, from what it has here alone: asked before
    /// the drive is removed, with or without the channel.
    pub(super) fn recovery_held(&self, id: &str) -> Result<ResponseBody, ErrorBody> {
        self.need_drive(id)?;
        let drive_dir = self.paths.drive_dir(id);
        let bytes = self.secrets.get(&secret_key(id)).map_err(internal)?;
        let bytes = bytes.map(Zeroizing::new);
        let held = match bytes.as_deref() {
            Some(bytes) if matches!(PhoneSecret::from_bytes(bytes), Ok(PhoneSecret::Half(_))) => {
                // without a copy there is nothing to tell a replaced half by
                let copy = kept(&drive_dir).map_err(internal)?;
                copy.is_none_or(|copy| half_fits(&drive_dir, bytes, &copy))
            }
            _ => false,
        };
        let info = RecoveryInfo {
            key: held,
            this_pc: held,
            both: held,
            unconfirmed: false,
        };
        Ok(ResponseBody::Recovery { info, key: None })
    }

    /// The person wrote down the key they were shown.
    pub(super) fn confirm_recovery_key(&self, id: &str) -> Result<ResponseBody, ErrorBody> {
        self.need_drive(id)?;
        remove_if_present(&self.paths.drive_dir(id).join(UNSEEN_FILE)).map_err(internal)?;
        Ok(ResponseBody::Ack)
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
        if removal::removed(&self.paths.drive_dir(id)) {
            return Err(err(ErrorCode::Conflict, NO_PASSWORD));
        }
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
            ) {
                let head = self.posted_recovery(&rec).await?;
                if self.fitting_half(id, &self.standing(id, &head)?)?.is_some() {
                    return Err(err(ErrorCode::Conflict, BOTH_FIRST));
                }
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
        let drive_dir = self.paths.drive_dir(id);
        let head = self.posted_recovery(&rec).await?;
        // Changes are decided by what the channel will carry, the answer by what it carries.
        let posted = self.standing(id, &head)?;
        let mut shown = head.envelope;
        let mut made = None;
        match change {
            RecoveryChange::NewKey => {
                let half = if is_both(&posted) {
                    let half = self.fitting_half(id, &posted)?;
                    Some(half.ok_or_else(|| err(ErrorCode::Conflict, HALF_LOST))?)
                } else {
                    None
                };
                let key = RecoveryKey::new().map_err(core_err)?;
                let envelope =
                    seal(&master, &key, half.as_ref(), rec.channel_id).map_err(core_err)?;
                if let Some(half) = half {
                    let secret = PhoneSecret::Half(half).to_bytes();
                    list(&drive_dir, HALF_FILE, &tag(&[&secret, &envelope])).map_err(internal)?;
                }
                list(&drive_dir, UNSEEN_FILE, &tag(&[&envelope])).map_err(internal)?;
                ctx.publish_recovery(&posted, &envelope).await?;
                shown = envelope;
                made = Some(key);
            }
            RecoveryChange::RemoveKey => {
                if is_both(&posted) {
                    return Err(err(ErrorCode::Conflict, BOTH_FIRST));
                }
                ctx.publish_recovery(&posted, &[]).await?;
                shown = Vec::new();
            }
            // Turning it off returned above. Nothing of it is published.
            RecoveryChange::TrustThisPc(_) => {
                ctx.ensure_publisher().await?;
                if !is_both(&posted) {
                    let secret = PhoneSecret::Master(master).to_bytes();
                    self.secrets.put(&name, &secret).map_err(internal)?;
                } else if self.fitting_half(id, &posted)?.is_none() {
                    return Err(err(ErrorCode::Conflict, HALF_LOST));
                }
            }
            RecoveryChange::RequireBoth(on) => {
                let already =
                    on == is_both(&posted) && (!on || self.fitting_half(id, &posted)?.is_some());
                if !already {
                    let key = RecoveryKey::new().map_err(core_err)?;
                    let half = if on {
                        Some(PhoneHalf::new().map_err(core_err)?)
                    } else {
                        None
                    };
                    let envelope =
                        seal(&master, &key, half.as_ref(), rec.channel_id).map_err(core_err)?;
                    list(&drive_dir, UNSEEN_FILE, &tag(&[&envelope])).map_err(internal)?;
                    if let Some(half) = half {
                        // Saved first, as the envelope is of no use without it; it takes the
                        // place of the master key, and is put back if the channel does not get
                        // the envelope.
                        let before = self.secrets.get(&name).map_err(internal)?;
                        let before = before.map(Zeroizing::new);
                        let secret = PhoneSecret::Half(half).to_bytes();
                        list(&drive_dir, HALF_FILE, &tag(&[&secret, &envelope]))
                            .map_err(internal)?;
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
                        // An error now would lose the new key unshown, with the old pair already
                        // over: this PC is then just not trusted, as `recovery_now` reports.
                        let secret = PhoneSecret::Master(master).to_bytes();
                        if let Err(e) = self.secrets.put(&name, &secret) {
                            tracing::warn!("drive {id} has its new key, but not this PC: {e}");
                        }
                    }
                    shown = envelope;
                    made = Some(key);
                }
            }
        }
        Ok(ResponseBody::Recovery {
            // nothing may fail once a key was made: this answer is the only time it is shown
            info: self.recovery_now(id, &shown).unwrap_or_default(),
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
        if removal::removed(&drive_dir) {
            return Err(err(ErrorCode::Conflict, NO_PASSWORD));
        }
        let posted = self.posted_recovery(&rec).await;
        if !rec.encrypted && !posted.clone()?.encrypted {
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
                // Not over another device's head, where a replaced or removed key stays so; a
                // key made here and cut short is this PC's own even there.
                let replaced = posted
                    .as_ref()
                    .is_ok_and(|head| !head.ours && !unseen(&drive_dir, &head.envelope));
                let copy = if replaced {
                    None
                } else {
                    kept(&drive_dir).map_err(internal)?
                };
                let envelopes = posted.as_ref().ok().map(|head| &head.envelope);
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
                            // a right key reads as a wrong one with a half from another set-up
                            let other_half = matches!(e, CoreError::BadPassword)
                                && is_both(envelope)
                                && !matches!(self.fitting_half(id, envelope), Ok(Some(_)));
                            error.get_or_insert(if other_half {
                                CoreError::KeyUnavailable
                            } else {
                                e
                            });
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
