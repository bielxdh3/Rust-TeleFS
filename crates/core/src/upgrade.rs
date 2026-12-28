//! Upgrading a drive's volume folder without touching what an older TeleFS reads.
//!
//! Releases up to 1.0.2 open `<drive>/vol` and refuse a newer catalog. This release works in a
//! folder named after its catalog schema, made from a copy of the previous one, which stays as it
//! was so installing the older release again just works. At most one previous folder is kept.

use crate::db::CURRENT_SCHEMA_VERSION;
use crate::error::Result;
use std::path::{Path, PathBuf};

/// The volume folder this release works in.
pub fn volume_dir(drive_dir: &Path) -> PathBuf {
    drive_dir.join(format!("vol-v{CURRENT_SCHEMA_VERSION}"))
}

/// The folder this release uses under a custom cache location, next to the older release's
/// `custom` (cache files are named by node id, which both catalogs hand out independently).
pub fn custom_cache_dir(custom: &Path) -> PathBuf {
    let mut name = custom.as_os_str().to_os_string();
    name.push(format!("-v{CURRENT_SCHEMA_VERSION}"));
    PathBuf::from(name)
}

/// Make [`volume_dir`] from the newest older volume, if it does not exist yet. `custom` is the
/// drive's folder under a custom cache location and `free` the bytes free for the copy.
pub fn upgrade_volume(_drive_dir: &Path, _custom: Option<&Path>, _free: Option<u64>) -> Result<()> {
    Ok(())
}

/// The folder of the older release when it has added files or content since the copy was made.
pub fn changed_by_older_release(_drive_dir: &Path) -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests;
