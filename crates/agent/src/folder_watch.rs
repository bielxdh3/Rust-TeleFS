//! A folder of this PC watched into a mounted drive: what is new or changed goes to
//! "/Backup/<folder>". On a move the original is deleted once the drive's file list is backed up.

use std::path::Path;
use telefs_ipc::protocol::WatchFolder;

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
