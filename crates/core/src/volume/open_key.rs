//! A volume whose drive has no password any more: see docs/rust/RECOVERY.md.

use super::Volume;
use crate::crypto::MasterKey;
use crate::error::Result;
use crate::storage::RemoteStorage;
use std::path::Path;

impl<S: RemoteStorage> Volume<S> {
    /// Whether new files are sealed with the volume's key.
    pub fn set_sealing(&self, _on: bool) {}
}

/// Whether `key` opens what is sealed in the catalog in `root`.
pub async fn sealed_part_opens<S: RemoteStorage>(
    _root: &Path,
    _storage: &S,
    _key: &MasterKey,
) -> Result<Option<bool>> {
    Ok(None)
}
