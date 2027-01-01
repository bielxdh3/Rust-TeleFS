//! The drive's change log in its channel (docs/rust/SYNC.md). Each record is one document; its
//! message id is the revision, the one order every PC agrees on.

use crate::snapshot::{self, SnapshotError, SnapshotStore};
use crate::storage::{
    CAPTION_TAG, SnapshotReadError, SyncSendGate, TelegramStorage, decode_ref, upload_marker,
};
use crate::transport::Transport;
use serde::{Deserialize, Serialize};
use telefs_core::crypto::MasterKey;
use telefs_core::error::CoreError;
use telefs_core::storage::{RemoteRef, UploadId};
use telefs_core::volume::{SyncChange, SyncRecord, Volume};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub revision: i64,
    /// Name of the PC that wrote it.
    pub from: String,
    pub record: SyncRecord,
}

const KIND: &str = "sync";

#[derive(Serialize, Deserialize)]
struct Document {
    from: String,
    record: SyncRecord,
}

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error(transparent)]
    Log(#[from] SnapshotError),
    #[error(transparent)]
    Drive(#[from] CoreError),
}

pub struct SyncLog<T> {
    storage: TelegramStorage<T>,
    key: Option<MasterKey>,
    send_gate: SyncSendGate,
}

impl<T: Transport> SyncLog<T> {
    pub fn new(
        storage: TelegramStorage<T>,
        key: Option<MasterKey>,
        send_gate: SyncSendGate,
    ) -> Self {
        Self {
            storage,
            key,
            send_gate,
        }
    }

    /// Post one record and return its revision. Posting the same record again, after an answer
    /// was lost, returns the revision it already has.
    pub async fn publish(
        &self,
        from: &str,
        record: &SyncRecord,
        can_publish: impl Fn() -> bool,
    ) -> Result<Option<i64>, SnapshotError> {
        let plain = serde_json::to_vec(&Document {
            from: from.to_owned(),
            record: record.clone(),
        })
        .map_err(|_| SnapshotError::BadFormat)?;
        // a repeat of the same record is the same upload
        let id = UploadId::of_content(&plain);
        let channel = self.storage.channel();
        if let Some(message) = self.find(&id).await? {
            return Ok(Some(message));
        }
        if !can_publish() {
            return Ok(None);
        }
        let document = snapshot::encode(&plain, self.key.as_ref())?;
        let (message, _) = self
            .storage
            .put_sync_record_with_id(
                channel,
                KIND,
                document.len() as u64,
                &document[..],
                id,
                &self.send_gate,
            )
            .await?;
        Ok(Some(i64::from(message.id)))
    }

    /// One pass of keeping `volume` in step: apply what the others posted, post what changed
    /// here, then say how far this PC has read. Returns how many records moved (0: in step).
    ///
    /// `device` identifies this PC and must differ from every other PC's: records under its own
    /// name are not applied.
    pub async fn sync_once(
        &self,
        volume: &Volume<TelegramStorage<T>>,
        sync_device: impl Fn() -> Option<String>,
        cancel: &CancellationToken,
    ) -> Result<Option<usize>, SyncError> {
        let _sync = tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok(None),
            guard = volume.sync_lock() => guard,
        };
        if cancel.is_cancelled() {
            return Ok(None);
        }
        let Some(device) = sync_device() else {
            return Ok(None);
        };
        volume.sync_enroll(&device)?;
        let mut moved = 0;
        let entries = tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok(None),
            entries = self.read_after(volume.sync_position()?) => entries,
        };
        // Asked only when there is something to do. A record that cannot be read is most likely
        // of the newer version too.
        if !matches!(&entries, Ok(found) if found.is_empty())
            || !volume.sync_pending()?.is_empty()
            || volume.sync_ack(&device)?.is_some()
        {
            self.refuse_newer().await?;
        }
        let entries = entries?;
        if cancel.is_cancelled() || sync_device().as_deref() != Some(device.as_str()) {
            return Ok(None);
        }
        for entry in entries {
            if cancel.is_cancelled() || sync_device().as_deref() != Some(device.as_str()) {
                return Ok(None);
            }
            if entry.from == device {
                volume.sync_read_own(&entry.record, entry.revision)?;
            } else {
                // another PC may have stored this file in a folder channel unknown here
                if let SyncChange::Put {
                    content: Some(content),
                    ..
                } = &entry.record.change
                {
                    self.storage
                        .learn_channels(content.parts.iter().filter_map(|part| {
                            decode_ref(&RemoteRef(part.remote.clone())).map(|(channel, _)| channel)
                        }))
                        .map_err(CoreError::Io)?;
                }
                volume.sync_merge(&entry.record, entry.revision, &entry.from, &device)?;
                moved += 1;
            }
        }
        // a moved and rewritten file takes two passes; anything written meanwhile waits
        for _ in 0..4 {
            let pending = volume.sync_pending()?;
            if pending.is_empty() {
                break;
            }
            for record in pending {
                if cancel.is_cancelled() || sync_device().as_deref() != Some(device.as_str()) {
                    return Ok(None);
                }
                let revision = tokio::select! {
                    biased;
                    () = cancel.cancelled() => return Ok(None),
                    revision = self.publish(&device, &record, || {
                        sync_device().as_deref() == Some(device.as_str())
                    }) => revision?,
                };
                let Some(revision) = revision else {
                    return Ok(None);
                };
                if cancel.is_cancelled() || sync_device().as_deref() != Some(device.as_str()) {
                    return Ok(None);
                }
                volume.sync_sent(&record, revision)?;
                moved += 1;
            }
        }
        if let Some(ack) = volume.sync_ack(&device)? {
            if cancel.is_cancelled() || sync_device().as_deref() != Some(device.as_str()) {
                return Ok(None);
            }
            let revision = tokio::select! {
                biased;
                () = cancel.cancelled() => return Ok(None),
                revision = self.publish(&device, &ack, || {
                    sync_device().as_deref() == Some(device.as_str())
                }) => revision?,
            };
            let Some(revision) = revision else {
                return Ok(None);
            };
            if cancel.is_cancelled() || sync_device().as_deref() != Some(device.as_str()) {
                return Ok(None);
            }
            volume.sync_sent(&ack, revision)?;
            moved += 1;
        }
        Ok(Some(moved))
    }

    /// Nothing is applied or posted beside a file list this build cannot read.
    async fn refuse_newer(&self) -> Result<(), SnapshotError> {
        match SnapshotStore::new(self.storage.clone(), None)
            .latest()
            .await
        {
            // two lists of this format: the publisher's business, not the log's
            Err(SnapshotError::HeadChanged) => Ok(()),
            other => other.map(drop),
        }
    }

    /// The revision of an already posted upload `id`, if the channel shows it.
    async fn find(&self, id: &UploadId) -> Result<Option<i64>, SnapshotError> {
        let marker = upload_marker(id);
        let found = self
            .storage
            .transport()
            .find_document_by_marker(self.storage.channel(), &marker)
            .await?;
        Ok(found.first().map(|message| i64::from(message.id)))
    }

    /// Every record posted after revision `after`, oldest first. A record that cannot be read is
    /// an error: skipping it would leave this PC silently different from the others.
    pub async fn read_after(&self, after: i64) -> Result<Vec<Entry>, SnapshotError> {
        let after = i32::try_from(after).map_err(|_| SnapshotError::BadFormat)?;
        let messages = self
            .storage
            .transport()
            .history_after(self.storage.channel(), after)
            .await?;
        let prefix = format!("{CAPTION_TAG} kind={KIND} ");
        let mut entries = Vec::new();
        for message in messages {
            if !message.text.starts_with(&prefix) {
                continue;
            }
            let Some(doc) = message.doc else {
                return Err(SnapshotError::MissingDocument);
            };
            let bytes = self
                .storage
                .read_snapshot_range(message.id, 0, doc.size)
                .await
                .map_err(|e| match e {
                    SnapshotReadError::MissingDocument => SnapshotError::MissingDocument,
                    SnapshotReadError::ShortDocument => SnapshotError::Corrupt("short record"),
                    SnapshotReadError::Storage(e) => SnapshotError::Storage(e),
                })?;
            // anyone who can post in the channel could plant a plain record
            let encrypted = bytes.get(5).is_some_and(|flags| flags & 1 != 0);
            if self.key.is_some() && !encrypted {
                return Err(SnapshotError::PlaintextNotAllowed);
            }
            let plain = snapshot::decode(&bytes, self.key.as_ref())?;
            let document: Document =
                serde_json::from_slice(&plain).map_err(|_| SnapshotError::BadFormat)?;
            entries.push(Entry {
                revision: i64::from(message.id),
                from: document.from,
                record: document.record,
            });
        }
        Ok(entries)
    }
}
