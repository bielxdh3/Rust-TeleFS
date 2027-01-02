//! The UniFFI side of [`crate::transfer`].

use super::{Cancellation, Drive, Node, Pending, Result};
use crate::error::{BridgeError, ErrorCode};
use crate::transfer::Progress;
use crate::{facade, runtime};
use std::fs::File;
use std::path::Path;
use std::sync::Arc;
use telefs_core::error::CoreError;
use telefs_core::storage::RemoteStorage;

/// A file of the phone: a path, or the descriptor of a content URI. Rust owns the descriptor
/// from the call on (Kotlin passes `ParcelFileDescriptor.detachFd()`) and closes it.
#[derive(uniffi::Enum)]
pub enum LocalFile {
    Path { path: String },
    Descriptor { fd: i32 },
}

/// Called off the main thread as a copy goes on.
#[uniffi::export(with_foreign)]
pub trait TransferProgress: Send + Sync {
    fn on_progress(&self, done: u64, total: u64);
}

fn report(to: Arc<dyn TransferProgress>) -> Progress {
    Arc::new(move |done, total| to.on_progress(done, total))
}

fn adopt(fd: i32) -> Result<File> {
    #[cfg(unix)]
    if fd >= 0 {
        use std::os::fd::{FromRawFd, OwnedFd};
        // SAFETY: the caller detached this descriptor and hands over its ownership.
        return Ok(File::from(unsafe { OwnedFd::from_raw_fd(fd) }));
    }
    let _ = fd;
    Err(BridgeError::from(ErrorCode::BadHandle).into())
}

pub(super) trait TransferOps: Send + Sync {
    fn import<'a>(
        &'a self,
        source: LocalFile,
        parent: u64,
        name: String,
        progress: Progress,
        cancel: &'a runtime::Cancellation,
    ) -> Pending<'a, Node>;
    fn export<'a>(
        &'a self,
        id: u64,
        dest: LocalFile,
        progress: Progress,
        cancel: &'a runtime::Cancellation,
    ) -> Pending<'a, ()>;
    fn discard<'a>(&'a self, parent: u64, name: String) -> Pending<'a, ()>;
}

impl<S: RemoteStorage> TransferOps for facade::Drive<S> {
    fn discard<'a>(&'a self, parent: u64, name: String) -> Pending<'a, ()> {
        Box::pin(async move { Ok(self.discard_import(parent, &name).await?) })
    }

    fn import<'a>(
        &'a self,
        source: LocalFile,
        parent: u64,
        name: String,
        progress: Progress,
        cancel: &'a runtime::Cancellation,
    ) -> Pending<'a, Node> {
        Box::pin(async move {
            let source = match source {
                // Opening can wait for the disk, and this is polled on the caller's thread.
                LocalFile::Path { path } => {
                    runtime::run(async move {
                        let opened = tokio::task::spawn_blocking(move || File::open(path)).await;
                        Ok::<_, CoreError>(opened.map_err(std::io::Error::other)??)
                    })
                    .await?
                }
                LocalFile::Descriptor { fd } => adopt(fd)?,
            };
            let node = self.import_file(source, parent, &name, progress, cancel);
            Ok(node.await?.into())
        })
    }

    fn export<'a>(
        &'a self,
        id: u64,
        dest: LocalFile,
        progress: Progress,
        cancel: &'a runtime::Cancellation,
    ) -> Pending<'a, ()> {
        Box::pin(async move {
            match dest {
                LocalFile::Path { path } => {
                    self.export_path(id, Path::new(&path), progress, cancel)
                        .await?
                }
                LocalFile::Descriptor { fd } => {
                    self.export_file(id, adopt(fd)?, progress, cancel).await?
                }
            }
            Ok(())
        })
    }
}

#[uniffi::export]
impl Drive {
    /// Delete what unfinished sends of `name` into `parent` left on the remote.
    pub async fn discard_import(&self, parent: u64, name: String) -> Result<()> {
        self.0.discard(parent, name).await
    }

    /// Send a file of the phone to the drive as the new file `name` in the folder `parent`,
    /// without a local copy. It needs the network. A descriptor that is not a regular file (a
    /// cloud provider's pipe) fails with `needs_staging`: copy it to a file and pass its path.
    pub async fn import_file(
        &self,
        source: LocalFile,
        parent: u64,
        name: String,
        progress: Arc<dyn TransferProgress>,
        cancel: Arc<Cancellation>,
    ) -> Result<Node> {
        self.0
            .import(source, parent, name, report(progress), &cancel.0)
            .await
    }

    /// Write a drive file to a new path, or into a descriptor opened for writing. On failure a
    /// path does not appear; a document behind a descriptor is left to the app to delete.
    pub async fn export_file(
        &self,
        id: u64,
        dest: LocalFile,
        progress: Arc<dyn TransferProgress>,
        cancel: Arc<Cancellation>,
    ) -> Result<()> {
        self.0.export(id, dest, report(progress), &cancel.0).await
    }
}
