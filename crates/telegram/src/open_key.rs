//! When a device believes the key a head carries in the clear, which is how a drive whose
//! password was removed is opened: see docs/rust/RECOVERY.md.

use crate::snapshot::{Head, SnapshotError, SnapshotStore};
use crate::storage::TelegramStorage;
use crate::transport::Transport;
use std::path::Path;
use telefs_core::crypto::MasterKey;
use telefs_core::volume::sealed_part_opens;

/// Whether `open`, the key `head` carries, is this drive's. Anyone who can post in the channel
/// can write the field, so it must open the sealed list the head points at, and be the key this
/// device has, `known`. A device without the key tries it on what is sealed in its own catalog
/// in `volume_root`, which a list made up to fit a planted key cannot pass.
pub async fn believes<T: Transport>(
    storage: &TelegramStorage<T>,
    head: &Head,
    open: &MasterKey,
    known: Option<&MasterKey>,
    volume_root: &Path,
) -> Result<bool, SnapshotError> {
    if known.is_some_and(|known| known != open) {
        return Ok(false);
    }
    let list = SnapshotStore::new(storage.clone(), Some(open.clone()));
    if !list.list_opens(head).await? {
        return Ok(false);
    }
    if known.is_some() {
        return Ok(true);
    }
    let local = sealed_part_opens(volume_root, storage, open).await;
    Ok(local.map_err(|e| SnapshotError::BadCatalog(e.to_string()))? != Some(false))
}
