//! A folder of this PC watched into a mounted drive: what is new or changed goes to
//! "/Backup/<folder>". On a move the original is deleted once the drive's file list is backed up.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use telefs_core::error::CoreError;
use telefs_core::storage::RemoteStorage;
use telefs_core::volume::{ImportOptions, Volume};
use telefs_ipc::protocol::WatchFolder;
use tokio_util::sync::CancellationToken;

const FILE: &str = "watch.json";

pub(crate) fn load(drive_dir: &Path) -> Option<WatchFolder> {
    serde_json::from_slice(&std::fs::read(drive_dir.join(FILE)).ok()?).ok()
}

pub(crate) fn save(drive_dir: &Path, folder: Option<&WatchFolder>) -> Result<(), String> {
    let file = drive_dir.join(FILE);
    let Some(folder) = folder else {
        return match std::fs::remove_file(file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        };
    };
    let bytes = serde_json::to_vec(folder).map_err(|e| e.to_string())?;
    crate::drive::write_file_atomically(&file, &bytes)
}

/// Size and modification time.
type Stamp = (u64, Option<SystemTime>);

#[derive(Default)]
pub(crate) struct Watching {
    folder: String,
    /// What the last look found: a file is sent only once it holds still between two looks.
    seen: HashMap<PathBuf, Stamp>,
    sent: HashMap<PathBuf, Stamp>,
    /// Originals to delete after the next backup of the file list: (original, stamp, on the drive).
    removable: Vec<(PathBuf, Stamp, String)>,
}

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

/// A file another program is still putting together.
fn unfinished(name: &str) -> bool {
    let name = name.to_lowercase();
    name.starts_with("~$")
        || name == "desktop.ini"
        || name == "thumbs.db"
        || [".tmp", ".part", ".partial", ".crdownload"]
            .iter()
            .any(|end| name.ends_with(end))
}

/// The files under `folder`, with their folder names below it. Links are not followed.
fn files(folder: &Path, below: &mut Vec<String>, out: &mut Vec<(PathBuf, Vec<String>, String)>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let (Ok(kind), Ok(name)) = (entry.file_type(), entry.file_name().into_string()) else {
            continue;
        };
        if kind.is_dir() {
            below.push(name);
            files(&entry.path(), below, out);
            below.pop();
        } else if kind.is_file() && !unfinished(&name) {
            out.push((entry.path(), below.clone(), name));
        }
    }
}

/// `name`, then "stem (2).ext" and so on.
fn numbered(name: &str, n: u32) -> String {
    if n == 1 {
        return name.to_owned();
    }
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem} ({n}).{ext}"),
        _ => format!("{name} ({n})"),
    }
}

/// The drive folder "/Backup/<parts>", made where it is not there.
fn drive_folder<S: RemoteStorage>(volume: &Volume<S>, parts: &[String]) -> Option<String> {
    let mut at = String::new();
    for part in std::iter::once("Backup").chain(parts.iter().map(String::as_str)) {
        at = format!("{at}/{part}");
        match volume.mkdir(&at) {
            Ok(_) | Err(CoreError::AlreadyExists) => {}
            Err(e) => {
                tracing::warn!("watched folder: could not make {at}: {e}");
                return None;
            }
        }
    }
    Some(at)
}

impl Watching {
    /// One look at the folder: sends what is new or changed and has stopped changing.
    pub(crate) async fn look<S: RemoteStorage>(
        &mut self,
        volume: &Volume<S>,
        watch: &WatchFolder,
        cancel: &CancellationToken,
    ) {
        if self.folder != watch.path {
            *self = Self {
                folder: watch.path.clone(),
                ..Self::default()
            };
        }
        if !watch.remove_originals {
            self.removable.clear();
        }
        let root = Path::new(&watch.path);
        let Some(top) = root.file_name().and_then(|name| name.to_str()) else {
            return;
        };
        let mut found = Vec::new();
        files(root, &mut Vec::new(), &mut found);
        for (path, below, name) in found {
            if cancel.is_cancelled() {
                return;
            }
            let Some(now) = stamp(&path) else {
                continue;
            };
            if self.seen.insert(path.clone(), now) != Some(now)
                || self.sent.get(&path) == Some(&now)
            {
                continue;
            }
            let changed = self.sent.contains_key(&path);
            let parts: Vec<String> = std::iter::once(top.to_owned()).chain(below).collect();
            let Some(folder) = drive_folder(volume, &parts) else {
                continue;
            };
            for n in 1.. {
                let dest = format!("{folder}/{}", numbered(&name, n));
                match volume.stat(&dest) {
                    // With no memory of this file, the same name and size is taken to be it.
                    Ok(node) if !changed && node.size == now.0 => {
                        self.sent.insert(path.clone(), now);
                    }
                    Ok(_) => continue,
                    Err(CoreError::NotFound) => {
                        // stopping the drive keeps what was already sent of the file
                        let options = ImportOptions {
                            cancel: cancel.clone(),
                            pause: cancel.clone(),
                            resume: true,
                            ..ImportOptions::default()
                        };
                        match volume.import_file(&path, &dest, &options).await {
                            Ok(_) => {
                                self.sent.insert(path.clone(), now);
                                if watch.remove_originals {
                                    self.removable.push((path.clone(), now, dest));
                                }
                            }
                            Err(e) => tracing::warn!("watched folder: {}: {e}", path.display()),
                        }
                    }
                    Err(e) => tracing::warn!("watched folder: {dest}: {e}"),
                }
                break;
            }
        }
    }

    pub(crate) fn has_originals_to_remove(&self) -> bool {
        !self.removable.is_empty()
    }

    /// Call only once the file list with these files is backed up. An original that changed
    /// since it was sent, or whose copy is gone from the drive, stays.
    pub(crate) fn remove_originals<S: RemoteStorage>(&mut self, volume: &Volume<S>) {
        for (path, sent, dest) in self.removable.drain(..) {
            let kept = stamp(&path) == Some(sent)
                && volume.stat(&dest).is_ok_and(|node| node.size == sent.0);
            if kept && let Err(e) = std::fs::remove_file(&path) {
                tracing::warn!("watched folder: could not delete {}: {e}", path.display());
            }
        }
    }
}
