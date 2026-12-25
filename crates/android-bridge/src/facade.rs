//! Files and folders of one open drive, addressed by node id (the app never keeps paths).

use crate::error::{BridgeError, ErrorCode};
use crate::runtime::{Cancellation, run};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use telefs_core::catalog::{Node, NodeId};
use telefs_core::crypto::MasterKey;
use telefs_core::storage::RemoteStorage;
use telefs_core::volume::{Handle, Volume, VolumeConfig};
use tokio_util::sync::CancellationToken;

/// Largest single [`OpenFile::read_at`]: the core allocates the requested length.
pub const MAX_READ: u32 = 1 << 20;

type Result<T> = std::result::Result<T, BridgeError>;

pub struct Drive<S> {
    pub(crate) volume: Volume<S>,
}

impl<S: RemoteStorage> Drive<S> {
    pub fn new(volume: Volume<S>) -> Self {
        Self { volume }
    }

    /// Open (or create) the drive kept in `root`; `key` is the master key of an encrypted one.
    pub fn open_drive(
        root: &Path,
        storage: Arc<S>,
        config: VolumeConfig,
        key: Option<&MasterKey>,
    ) -> Result<Self> {
        let volume = match key {
            Some(key) => Volume::open_encrypted(root, storage, config, key)?,
            None => Volume::open(root, storage, config)?,
        };
        Ok(Self::new(volume))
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

/// An open file. It follows the file when it is renamed. Only [`OpenFile::close`] says its content
/// is complete: one dropped after writing without it is held as `unverified`.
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
    pub async fn read_at(&self, offset: u64, len: u32, cancel: &Cancellation) -> Result<Vec<u8>> {
        if len > MAX_READ {
            return Err(ErrorCode::TooLarge.into());
        }
        let (volume, handle, token) = self.parts(cancel);
        run(async move {
            volume
                .read_cancellable(handle, offset, len as usize, &token)
                .await
        })
        .await
    }

    /// A write cancelled after part of it was taken leaves the file unverified (see
    /// [`Volume::write_cancellable`]).
    pub async fn write_at(&self, offset: u64, data: Vec<u8>, cancel: &Cancellation) -> Result<()> {
        let (volume, handle, token) = self.parts(cancel);
        run(async move {
            volume
                .write_cancellable(handle, offset, &data, &token)
                .await
        })
        .await
    }

    /// Set the file length, extending with zeros or discarding the tail.
    pub async fn truncate(&self, len: u64, cancel: &Cancellation) -> Result<()> {
        let (volume, handle, token) = self.parts(cancel);
        run(async move { volume.truncate_cancellable(handle, len, &token).await }).await
    }

    /// What a call takes along to the bridge's runtime.
    fn parts(&self, cancel: &Cancellation) -> (Volume<S>, Handle, CancellationToken) {
        (self.volume.clone(), self.handle, cancel.token())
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
        // Nobody said the content is complete (the app failed, or the collector released the
        // object), so it must not be published as it stands. Nobody is left to tell.
        if !self.closed.swap(true, Ordering::SeqCst) {
            let _ = self.volume.abandon(self.handle);
        }
    }
}
