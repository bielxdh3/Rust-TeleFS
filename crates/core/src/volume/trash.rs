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
    /// Keep deleted files for `days` in the trash; 0 deletes them outright. What is already in
    /// the trash stays until it is emptied.
    pub fn set_trash_days(&self, days: u32) -> Result<()> {
        self.inner.catalog.set_trash_days(days)
    }

    /// [`Volume::set_trash_days`] only while nothing was chosen yet.
    pub fn default_trash_days(&self, days: u32) -> Result<()> {
        self.inner.catalog.default_trash_days(days)
    }

    /// Stub.
    pub fn set_trash_hidden_file(&self, _path: std::path::PathBuf) {}

    /// Stub.
    pub fn drive_stat(&self, path: &str) -> Result<Node> {
        self.stat(path)
    }

    /// Stub.
    pub fn drive_list_handle(&self, h: Handle) -> Result<Vec<Node>> {
        self.list_handle(h)
    }

    /// Stub.
    pub fn drive_lookup_handle(&self, h: Handle, name: &str) -> Result<Node> {
        self.lookup_handle(h, name)
    }

    pub fn trash(&self) -> Result<Vec<TrashEntry>> {
        Ok(self
            .inner
            .catalog
            .trashed()?
            .into_iter()
            .map(|(node, path, deleted_ms)| TrashEntry {
                id: node.id,
                path,
                size: node.size,
                deleted_ms,
            })
            .collect())
    }

    /// Put a trashed file back where it was, under a free name.
    pub fn restore(&self, id: NodeId) -> Result<Node> {
        self.require_writable()?;
        self.inner.catalog.restore(id)
    }

    /// Delete everything in the trash for good. Returns the files deleted.
    pub fn empty_trash(&self) -> Result<u64> {
        let ids = self.trash()?.into_iter().map(|entry| entry.id).collect();
        self.delete_trashed(ids)
    }

    /// Delete the files that have been in the trash longer than the retention at `now_ms`.
    pub fn expire_trash(&self, now_ms: i64) -> Result<u64> {
        let ids = self.inner.catalog.expired_trash(now_ms)?;
        self.delete_trashed(ids)
    }

    fn delete_trashed(&self, ids: Vec<NodeId>) -> Result<u64> {
        let count = ids.len() as u64;
        for id in ids {
            self.delete_id(id)?;
        }
        if count > 0 {
            self.inner.catalog.prune_trash()?;
        }
        Ok(count)
    }
}
