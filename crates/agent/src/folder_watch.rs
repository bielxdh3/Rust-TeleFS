//! A folder of this PC watched into a mounted drive: what is new or changed goes to
//! "/Backup/<folder>". On a move the original is deleted once the drive's file list is backed up.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};
use telefs_core::error::CoreError;
use telefs_core::storage::RemoteStorage;
use telefs_core::volume::{ImportOptions, Volume};
use telefs_ipc::protocol::WatchFolder;
use tokio_util::sync::CancellationToken;

const FILE: &str = "watch.json";
/// What was sent, kept across restarts.
const SENT: &str = "watch-sent.json";
/// What was sent since the record was last saved, a line per file.
const SENT_LOG: &str = "watch-sent.log";
/// A file that keeps failing is left for 2, 4, ... up to 2^this looks.
const MAX_BACKOFF: u32 = 7;
/// During a pass the record is saved after this many files sent, or this long, which keeps
/// the log short.
const SAVE_FILES: u32 = 100;
const SAVE_AFTER: Duration = Duration::from_secs(10);

pub(crate) fn load(drive_dir: &Path) -> Option<WatchFolder> {
    serde_json::from_slice(&std::fs::read(drive_dir.join(FILE)).ok()?).ok()
}

pub(crate) fn save(drive_dir: &Path, folder: Option<&WatchFolder>) -> Result<(), String> {
    let file = drive_dir.join(FILE);
    let Some(folder) = folder else {
        for file in [file, drive_dir.join(SENT), drive_dir.join(SENT_LOG)] {
            match std::fs::remove_file(file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
                _ => {}
            }
        }
        return Ok(());
    };
    let bytes = serde_json::to_vec(folder).map_err(|e| e.to_string())?;
    crate::drive::write_file_atomically(&file, &bytes)
}

/// Size and modification time.
type Stamp = (u64, Option<SystemTime>);

/// The file on the drive an original was sent to: path, and the node, content version and
/// modification time it had then. Any other content there is not a copy of the original.
type Copied = (String, u64, u64, i64);

fn copied<S: RemoteStorage>(volume: &Volume<S>, dest: String) -> Option<Copied> {
    let node = volume.stat(&dest).ok()?;
    Some((dest, node.id, node.version, node.mtime_ms))
}

/// A line of the log: folder, file, stamp and, when the original is to be deleted, its copy.
type Logged = (String, PathBuf, Stamp, Option<Copied>);

/// Adds to the log. It starts the line, so one cut short by a crash does not spoil the next.
fn log_sent(drive_dir: &Path, line: &Logged) {
    let written = serde_json::to_vec(line)
        .map_err(std::io::Error::from)
        .and_then(|bytes| {
            let mut log = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(drive_dir.join(SENT_LOG))?;
            log.write_all(&[b"\n".as_slice(), &bytes].concat())
        });
    if let Err(e) = written {
        tracing::warn!("watched folder: could not log what was sent: {e}");
    }
}

#[derive(Default)]
pub(crate) struct Watching {
    folder: String,
    /// What the last look found: a file is sent only once it holds still between two looks.
    seen: HashMap<PathBuf, Stamp>,
    sent: HashMap<PathBuf, Stamp>,
    /// Sent before the folder listed empty, as an unmounted volume does: not sent again if
    /// they come back unchanged.
    away: HashMap<PathBuf, Stamp>,
    /// Originals to delete after the next backup of the file list: (original, stamp, on the drive).
    removable: Vec<(PathBuf, Stamp, Copied)>,
    /// No record of this folder yet: a file of the same name and size is taken to be the one here.
    adopt: bool,
    /// What could not be read while adopting: its files are still adopted once it can be.
    unread: HashSet<PathBuf>,
    looks: u32,
    /// Files that failed: (stamp, failures, looks still to skip).
    failed: HashMap<PathBuf, (Stamp, u32, u32)>,
}

#[derive(Serialize, Deserialize)]
struct Record {
    folder: String,
    sent: Vec<(PathBuf, Stamp)>,
    removable: Vec<(PathBuf, Stamp, Copied)>,
    adopt: bool,
    #[serde(default)]
    away: Vec<(PathBuf, Stamp)>,
    #[serde(default)]
    unread: Vec<PathBuf>,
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

/// The files under `folder`, with their folder names below it. Links are not followed. What
/// could not be read goes to `unread`: a file not listed may still be there.
fn files(
    folder: &Path,
    below: &mut Vec<String>,
    out: &mut Vec<(PathBuf, Vec<String>, String)>,
    unread: &mut Vec<PathBuf>,
) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        unread.push(folder.to_path_buf());
        return;
    };
    for entry in entries {
        let Ok((entry, kind)) = entry.and_then(|e| e.file_type().map(|kind| (e, kind))) else {
            unread.push(folder.to_path_buf());
            continue;
        };
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if kind.is_dir() {
            below.push(name);
            files(&entry.path(), below, out, unread);
            below.pop();
        } else if kind.is_file() && !unfinished(&name) {
            out.push((entry.path(), below.clone(), name));
        }
    }
}

type Found = Vec<(PathBuf, Vec<String>, String, Stamp)>;

/// Every file under `root` with its stamp, and what could not be read.
fn scan(root: &Path) -> (Found, Vec<PathBuf>) {
    let (mut listed, mut unread) = (Vec::new(), Vec::new());
    files(root, &mut Vec::new(), &mut listed, &mut unread);
    let found = listed
        .into_iter()
        .filter_map(|(path, below, name)| {
            let now = stamp(&path);
            if now.is_none() {
                unread.push(path.clone());
            }
            Some((path, below, name, now?))
        })
        .collect();
    (found, unread)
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
fn drive_folder<S: RemoteStorage>(volume: &Volume<S>, parts: &[String]) -> Result<String, String> {
    let mut at = String::new();
    for part in std::iter::once("Backup").chain(parts.iter().map(String::as_str)) {
        at = format!("{at}/{part}");
        match volume.mkdir(&at) {
            Ok(_) | Err(CoreError::AlreadyExists) => {}
            Err(e) => return Err(format!("could not make {at}: {e}")),
        }
    }
    Ok(at)
}

/// Send `path` into the drive folder of `parts`; where it is on the drive, and whether it had
/// to be sent.
async fn send<S: RemoteStorage>(
    volume: &Volume<S>,
    path: &Path,
    parts: &[String],
    name: &str,
    size: u64,
    adopt: bool,
    cancel: &CancellationToken,
) -> Result<(String, bool), String> {
    let folder = drive_folder(volume, parts)?;
    let mut n = 1;
    loop {
        let dest = format!("{folder}/{}", numbered(name, n));
        match volume.stat(&dest) {
            Ok(node) if adopt && node.size == size => return Ok((dest, false)),
            Ok(_) => n += 1,
            Err(CoreError::NotFound) => {
                // stopping the drive keeps what was already sent of the file
                let options = ImportOptions {
                    cancel: cancel.clone(),
                    pause: cancel.clone(),
                    resume: true,
                    ..ImportOptions::default()
                };
                return match volume.import_file(path, &dest, &options).await {
                    Ok(_) => Ok((dest, true)),
                    Err(e) => Err(format!("{name}: {e}")),
                };
            }
            Err(e) => return Err(format!("{dest}: {e}")),
        }
    }
}

impl Watching {
    fn open(drive_dir: &Path, folder: &str) -> Self {
        let record = std::fs::read(drive_dir.join(SENT))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Record>(&bytes).ok())
            .filter(|record| record.folder == folder);
        let mut state = Self {
            folder: folder.to_owned(),
            adopt: true,
            ..Self::default()
        };
        if let Some(record) = record {
            state.sent = record.sent.into_iter().collect();
            state.removable = record.removable;
            state.adopt = record.adopt;
            state.away = record.away.into_iter().collect();
            state.unread = record.unread.into_iter().collect();
        }
        if let Ok(log) = std::fs::read(drive_dir.join(SENT_LOG)) {
            for line in log.split(|byte| *byte == b'\n') {
                let Ok((of, path, sent, copy)) = serde_json::from_slice::<Logged>(line) else {
                    continue;
                };
                if of != folder {
                    continue;
                }
                if let Some(copy) = copy {
                    state.removable.push((path.clone(), sent, copy));
                }
                state.sent.insert(path, sent);
            }
        }
        state
    }

    /// Writes the record, off the executor: it holds every file of the folder.
    async fn remember(&self, drive_dir: &Path) {
        let record = Record {
            folder: self.folder.clone(),
            sent: self.sent.iter().map(|(p, s)| (p.clone(), *s)).collect(),
            removable: self.removable.clone(),
            adopt: self.adopt,
            away: self.away.iter().map(|(p, s)| (p.clone(), *s)).collect(),
            unread: self.unread.iter().cloned().collect(),
        };
        let drive_dir = drive_dir.to_path_buf();
        let saved = tokio::task::spawn_blocking(move || {
            // a folder no longer watched leaves no record behind
            if load(&drive_dir).is_none_or(|watch| watch.path != record.folder) {
                return Ok(());
            }
            let bytes = serde_json::to_vec(&record).map_err(|e| e.to_string())?;
            crate::drive::write_file_atomically(&drive_dir.join(SENT), &bytes)?;
            // the record has all the log had
            match std::fs::remove_file(drive_dir.join(SENT_LOG)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            }
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|saved| saved);
        if let Err(e) = saved {
            tracing::warn!("watched folder: could not save what was sent: {e}");
        }
    }

    /// Forgets the files that are no longer in the folder; whether the record changed.
    fn forget_gone(&mut self, found: &Found) -> bool {
        let here: HashSet<&PathBuf> = found.iter().map(|(path, ..)| path).collect();
        let before = self.sent.len();
        if found.is_empty() {
            self.away
                .extend(self.sent.iter().map(|(p, s)| (p.clone(), *s)));
        }
        self.sent.retain(|path, _| here.contains(path));
        self.seen.retain(|path, _| here.contains(path));
        self.failed.retain(|path, _| here.contains(path));
        self.sent.len() != before
    }

    /// One look at the folder: sends what is new or changed and has stopped changing. Returns
    /// the problems not said before.
    pub(crate) async fn look<S: RemoteStorage>(
        &mut self,
        volume: &Volume<S>,
        watch: &WatchFolder,
        drive_dir: &Path,
        cancel: &CancellationToken,
    ) -> Vec<String> {
        let mut problems = Vec::new();
        if self.folder != watch.path {
            *self = Self::open(drive_dir, &watch.path);
        }
        let mut unsaved = !watch.remove_originals && !self.removable.is_empty();
        if unsaved {
            self.removable.clear();
        }
        let root = PathBuf::from(&watch.path);
        let Some(top) = root.file_name().and_then(|name| name.to_str()) else {
            return problems;
        };
        let top = top.to_owned();
        let Ok((found, unread)) = tokio::task::spawn_blocking(move || scan(&root)).await else {
            return problems;
        };
        let whole = unread.is_empty();
        if self.adopt {
            for path in &unread {
                unsaved |= self.unread.insert(path.clone());
            }
        }
        if whole {
            unsaved |= self.forget_gone(&found);
        }
        let listed = !found.is_empty();
        let (mut sent_since, mut saved_at) = (0, Instant::now());
        // false when the pass was cut short
        let through = 'files: {
            for (path, below, name, now) in &found {
                let (path, now) = (path.clone(), *now);
                if cancel.is_cancelled() {
                    break 'files false;
                }
                if self.seen.insert(path.clone(), now) != Some(now)
                    || self.sent.get(&path) == Some(&now)
                {
                    continue;
                }
                if let Some((failed, _, skip)) = self.failed.get_mut(&path)
                    && *failed == now
                    && *skip > 0
                {
                    *skip -= 1;
                    continue;
                }
                // stopped, moved elsewhere or Move switched while the file before was sent
                if load(drive_dir).as_ref() != Some(watch) {
                    break 'files false;
                }
                let changed = self.sent.contains_key(&path);
                let parts: Vec<String> = std::iter::once(top.clone())
                    .chain(below.iter().cloned())
                    .collect();
                let first = self.adopt || self.unread.iter().any(|at| path.starts_with(at));
                let adopt = self.away.get(&path) == Some(&now) || (first && !changed);
                match send(volume, &path, &parts, name, now.0, adopt, cancel).await {
                    Ok((dest, uploaded)) => {
                        self.failed.remove(&path);
                        self.away.remove(&path);
                        self.sent.insert(path.clone(), now);
                        if uploaded {
                            let copy = watch
                                .remove_originals
                                .then(|| copied(volume, dest))
                                .flatten();
                            let line = (watch.path.clone(), path.clone(), now, copy.clone());
                            log_sent(drive_dir, &line);
                            if let Some(copy) = copy {
                                self.removable.push((path, now, copy));
                            }
                        }
                        unsaved = true;
                        sent_since += u32::from(uploaded);
                        if sent_since >= SAVE_FILES
                            || (sent_since > 0 && saved_at.elapsed() >= SAVE_AFTER)
                        {
                            self.remember(drive_dir).await;
                            (unsaved, sent_since, saved_at) = (false, 0, Instant::now());
                        }
                    }
                    Err(_) if cancel.is_cancelled() => break 'files false,
                    Err(problem) => {
                        tracing::warn!("watched folder: {problem}");
                        let failures = match self.failed.get(&path) {
                            Some((failed, n, _)) if *failed == now => n + 1,
                            _ => 1,
                        };
                        if failures == 1 {
                            problems.push(problem);
                        }
                        let skip = 1 << failures.min(MAX_BACKOFF);
                        self.failed.insert(path, (now, failures, skip));
                    }
                }
            }
            true
        };
        // the second look is the first that can send what was there from the start; one that
        // read nothing, as of a folder out of reach, is no look
        if through && (whole || listed) {
            self.looks += 1;
            if self.looks >= 2 && self.adopt {
                self.adopt = false;
                unsaved = true;
            }
        }
        // what has now been read and sent in full is like the rest of the folder
        if through && !self.adopt {
            let before = self.unread.len();
            self.unread.retain(|at| {
                unread
                    .iter()
                    .any(|missed| missed.starts_with(at) || at.starts_with(missed))
                    || found.iter().any(|(path, _, _, now)| {
                        path.starts_with(at) && self.sent.get(path) != Some(now)
                    })
            });
            unsaved |= self.unread.len() != before;
        }
        if unsaved {
            self.remember(drive_dir).await;
        }
        problems
    }

    pub(crate) fn has_originals_to_remove(&self) -> bool {
        !self.removable.is_empty()
    }

    /// Call only once the file list with these files is backed up, with the setting in force
    /// now. An original that changed since it was sent, or whose copy is gone from the drive or
    /// no longer what was sent, stays, and so do all of them once Move is off for this folder.
    pub(crate) async fn remove_originals<S: RemoteStorage>(
        &mut self,
        volume: &Volume<S>,
        watch: Option<&WatchFolder>,
        drive_dir: &Path,
    ) {
        let moving = watch.is_some_and(|w| w.remove_originals && w.path == self.folder);
        for (path, sent, copy) in self.removable.drain(..) {
            let kept = moving
                && stamp(&path) == Some(sent)
                && copied(volume, copy.0.clone()) == Some(copy);
            if kept && let Err(e) = std::fs::remove_file(&path) {
                tracing::warn!("watched folder: could not delete {}: {e}", path.display());
            }
        }
        self.remember(drive_dir).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use telefs_core::storage::MemoryStorage;
    use telefs_core::volume::VolumeConfig;

    #[tokio::test]
    async fn a_folder_unreachable_at_first_does_not_send_its_files_again() {
        let dir = tempfile::tempdir().unwrap();
        let volume = Volume::open(
            &dir.path().join("volume"),
            Arc::new(MemoryStorage::new()),
            VolumeConfig::default(),
        )
        .unwrap();
        let camera = dir.path().join("Camera");
        std::fs::create_dir_all(&camera).unwrap();
        std::fs::write(camera.join("a.jpg"), b"picture").unwrap();
        // the drive already has the file
        volume.mkdir("/Backup").unwrap();
        volume.mkdir("/Backup/Camera").unwrap();
        volume
            .import_file(
                &camera.join("a.jpg"),
                "/Backup/Camera/a.jpg",
                &ImportOptions::default(),
            )
            .await
            .unwrap();
        let drive_dir = dir.path().join("drive");
        std::fs::create_dir_all(&drive_dir).unwrap();
        let watch = WatchFolder {
            path: camera.to_string_lossy().into_owned(),
            remove_originals: false,
        };
        save(&drive_dir, Some(&watch)).unwrap();
        let cancel = CancellationToken::new();
        let mut state = Watching::default();

        let away = dir.path().join("away");
        std::fs::rename(&camera, &away).unwrap();
        for _ in 0..2 {
            state.look(&volume, &watch, &drive_dir, &cancel).await;
        }
        std::fs::rename(&away, &camera).unwrap();
        for _ in 0..2 {
            state.look(&volume, &watch, &drive_dir, &cancel).await;
        }

        assert!(volume.stat("/Backup/Camera/a (2).jpg").is_err());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_subfolder_unreadable_at_first_does_not_send_its_files_again() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let volume = Volume::open(
            &dir.path().join("volume"),
            Arc::new(MemoryStorage::new()),
            VolumeConfig::default(),
        )
        .unwrap();
        let camera = dir.path().join("Camera");
        let trip = camera.join("Trip");
        std::fs::create_dir_all(&trip).unwrap();
        std::fs::write(camera.join("a.jpg"), b"picture").unwrap();
        std::fs::write(trip.join("b.jpg"), b"another picture").unwrap();
        // the drive already has the file of the subfolder
        for folder in ["/Backup", "/Backup/Camera", "/Backup/Camera/Trip"] {
            volume.mkdir(folder).unwrap();
        }
        volume
            .import_file(
                &trip.join("b.jpg"),
                "/Backup/Camera/Trip/b.jpg",
                &ImportOptions::default(),
            )
            .await
            .unwrap();
        let drive_dir = dir.path().join("drive");
        std::fs::create_dir_all(&drive_dir).unwrap();
        let watch = WatchFolder {
            path: camera.to_string_lossy().into_owned(),
            remove_originals: false,
        };
        save(&drive_dir, Some(&watch)).unwrap();
        let cancel = CancellationToken::new();
        let mut state = Watching::default();

        // a handle that shares nothing: the subfolder is there but cannot be listed
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            // FILE_FLAG_BACKUP_SEMANTICS, which opening a folder needs
            .custom_flags(0x0200_0000)
            .open(&trip)
            .unwrap();
        assert!(std::fs::read_dir(&trip).is_err());
        for _ in 0..2 {
            state.look(&volume, &watch, &drive_dir, &cancel).await;
        }
        // and the agent restarts before the subfolder can be read
        let mut state = Watching::default();
        state.look(&volume, &watch, &drive_dir, &cancel).await;
        drop(held);
        for _ in 0..2 {
            state.look(&volume, &watch, &drive_dir, &cancel).await;
        }

        assert!(volume.stat("/Backup/Camera/a.jpg").is_ok());
        assert!(volume.stat("/Backup/Camera/Trip/b (2).jpg").is_err());
    }
}
