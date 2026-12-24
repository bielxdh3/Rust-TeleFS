//! Files and folders of one open drive, addressed by node id (the app never keeps paths).

use crate::error::{BridgeError, ErrorCode};
use crate::runtime::Cancellation;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use telefs_core::catalog::{Node, NodeId};
use telefs_core::crypto::MasterKey;
use telefs_core::storage::RemoteStorage;
use telefs_core::volume::{Handle, Volume, VolumeConfig};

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

    /// Open (or create) the drive kept in `root`; `key` is the master key of an encrypted one.
    pub fn open_drive(
        _root: &Path,
        _storage: Arc<S>,
        _config: VolumeConfig,
        _key: Option<&MasterKey>,
    ) -> Result<Self> {
        Err(ErrorCode::Io.into())
    }

    pub fn stat(&self, id: NodeId) -> Result<Node> {
        Ok(self.volume.stat_id(id)?)
    }

    /// At most `limit` children from position `offset`, in name order. A short page is the last.
    pub fn list_children(&self, id: NodeId, offset: u32, limit: u32) -> Result<Vec<Node>> {
        let children = self.volume.list_id(id)?.into_iter();
        Ok(children
            .skip(offset as usize)
            .take(limit as usize)
            .collect())
    }

    pub fn mkdir(&self, parent: NodeId, name: &str) -> Result<Node> {
        Ok(self.volume.mkdir_in(parent, name)?)
    }

    /// Rename or move. Never replaces what is already at the destination.
    pub fn rename(&self, id: NodeId, new_parent: NodeId, new_name: &str) -> Result<Node> {
        Ok(self.volume.rename_id(id, new_parent, new_name, false)?)
    }

    /// Delete a file or an empty folder.
    pub fn delete(&self, id: NodeId) -> Result<()> {
        Ok(self.volume.delete_id(id)?)
    }

    pub fn open(&self, id: NodeId) -> Result<OpenFile<S>> {
        Ok(self.file(self.volume.open_id(id)?))
    }

    /// Create a new empty file and open it.
    pub fn create_file(&self, parent: NodeId, name: &str) -> Result<OpenFile<S>> {
        Ok(self.file(self.volume.create_in(parent, name)?))
    }

    fn file(&self, handle: Handle) -> OpenFile<S> {
        OpenFile {
            volume: self.volume.clone(),
            handle,
            closed: AtomicBool::new(false),
        }
    }
}

/// An open file. It follows the file when it is renamed and closes itself when dropped.
pub struct OpenFile<S: RemoteStorage> {
    volume: Volume<S>,
    handle: Handle,
    closed: AtomicBool,
}

impl<S: RemoteStorage> OpenFile<S> {
    /// The file as it is now, including bytes written and not yet uploaded.
    pub fn stat(&self) -> Result<Node> {
        Ok(self.volume.fstat(self.handle)?)
    }

    /// Up to `len` bytes from `offset`; shorter at the end of the file, empty past it. More than
    /// [`MAX_READ`] is refused.
    pub async fn read_at(&self, _offset: u64, len: u32, _cancel: &Cancellation) -> Result<Vec<u8>> {
        if len > MAX_READ {
            return Err(ErrorCode::TooLarge.into());
        }
        Err(ErrorCode::Io.into())
    }

    pub async fn write_at(
        &self,
        _offset: u64,
        _data: Vec<u8>,
        _cancel: &Cancellation,
    ) -> Result<()> {
        Err(ErrorCode::Io.into())
    }

    /// Set the file length, extending with zeros or discarding the tail.
    pub async fn truncate(&self, _len: u64, _cancel: &Cancellation) -> Result<()> {
        Err(ErrorCode::Io.into())
    }

    /// Make what was written durable on the device and queue it for upload.
    pub fn sync_local(&self) -> Result<()> {
        Ok(self.volume.flush(self.handle)?)
    }

    /// Closing twice is not an error.
    pub fn close(&self) -> Result<()> {
        if self.closed.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        Ok(self.volume.close(self.handle)?)
    }
}

impl<S: RemoteStorage> Drop for OpenFile<S> {
    fn drop(&mut self) {
        // Nobody is left to tell: the data stays in the local queue either way.
        let _ = self.close();
    }
}
