//! Recycle bin.

use super::*;

/// One file in the trash. `path` is where it was, relative to the drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashEntry {
    pub id: NodeId,
    pub path: String,
    pub size: u64,
    /// When it was deleted, in ms since the Unix epoch.
    pub deleted_ms: i64,
}

impl<S: RemoteStorage> Volume<S> {
    /// Keep deleted files for `days` in the trash; 0 deletes them outright.
    pub fn set_trash_days(&self, _days: u32) -> Result<()> {
        Ok(())
    }

    /// [`Volume::set_trash_days`] only while nothing was chosen yet.
    pub fn default_trash_days(&self, _days: u32) -> Result<()> {
        Ok(())
    }

    pub fn trash(&self) -> Result<Vec<TrashEntry>> {
        Ok(Vec::new())
    }

    /// Put a trashed file back where it was, under a free name.
    pub fn restore(&self, _id: NodeId) -> Result<Node> {
        Err(CoreError::NotFound)
    }

    /// Delete everything in the trash for good. Returns the files deleted.
    pub fn empty_trash(&self) -> Result<u64> {
        Ok(0)
    }

    /// Delete the files that have been in the trash longer than the retention at `now_ms`.
    pub fn expire_trash(&self, _now_ms: i64) -> Result<u64> {
        Ok(0)
    }
}
