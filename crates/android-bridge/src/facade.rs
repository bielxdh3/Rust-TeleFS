//! Files and folders of one open drive, addressed by node id (the app never keeps paths).

use crate::ahead::ReadAhead;
use crate::error::{BridgeError, ErrorCode};
use crate::runtime::{Cancellation, run};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use telefs_core::catalog::{Node, NodeId, NodeKind, ROOT_ID};
use telefs_core::crypto::MasterKey;
use telefs_core::error::CoreError;
use telefs_core::storage::RemoteStorage;
use telefs_core::volume::{Handle, TrashEntry, Volume, VolumeConfig};
use tokio_util::sync::CancellationToken;

/// Largest single [`OpenFile::read_at`]: the core allocates the requested length.
pub const MAX_READ: u32 = 1 << 20;

type Result<T> = std::result::Result<T, BridgeError>;

fn writable(read_only: bool) -> Result<()> {
    if read_only {
        return Err(ErrorCode::ReadOnly.into());
    }
    Ok(())
}

pub struct Drive<S> {
    pub(crate) volume: Volume<S>,
    /// A drive the PC publishes without sync: what changed here would never reach it.
    read_only: bool,
    /// While it answers true, what waits to be sent is left as it is.
    held: Option<Box<dyn Fn() -> bool + Send + Sync>>,
}

impl<S: RemoteStorage> Drive<S> {
    pub fn new(volume: Volume<S>) -> Self {
        Self {
            volume,
            read_only: false,
            held: None,
        }
    }

    pub(crate) fn held_while(mut self, held: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        self.held = Some(Box::new(held));
        self
    }

    pub(crate) fn held(&self) -> bool {
        self.held.as_ref().is_some_and(|held| held())
    }

    pub(crate) fn read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    pub(crate) fn writable(&self) -> Result<()> {
        writable(self.read_only)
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
        // Deleted files wait in the recycle bin, as on the PC, unless the drive says otherwise.
        volume.default_trash_days(30)?;
        Ok(Self::new(volume))
    }

    pub fn stat(&self, id: NodeId) -> Result<Node> {
        Ok(self.volume.stat_id(id)?)
    }

    /// What names this node for good, the same on every device sharing the drive (ids are not).
    pub fn uid(&self, id: NodeId) -> Result<String> {
        Ok(self.volume.uid(id)?)
    }

    pub fn by_uid(&self, uid: &str) -> Result<Node> {
        Ok(self.volume.by_uid(uid)?)
    }

    /// At most `limit` children from position `offset`, in name order. A short page is the last.
    pub fn list_children(&self, id: NodeId, offset: u32, limit: u32) -> Result<Vec<Node>> {
        let mut children = self.volume.list_id(id)?;
        if id == ROOT_ID {
            // the app shows versions in a screen of their own
            let versions = self.volume.version_folders()?;
            children.retain(|child| !versions.contains(&child.id));
        }
        Ok(children
            .into_iter()
            .skip(offset as usize)
            .take(limit as usize)
            .collect())
    }

    pub fn mkdir(&self, parent: NodeId, name: &str) -> Result<Node> {
        self.writable()?;
        Ok(self.volume.mkdir_in(parent, name)?)
    }

    /// Rename or move. Never replaces what is already at the destination.
    pub fn rename(&self, id: NodeId, new_parent: NodeId, new_name: &str) -> Result<Node> {
        self.writable()?;
        Ok(self.volume.rename_id(id, new_parent, new_name, false)?)
    }

    /// Delete a file or an empty folder.
    pub fn delete(&self, id: NodeId) -> Result<()> {
        self.writable()?;
        Ok(self.volume.delete_id(id)?)
    }

    /// The files in the recycle bin.
    pub fn trash(&self) -> Result<Vec<TrashEntry>> {
        Ok(self.volume.trash()?)
    }

    /// Put a file of the recycle bin back where it was, under a free name.
    pub fn restore(&self, id: NodeId) -> Result<Node> {
        self.writable()?;
        Ok(self.volume.restore(id)?)
    }

    /// Delete everything in the recycle bin for good. Returns the files deleted.
    pub fn empty_trash(&self) -> Result<u64> {
        self.writable()?;
        Ok(self.volume.empty_trash()?)
    }

    /// Delete for good what has been in the recycle bin longer than it is kept, as of `now_ms`.
    pub fn expire_trash(&self, now_ms: i64) -> Result<u64> {
        self.writable()?;
        Ok(self.volume.expire_trash(now_ms)?)
    }

    /// Delete a file without keeping it, for one the person never had, such as half a copy.
    pub fn purge(&self, id: NodeId) -> Result<()> {
        self.delete(id)?;
        // The first delete only moved it to the recycle bin; inside it a delete is for good.
        match self.delete(id) {
            Err(error) if error.code == ErrorCode::NotFound => Ok(()),
            done => done,
        }
    }

    /// Delete a file, or a folder with everything in it, as Explorer does on the PC: one node at a
    /// time, the contents before their folder, each as [`Drive::delete`] would (pending uploads are
    /// cancelled, open files stop working). What is moved out of the folder meanwhile is kept. The
    /// first failure or a cancellation stops the walk:
    /// what was already deleted stays deleted, and the rest stays where it was.
    pub fn delete_tree(&self, id: NodeId, cancel: &Cancellation) -> Result<()> {
        self.writable()?;
        // The catalog refuses the root itself, but only after its contents were gone.
        if id == ROOT_ID {
            return Err(ErrorCode::InvalidMove.into());
        }
        let token = cancel.token();
        // A stack, not recursion: the depth of a tree is the user's choice.
        let mut pending = vec![(self.volume.stat_id(id)?, false)];
        while let Some((node, emptied)) = pending.pop() {
            if token.is_cancelled() {
                return Err(ErrorCode::Cancelled.into());
            }
            let done = if node.kind == NodeKind::Dir && !emptied {
                self.volume.list_id(node.id).map(|children| {
                    pending.push((node, true));
                    pending.extend(children.into_iter().rev().map(|child| (child, false)));
                })
            } else {
                match node.parent {
                    Some(parent) if node.id != id => self.volume.delete_within(node.id, parent, id),
                    _ => self.volume.delete_id(node.id),
                }
            };
            match done {
                // Somebody else removed it, or moved it elsewhere, meanwhile.
                Err(CoreError::NotFound) => {}
                done => done?,
            }
        }
        Ok(())
    }

    pub fn open(&self, id: NodeId) -> Result<OpenFile<S>> {
        Ok(self.file(self.volume.open_id(id)?))
    }

    /// Create a new empty file and open it.
    pub fn create_file(&self, parent: NodeId, name: &str) -> Result<OpenFile<S>> {
        self.writable()?;
        Ok(self.file(self.volume.create_in(parent, name)?))
    }

    fn file(&self, handle: Handle) -> OpenFile<S> {
        OpenFile {
            volume: self.volume.clone(),
            handle,
            read_only: self.read_only,
            closed: AtomicBool::new(false),
            ahead: Arc::default(),
        }
    }
}

/// An open file. It follows the file when it is renamed. Only [`OpenFile::close`] says its content
/// is complete: one dropped after writing without it is held as `unverified`.
pub struct OpenFile<S: RemoteStorage> {
    volume: Volume<S>,
    handle: Handle,
    read_only: bool,
    closed: AtomicBool,
    ahead: Arc<ReadAhead>,
}

impl<S: RemoteStorage> OpenFile<S> {
    /// The file as it is now, including bytes written and not yet uploaded.
    pub fn stat(&self) -> Result<Node> {
        Ok(self.volume.fstat(self.handle)?)
    }

    /// Up to `len` bytes from `offset`; shorter at the end of the file, empty past it. More than
    /// [`MAX_READ`] is refused. Reads that follow each other fetch the next chunks ahead.
    pub async fn read_at(&self, offset: u64, len: u32, cancel: &Cancellation) -> Result<Vec<u8>> {
        if len > MAX_READ {
            return Err(ErrorCode::TooLarge.into());
        }
        let (volume, handle, token) = self.parts(cancel);
        let ahead = self.ahead.clone();
        run(async move {
            ahead
                .read(&volume, handle, offset, len as usize, &token)
                .await
        })
        .await
    }

    /// A write cancelled after part of it was taken leaves the file unverified (see
    /// [`Volume::write_cancellable`]).
    pub async fn write_at(&self, offset: u64, data: Vec<u8>, cancel: &Cancellation) -> Result<()> {
        writable(self.read_only)?;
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
        writable(self.read_only)?;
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
        self.ahead.stop();
        Ok(self.volume.close(self.handle)?)
    }
}

impl<S: RemoteStorage> Drop for OpenFile<S> {
    fn drop(&mut self) {
        // Nobody said the content is complete (the app failed, or the collector released the
        // object), so it must not be published as it stands. Nobody is left to tell.
        if !self.closed.swap(true, Ordering::SeqCst) {
            self.ahead.stop();
            let _ = self.volume.abandon(self.handle);
        }
    }
}
