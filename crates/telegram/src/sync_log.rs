//! The drive's change log in its channel (docs/rust/SYNC.md). Each record is one document; its
//! message id is the revision, the one order every PC agrees on.

use crate::snapshot::{self, SnapshotError};
use crate::storage::{CAPTION_TAG, SnapshotReadError, TelegramStorage, upload_marker};
use crate::transport::Transport;
use serde::{Deserialize, Serialize};
use telefs_core::crypto::MasterKey;
use telefs_core::storage::UploadId;
use telefs_core::volume::SyncRecord;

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

pub struct SyncLog<T> {
    storage: TelegramStorage<T>,
    key: Option<MasterKey>,
}

impl<T: Transport> SyncLog<T> {
    pub fn new(storage: TelegramStorage<T>, key: Option<MasterKey>) -> Self {
        Self { storage, key }
    }

    /// Post one record and return its revision. Posting the same record again, after an answer
    /// was lost, returns the revision it already has.
    pub async fn publish(&self, from: &str, record: &SyncRecord) -> Result<i64, SnapshotError> {
        let plain = serde_json::to_vec(&Document {
            from: from.to_owned(),
            record: record.clone(),
        })
        .map_err(|_| SnapshotError::BadFormat)?;
        // a repeat of the same record is the same upload
        let id = UploadId::of_content(&plain);
        let channel = self.storage.channel();
        if let Some(message) = self.find(&id).await? {
            return Ok(message);
        }
        let document = snapshot::encode(&plain, self.key.as_ref())?;
        let (message, _) = self
            .storage
            .put_tagged_with_id(channel, KIND, document.len() as u64, &document[..], id)
            .await?;
        Ok(i64::from(message.id))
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
            let Some(doc) = message.doc.filter(|_| message.text.starts_with(&prefix)) else {
                continue;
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
