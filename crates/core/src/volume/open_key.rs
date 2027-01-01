//! A volume whose drive has no password any more: it keeps the key to read what is sealed, and
//! sends new files in the clear. See docs/rust/RECOVERY.md.

use super::{PartRec, Volume, part_row, try_holds_a_catalog};
use crate::catalog::NodeId;
use crate::crypto::{BlockCipher, BlockMeta, MasterKey};
use crate::db::Db;
use crate::error::{CoreError, Result};
use crate::storage::RemoteStorage;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

impl<S: RemoteStorage> Volume<S> {
    /// Whether new files are sealed with the volume's key, as they are until told otherwise;
    /// without a key nothing is. Turned off, what is sealed stays readable, and a file with
    /// sealed parts goes on sealed.
    pub fn set_sealing(&self, on: bool) {
        let on = on && self.inner.cipher.is_some();
        self.inner.seals.store(on, Ordering::SeqCst);
    }

    /// Whether `id` is sent sealed: as the volume says, else as what the file already has,
    /// published or on the way. A file keeps one mode, and what it did not change is not sent
    /// again.
    pub(super) fn seals_file(&self, id: NodeId) -> bool {
        if self.inner.seals.load(Ordering::SeqCst) {
            return true;
        }
        if self.inner.cipher.is_none() {
            return false;
        }
        let sealed = self.inner.db.with(|c| {
            Ok(c.query_row(
                "SELECT EXISTS (SELECT 1 FROM parts WHERE node = ?1 AND overhead > 0
                                  AND state <> 'obsolete' AND state IN ('live', 'staged'))
                     OR EXISTS (SELECT 1 FROM upload_attempts a JOIN nodes n ON n.id = a.node
                                 WHERE a.node = ?1 AND a.overhead > 0 AND a.version > n.version)",
                [id as i64],
                |r| r.get(0),
            )?)
        });
        // Unsure reads as sealed: every device of such a drive has the key.
        sealed.unwrap_or(true)
    }

    /// The cipher for a part of `overhead` bytes a block: none for a part in the clear.
    pub(super) fn sealer(&self, overhead: u64) -> Option<Arc<BlockCipher>> {
        self.inner.cipher.as_ref().filter(|_| overhead > 0).cloned()
    }
}

/// Whether `key` opens what is sealed in the catalog in `root`, tried on up to three of its
/// parts. `None`: there is no catalog there, or nothing sealed in it.
pub async fn sealed_part_opens<S: RemoteStorage>(
    root: &Path,
    storage: &S,
    key: &MasterKey,
) -> Result<Option<bool>> {
    if !try_holds_a_catalog(root)? {
        return Ok(None);
    }
    let parts: Vec<PartRec> = Db::open(&root.join("catalog.db"))?.with(|c| {
        // the columns `part_row` reads
        let mut statement = c.prepare(
            "SELECT idx, offset, len, hash, remote_ref, block_size, block_hashes, version,
                    overhead, CASE WHEN seal_node < 0 THEN node ELSE seal_node END,
                    CASE WHEN seal_version < 0 THEN version ELSE seal_version END, ref_offset
             FROM parts WHERE state = 'live' AND overhead > 0 ORDER BY id DESC LIMIT 3",
        )?;
        let rows = statement.query_map([], part_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    })?;
    let cipher = BlockCipher::new(key);
    let (mut refused, mut failed) = (false, None);
    for part in parts {
        let len = part.block_len(0) + part.overhead;
        match storage.get_range(&part.remote, part.ref_offset, len).await {
            // a damaged block says nothing about the key
            Ok(block)
                if part.block_hashes.get(..32)
                    == Some(blake3::hash(&block).as_bytes().as_slice()) =>
            {
                let meta = BlockMeta {
                    node: part.node,
                    version: part.seal,
                    part: part.idx,
                    block: 0,
                };
                if cipher.open(meta, &block).is_ok() {
                    return Ok(Some(true));
                }
                refused = true;
            }
            Ok(_) => failed = Some(CoreError::Integrity("a sealed part is damaged".into())),
            Err(error) => failed = Some(error.into()),
        }
    }
    match failed {
        _ if refused => Ok(Some(false)),
        Some(error) => Err(error),
        None => Ok(None),
    }
}
