//! The uploads of one drive: what sends them and what the user can do with them, over the core
//! queue. An action names the file and the publication the app showed, so it never hits a newer
//! one.

use crate::error::{BridgeError, ErrorCode};
use crate::facade::Drive;
use crate::runtime::{Cancellation, run};
use std::time::Duration;
use telefs_core::catalog::NodeId;
use telefs_core::error::CoreError;
use telefs_core::storage::RemoteStorage;
use telefs_core::volume::{UploadFileProgress, UploadFileState};

type Result<T> = std::result::Result<T, BridgeError>;

/// Files sent side by side, as on the PC.
const UPLOAD_JOBS: usize = 8;
/// What parts a writer left on the network get to finish when the uploads stop, as on the PC.
const STOP_GRACE: Duration = Duration::from_millis(500);
/// When a held drive is looked at again.
const HELD_MS: i64 = 60_000;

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
    /// One upload pass: sends every job that is due, and returns when none is left or `cancel`
    /// requeues the ones on their way. Failed and paused uploads stay as they are.
    ///
    /// `may_send` is where the caller's own conditions (network, battery) go: `false` starts
    /// nothing and is returned. If they change during a pass, the caller cancels it.
    pub async fn run_uploads(
        &self,
        may_send: impl FnOnce() -> bool,
        cancel: &Cancellation,
    ) -> Result<bool> {
        // Old files leave the recycle bin whether or not anything may be sent now. A drive that is
        // only read is refused, and keeps them.
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let now = now.map_or(0, |d| d.as_millis() as i64);
        let _ = self.expire_trash(now);
        let _ = self.expire_versions(now);
        if !may_send() {
            return Ok(false);
        }
        // Saved by a newer TeleFS: nothing is claimed, so no attempt is spent.
        if self.held() {
            return Ok(true);
        }
        let (volume, token) = (self.volume.clone(), cancel.token());
        let pass =
            run(async move { volume.run_uploads_cancellable(UPLOAD_JOBS, &token).await }).await;
        // What was just confirmed is read cache now.
        self.volume.trim_read_cache()?;
        pass?;
        Ok(true)
    }

    /// For when the service stops, after it cancelled its passes. Returns how many files have
    /// edits only in memory: while that is not zero the process must stay alive and go on
    /// sending, as they are never copied to disk. The drive stays usable.
    pub async fn stop_uploads(&self) -> Result<u64> {
        let volume = self.volume.clone();
        run(async move {
            volume.stop_part_uploads(STOP_GRACE).await;
            let (in_memory, _) = volume.ram_only_uploads()?;
            if in_memory == 0 {
                volume.persist_pending_writes_to_disk()?;
            }
            Ok::<_, CoreError>(in_memory)
        })
        .await
    }

    /// How many files have edits only in memory. Unlike [`Drive::stop_uploads`], stops nothing.
    pub fn ram_only_uploads(&self) -> Result<u64> {
        Ok(self.volume.ram_only_uploads()?.0)
    }

    /// When to run the next pass (unix milliseconds; a time already past means now). `None`:
    /// nothing is waiting to be sent.
    pub fn next_upload_due(&self) -> Result<Option<i64>> {
        let due = self.volume.next_upload_due()?;
        if !self.held() {
            return Ok(due);
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let later = now.map_or(0, |d| d.as_millis() as i64) + HELD_MS;
        Ok(due.map(|due| due.max(later)))
    }

    /// Pause every unfinished upload; returns how many it paused.
    pub fn pause_all_uploads(&self) -> Result<u64> {
        Ok(self.volume.pause_all_uploads()?)
    }

    /// Resume every paused upload, as [`Drive::resume_upload`] does one; returns how many there
    /// were. Failed uploads that were not paused stay failed.
    pub fn resume_all_uploads(&self) -> Result<u64> {
        Ok(self.volume.resume_all_uploads()?)
    }

    /// Queue every failed upload again; returns how many there were.
    pub fn retry_failed_uploads(&self) -> Result<u64> {
        Ok(self.volume.retry_failed()?)
    }

    /// Every unfinished upload, and those confirmed since `day_start_ms` (unix milliseconds).
    pub fn uploads(&self, day_start_ms: i64) -> Result<Vec<Upload>> {
        let unverified = self.unverified_ids()?;
        let (files, _) = self.volume.upload_progress(day_start_ms)?;
        Ok(files
            .into_iter()
            .map(|file| Upload {
                state: state_shown(file.state, unverified.contains(&file.node)),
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

    /// Also retries an upload that had failed. `false` as in [`Drive::pause_upload`].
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

/// What the phone is told. Unverified data waits for the person's decision: never shown as sent.
fn state_shown(state: UploadFileState, unverified: bool) -> UploadState {
    match state {
        _ if unverified => UploadState::Unverified,
        UploadFileState::Queued => UploadState::Queued,
        UploadFileState::Sending => UploadState::Sending,
        UploadFileState::Paused => UploadState::Paused,
        UploadFileState::Pausing => UploadState::Pausing,
        UploadFileState::Confirmed => UploadState::Confirmed,
        UploadFileState::Failed => UploadState::Failed,
        UploadFileState::Unverified => UploadState::Unverified,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_upload_the_queue_holds_as_unverified_waits_for_the_person() {
        // Also when the drive's own list of unverified files was read a moment earlier.
        for listed in [false, true] {
            assert_eq!(
                state_shown(UploadFileState::Unverified, listed),
                UploadState::Unverified
            );
        }
    }
}
