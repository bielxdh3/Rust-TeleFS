//! Copying whole files between a drive and the phone. A copy that fails or is cancelled leaves
//! nothing behind that looks like the file. Each one runs on the bridge's runtime to its end, so
//! its cleanup happens even if the app stops waiting for it.

use crate::ahead::ReadAhead;
use crate::error::BridgeError;
use crate::facade::{Drive, MAX_READ};
use crate::runtime::{Cancellation, run};
use std::fs::File;
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use telefs_core::catalog::{Node, NodeId};
use telefs_core::error::CoreError;
use telefs_core::storage::RemoteStorage;
use telefs_core::volume::{Handle, ImportOptions, Volume};
use tokio_util::sync::CancellationToken;

/// Called as a copy goes on with `(bytes done, size of the file)`.
pub type Progress = Arc<dyn Fn(u64, u64) + Send + Sync>;

type Result<T> = std::result::Result<T, BridgeError>;

impl<S: RemoteStorage> Drive<S> {
    /// Send `source` straight to the remote as the new file `name` in the folder `parent`, with
    /// no local copy (see [`Volume::import_open`]). It never replaces a file. A source that is
    /// not a regular file, such as a pipe, is refused as `needs_staging`.
    pub async fn import_file(
        &self,
        source: File,
        parent: NodeId,
        name: &str,
        progress: Progress,
        cancel: &Cancellation,
    ) -> Result<Node> {
        let (volume, name) = (self.volume.clone(), name.to_owned());
        let options = ImportOptions {
            cancel: cancel.token(),
            progress: Some(progress),
            replace: false,
        };
        run(async move { volume.import_open(source, parent, &name, &options).await }).await
    }

    /// Write the file `id` into `dest`, an open and writable file such as the document the
    /// system picker created. If the copy fails after writing to it, `dest` is left empty: the
    /// app deletes the document.
    pub async fn export_file(
        &self,
        id: NodeId,
        dest: File,
        progress: Progress,
        cancel: &Cancellation,
    ) -> Result<()> {
        let (volume, token) = (self.volume.clone(), cancel.token());
        run(async move { copy_out(&volume, id, dest, &progress, &token).await }).await
    }

    /// Write the file `id` to the new path `dest`, which appears only once it is complete.
    pub async fn export_path(
        &self,
        id: NodeId,
        dest: &Path,
        progress: Progress,
        cancel: &Cancellation,
    ) -> Result<()> {
        let (volume, token) = (self.volume.clone(), cancel.token());
        let dest = dest.to_path_buf();
        run(async move {
            if dest.try_exists()? {
                return Err(CoreError::AlreadyExists);
            }
            let aside = aside(&dest);
            let file = File::create_new(&aside)?;
            let mut result = copy_out(&volume, id, file, &progress, &token).await;
            if result.is_ok() {
                result = std::fs::rename(&aside, &dest).map_err(CoreError::from);
            }
            if result.is_err() {
                let _ = std::fs::remove_file(&aside);
            }
            result
        })
        .await
    }
}

/// Where a copy is written until it is complete: beside `dest`, under a name of its own.
fn aside(dest: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    dest.with_file_name(format!(".telefs-{}-{n}.part", std::process::id()))
}

async fn copy_out<S: RemoteStorage>(
    volume: &Volume<S>,
    id: NodeId,
    dest: File,
    progress: &Progress,
    token: &CancellationToken,
) -> std::result::Result<(), CoreError> {
    let handle = volume.open_id(id)?;
    let ahead = ReadAhead::default();
    let dest = Arc::new(dest);
    let mut wrote = false;
    let result = async {
        // A pipe cannot be rewound, and is at its start anyway.
        let _ = (&*dest).rewind();
        let size = copy(volume, handle, &ahead, &dest, &mut wrote, progress, token).await?;
        // A document that was not truncated may be longer than what went into it.
        if dest.metadata()?.is_file() {
            dest.set_len(size)?;
            dest.sync_all()?;
        }
        Ok(())
    }
    .await;
    ahead.stop();
    let result = result.and(volume.close(handle));
    if result.is_err() && wrote {
        let _ = dest.set_len(0);
    }
    result
}

/// One chunk at a time, so memory does not grow with the file; returns its size.
async fn copy<S: RemoteStorage>(
    volume: &Volume<S>,
    handle: Handle,
    ahead: &ReadAhead,
    dest: &Arc<File>,
    wrote: &mut bool,
    progress: &Progress,
    token: &CancellationToken,
) -> std::result::Result<u64, CoreError> {
    let changed = || CoreError::SourceChanged("the file changed while it was being copied".into());
    let start = volume.fstat(handle)?;
    let mut done = 0;
    while done < start.size {
        if token.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        let len = (start.size - done).min(u64::from(MAX_READ)) as usize;
        let data = ahead.read(volume, handle, done, len, token).await?;
        if data.is_empty() {
            return Err(changed());
        }
        done += data.len() as u64;
        *wrote = true;
        let out = dest.clone();
        // A pipe can block for as long as its reader takes.
        tokio::task::spawn_blocking(move || (&*out).write_all(&data))
            .await
            .map_err(std::io::Error::other)??;
        progress(done, start.size);
    }
    let end = volume.fstat(handle)?;
    if (end.size, end.mtime_ms) != (start.size, start.mtime_ms) {
        return Err(changed());
    }
    if token.is_cancelled() {
        return Err(CoreError::Cancelled);
    }
    Ok(done)
}
