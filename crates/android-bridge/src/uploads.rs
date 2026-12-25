//! The uploads of one drive and what the user can do with them, over the core queue. An action
//! names the file and the publication the app showed, so it never hits a newer one.

use crate::error::{BridgeError, ErrorCode};
use crate::facade::Drive;
use telefs_core::catalog::NodeId;
use telefs_core::storage::RemoteStorage;
use telefs_core::volume::{UploadFileProgress, UploadFileState};

type Result<T> = std::result::Result<T, BridgeError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadState {
    Queued,
    Sending,
    Paused,
    /// Paused, while a large part already on the wire is still being sent.
    Pausing,
    Confirmed,
    Failed,
    /// Waits for [`Drive::resolve_unverified`].
    Unverified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upload {
    pub id: NodeId,
    pub publication_id: [u8; 16],
    pub name: String,
    pub size: u64,
    pub bytes_sent: u64,
    pub state: UploadState,
}

impl<S: RemoteStorage> Drive<S> {
    /// Every unfinished upload, and those confirmed since `day_start_ms` (unix milliseconds).
    pub fn uploads(&self, day_start_ms: i64) -> Result<Vec<Upload>> {
        let unverified = self.unverified_ids()?;
        let (files, _) = self.volume.upload_progress(day_start_ms)?;
        Ok(files
            .into_iter()
            .map(|file| Upload {
                state: match file.state {
                    _ if unverified.contains(&file.node) => UploadState::Unverified,
                    UploadFileState::Queued => UploadState::Queued,
                    UploadFileState::Sending => UploadState::Sending,
                    UploadFileState::Paused => UploadState::Paused,
                    UploadFileState::Pausing => UploadState::Pausing,
                    UploadFileState::Confirmed => UploadState::Confirmed,
                    UploadFileState::Failed => UploadState::Failed,
                },
                id: file.node,
                publication_id: file.publication_id,
                name: file.name,
                size: file.size,
                bytes_sent: file.bytes_sent,
            })
            .collect())
    }

    /// `false`: that upload is gone, finished or replaced, and nothing changed.
    pub fn pause_upload(&self, id: NodeId, publication_id: [u8; 16]) -> Result<bool> {
        self.set_paused(id, publication_id, true)
    }

    /// Also retries a paused upload that had failed. `false` as in [`Drive::pause_upload`].
    pub fn resume_upload(&self, id: NodeId, publication_id: [u8; 16]) -> Result<bool> {
        self.set_paused(id, publication_id, false)
    }

    /// Stop the upload and **delete the file**, as on the PC: the app asks the user first.
    /// `false` as in [`Drive::pause_upload`].
    pub fn cancel_upload(&self, id: NodeId, publication_id: [u8; 16]) -> Result<bool> {
        match self.unfinished(id)? {
            Some(file) => Ok(self.volume.cancel_upload(&file.path, id, publication_id)?),
            None => Ok(false),
        }
    }

    /// `keep` queues the recovered data for upload; otherwise it is discarded and the file goes
    /// back to what was last uploaded (empty if nothing was).
    pub fn resolve_unverified(&self, id: NodeId, keep: bool) -> Result<()> {
        // Checked here: the core touches the local data before it finds there is nothing to keep.
        if !self.unverified_ids()?.contains(&id) {
            return Err(ErrorCode::NotFound.into());
        }
        let file = self.unfinished(id)?.ok_or(ErrorCode::NotFound)?;
        Ok(self.volume.resolve_unverified(&file.path, keep)?)
    }

    fn set_paused(&self, id: NodeId, publication_id: [u8; 16], paused: bool) -> Result<bool> {
        match self.unfinished(id)? {
            Some(file) => {
                Ok(self
                    .volume
                    .set_upload_paused(&file.path, id, publication_id, paused)?)
            }
            None => Ok(false),
        }
    }

    /// The core addresses uploads by path, which the app never keeps.
    fn unfinished(&self, id: NodeId) -> Result<Option<UploadFileProgress>> {
        let (files, _) = self.volume.upload_progress(i64::MAX)?;
        Ok(files.into_iter().find(|file| file.node == id))
    }

    fn unverified_ids(&self) -> Result<Vec<NodeId>> {
        Ok(self
            .volume
            .unverified()?
            .into_iter()
            .map(|node| node.id)
            .collect())
    }
}
