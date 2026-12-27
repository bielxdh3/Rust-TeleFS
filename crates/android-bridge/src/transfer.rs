//! Copying whole files between a drive and the phone. A copy that fails or is cancelled leaves
//! nothing behind that looks like the file. Each one runs on the bridge's runtime to its end, so
//! its cleanup happens even if the app stops waiting for it.

use crate::ahead::ReadAhead;
use crate::error::{BridgeError, ErrorCode};
use crate::facade::{Drive, MAX_READ};
use crate::runtime::{Cancellation, run};
use std::fs::File;
use std::io::{Seek, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, SystemTime};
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
            progress: Some(guarded(progress)),
            replace: false,
            resume: true,
            pause: cancel.pause_token(),
        };
        run(async move { volume.import_open(source, parent, &name, &options).await }).await
    }

    /// Delete what unfinished sends of `name` into the folder `parent` left on the remote.
    pub async fn discard_import(&self, parent: NodeId, name: &str) -> Result<()> {
        let (volume, name) = (self.volume.clone(), name.to_owned());
        run(async move { volume.discard_import(parent, &name).await }).await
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
        let progress = guarded(progress);
        run(async move {
            complete(&volume, id)?;
            Ok::<_, BridgeError>(copy_out(&volume, id, dest, &progress, &token).await?)
        })
        .await
    }

    /// Write the file `id` to the new path `dest`, which gets the content only once it is all
    /// there. It never replaces a file.
    pub async fn export_path(
        &self,
        id: NodeId,
        dest: &Path,
        progress: Progress,
        cancel: &Cancellation,
    ) -> Result<()> {
        let (volume, token) = (self.volume.clone(), cancel.token());
        let (dest, progress) = (dest.to_path_buf(), guarded(progress));
        run(async move {
            complete(&volume, id)?;
            if dest.try_exists().map_err(CoreError::from)? {
                return Err(CoreError::AlreadyExists.into());
            }
            sweep(&dest);
            let aside = aside(&dest);
            let file = File::create_new(&aside).map_err(CoreError::from)?;
            // Held until the copy is in place: it tells other processes that this one is alive.
            // Without locks the sweep leaves it alone too.
            let held = file.try_clone().map_err(CoreError::from)?;
            lock(&held);
            let mut result = copy_out(&volume, id, file, &progress, &token).await;
            if result.is_ok() {
                result = publish(&aside, &dest);
            }
            if result.is_err() {
                let _ = std::fs::remove_file(&aside);
            }
            drop(held);
            result.map_err(BridgeError::from)
        })
        .await
    }
}

/// An export of a file with no content yet would pass for an empty file.
fn complete<S: RemoteStorage>(volume: &Volume<S>, id: NodeId) -> Result<()> {
    if volume.is_incomplete(id)? {
        return Err(ErrorCode::Incomplete.into());
    }
    Ok(())
}

/// A panic in the app's callback must not unwind past the cleanup of the copy it reports on.
fn guarded(progress: Progress) -> Progress {
    Arc::new(move |done, total| {
        let _ = catch_unwind(AssertUnwindSafe(|| progress(done, total)));
    })
}

/// Tells the unfinished copies of this process from those a dead one left, whatever its id was.
static SESSION: LazyLock<String> = LazyLock::new(|| {
    let since = SystemTime::UNIX_EPOCH.elapsed().unwrap_or_default();
    format!(".telefs-{:x}.", since.as_nanos())
});

/// Where a copy is written until it is complete: beside `dest`, under a name of its own.
fn aside(dest: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    dest.with_file_name(format!("{}{n}.part", *SESSION))
}

/// Remove the unfinished copies that killed processes left beside `dest`.
fn sweep(dest: &Path) {
    let folder = match dest.parent() {
        Some(folder) if !folder.as_os_str().is_empty() => folder,
        _ => Path::new("."),
    };
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !is_copy_name(name) || name.starts_with(&*SESSION) {
            continue;
        }
        // Removed only if nobody is writing it, and held while it is removed.
        if let Some(_held) = idle(&entry.path()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Whether [`aside`] could have made `name`: `.telefs-<hex>.<n>.part`, or `-<n>` before that.
fn is_copy_name(name: &str) -> bool {
    let Some(middle) = name
        .strip_prefix(".telefs-")
        .and_then(|rest| rest.strip_suffix(".part"))
    else {
        return false;
    };
    middle.split_once(['.', '-']).is_some_and(|(session, n)| {
        !session.is_empty()
            && session.bytes().all(|b| b.is_ascii_hexdigit())
            && !n.is_empty()
            && n.bytes().all(|b| b.is_ascii_digit())
    })
}

/// An exclusive lock that does not wait; it goes when the file is closed. False: somebody else
/// holds one, or there are no locks here.
#[cfg(unix)]
fn lock(file: &File) -> bool {
    use std::os::fd::AsRawFd;
    // SAFETY: `flock` only acts on a descriptor `file` keeps open.
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

/// Windows needs none: the writer's open handle is what [`idle`] sees.
#[cfg(windows)]
fn lock(_file: &File) -> bool {
    true
}

/// `path`, held, if nobody is writing it.
#[cfg(unix)]
fn idle(path: &Path) -> Option<File> {
    File::open(path).ok().filter(lock)
}

#[cfg(windows)]
fn idle(path: &Path) -> Option<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_DELETE: u32 = 4;
    // Refused while another handle reads or writes the file.
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_DELETE)
        .open(path)
        .ok()
}

/// Move the finished copy to `dest`, unless something is there by now. A rename alone would
/// replace it, so the name is claimed first; hard links are not allowed to Android apps.
fn publish(aside: &Path, dest: &Path) -> std::result::Result<(), CoreError> {
    File::create_new(dest).map_err(|error| match error.kind() {
        std::io::ErrorKind::AlreadyExists => CoreError::AlreadyExists,
        _ => error.into(),
    })?;
    std::fs::rename(aside, dest).map_err(|error| {
        let _ = std::fs::remove_file(dest);
        error.into()
    })
}

async fn copy_out<S: RemoteStorage>(
    volume: &Volume<S>,
    id: NodeId,
    dest: File,
    progress: &Progress,
    token: &CancellationToken,
) -> std::result::Result<(), CoreError> {
    #[cfg(unix)]
    nonblocking(&dest)?;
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
        let cancel = token.clone();
        tokio::task::spawn_blocking(move || write_out(&out, &data, &cancel))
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

/// Makes a write into a full pipe return instead of waiting, so that a cancel is seen. A regular
/// file ignores it.
#[cfg(unix)]
fn nonblocking(file: &File) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: both calls only read and set the flags of a descriptor `file` keeps open.
    let set = unsafe {
        let flags = libc::fcntl(file.as_raw_fd(), libc::F_GETFL);
        flags >= 0 && libc::fcntl(file.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) >= 0
    };
    if set {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// `write_all`, giving up on a cancel while the destination takes nothing.
fn write_out(
    mut dest: &File,
    mut data: &[u8],
    token: &CancellationToken,
) -> std::result::Result<(), CoreError> {
    while !data.is_empty() {
        match dest.write(data) {
            Ok(0) => return Err(std::io::Error::from(std::io::ErrorKind::WriteZero).into()),
            Ok(n) => data = &data[n..],
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if token.is_cancelled() {
                    return Err(CoreError::Cancelled);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}
