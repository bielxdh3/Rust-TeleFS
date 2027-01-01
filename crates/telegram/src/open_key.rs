//! When a device believes the key a head carries in the clear: see docs/rust/RECOVERY.md.

use crate::snapshot::{Head, SnapshotError};
use crate::storage::TelegramStorage;
use crate::transport::Transport;
use std::path::Path;
use telefs_core::crypto::MasterKey;

/// Whether `open`, the key `head` carries, is this drive's.
pub async fn believes<T: Transport>(
    _storage: &TelegramStorage<T>,
    _head: &Head,
    _open: &MasterKey,
    _known: Option<&MasterKey>,
    _volume_root: &Path,
) -> Result<bool, SnapshotError> {
    Ok(false)
}
