//! Recycle bin, and what the mounted drive leaves out of its root.

use super::*;
use crate::catalog::{TRASH_DIR, VERSIONS_DIR};
use crate::path::name_key;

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

    /// While `path` exists the trash folder is not in the drive, only in [`Volume::trash`]. The
    /// versions folder has its own switch beside it: the file `hide-versions-folder`.
    pub fn set_trash_hidden_file(&self, path: std::path::PathBuf) {
        let _ = self.inner.trash_hidden_file.set(path);
    }

    /// Whether the root's child `name` is a trash or versions folder being kept out of the drive.
    /// Only ours: a folder the person made under either name is never one.
    fn hidden_from_drive(&self, name: &str) -> Result<bool> {
        // the name first: Windows asks about every path, and only these need the disk
        let key = name_key(name);
        let trash = key.starts_with(&name_key(TRASH_DIR));
        if !trash && !key.starts_with(&name_key(VERSIONS_DIR)) {
            return Ok(false);
        }
        let Some(marker) = self.inner.trash_hidden_file.get() else {
            return Ok(false);
        };
        let hidden = if trash {
            marker.is_file()
        } else {
            marker.with_file_name("hide-versions-folder").is_file()
        };
        if !hidden {
            return Ok(false);
        }
        match self.inner.catalog.lookup(ROOT_ID, name) {
            Ok(node) if trash => self.inner.catalog.is_trash_root(node.id),
            Ok(node) => Ok(self.version_folders()?.contains(&node.id)),
            Err(CoreError::NotFound) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// [`Volume::stat`] as the mounted drive sees it.
    pub fn drive_stat(&self, path: &str) -> Result<Node> {
        if let Some(first) = path.split(['/', '\\']).find(|c| !c.is_empty())
            && self.hidden_from_drive(first)?
        {
            return Err(CoreError::NotFound);
        }
        self.stat(path)
    }

    /// [`Volume::list_handle`] as the mounted drive sees it.
    pub fn drive_list_handle(&self, h: Handle) -> Result<Vec<Node>> {
        let mut children = self.list_handle(h)?;
        if self.node_id(h)? == ROOT_ID {
            let mut hidden = Vec::new();
            for child in &children {
                if self.hidden_from_drive(&child.name)? {
                    hidden.push(child.id);
                }
            }
            children.retain(|child| !hidden.contains(&child.id));
        }
        Ok(children)
    }

    /// [`Volume::lookup_handle`] as the mounted drive sees it.
    pub fn drive_lookup_handle(&self, h: Handle, name: &str) -> Result<Node> {
        if self.node_id(h)? == ROOT_ID && self.hidden_from_drive(name)? {
            return Err(CoreError::NotFound);
        }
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
