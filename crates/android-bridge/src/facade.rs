//! Files and folders of one open drive, addressed by node id (the app never keeps paths).

use crate::error::BridgeError;
use telefs_core::catalog::{Node, NodeId};
use telefs_core::storage::RemoteStorage;
use telefs_core::volume::Volume;

/// Largest single [`OpenFile::read_at`]: the core allocates the requested length.
pub const MAX_READ: u32 = 1 << 20;

type Result<T> = std::result::Result<T, BridgeError>;

pub struct Drive<S> {
    volume: Volume<S>,
}

impl<S: RemoteStorage> Drive<S> {
    pub fn new(volume: Volume<S>) -> Self {
        Self { volume }
    }

    pub fn stat(&self, id: NodeId) -> Result<Node> {
        let _ = (&self.volume, id);
        todo!()
    }

    /// At most `limit` children from position `offset`, in name order. A short page is the last.
    pub fn list_children(&self, id: NodeId, offset: u32, limit: u32) -> Result<Vec<Node>> {
        let _ = (id, offset, limit);
        todo!()
    }

    pub fn mkdir(&self, parent: NodeId, name: &str) -> Result<Node> {
        let _ = (parent, name);
        todo!()
    }

    /// Rename or move. Never replaces what is already at the destination.
    pub fn rename(&self, id: NodeId, new_parent: NodeId, new_name: &str) -> Result<Node> {
        let _ = (id, new_parent, new_name);
        todo!()
    }

    /// Delete a file or an empty folder.
    pub fn delete(&self, id: NodeId) -> Result<()> {
        let _ = id;
        todo!()
    }

    pub fn open(&self, id: NodeId) -> Result<OpenFile<S>> {
        let _ = id;
        todo!()
    }

    /// Create a new empty file and open it.
    pub fn create_file(&self, parent: NodeId, name: &str) -> Result<OpenFile<S>> {
        let _ = (parent, name);
        todo!()
    }
}

/// An open file. It follows the file when it is renamed and closes itself when dropped.
pub struct OpenFile<S: RemoteStorage> {
    volume: Volume<S>,
}

impl<S: RemoteStorage> OpenFile<S> {
    /// The file as it is now, including bytes written and not yet uploaded.
    pub fn stat(&self) -> Result<Node> {
        let _ = &self.volume;
        todo!()
    }

    /// Up to `len` bytes from `offset`; shorter at the end of the file, empty past it. More than
    /// [`MAX_READ`] is refused.
    pub async fn read_at(&self, offset: u64, len: u32) -> Result<Vec<u8>> {
        let _ = (offset, len);
        todo!()
    }

    pub async fn write_at(&self, offset: u64, data: &[u8]) -> Result<()> {
        let _ = (offset, data);
        todo!()
    }

    /// Make what was written durable on the device and queue it for upload.
    pub fn sync_local(&self) -> Result<()> {
        todo!()
    }

    /// Closing twice is not an error.
    pub fn close(&self) -> Result<()> {
        todo!()
    }
}
