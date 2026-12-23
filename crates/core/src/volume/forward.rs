//! A copy into a folder with its own channel: a part already published in another channel is
//! forwarded there instead of being sent again.

use super::*;
use crate::stream::PartHashes;

impl<S: RemoteStorage> Volume<S> {
    /// The forwarded copy of a published part identical to the one `reader` produces, if the
    /// backend can make one. Plaintext only: a sealed block is bound to the file it was sealed
    /// for. Any failure leaves the part to be uploaded as usual.
    pub(super) async fn forwarded_part(
        &self,
        node: &Node,
        upload_id: UploadId,
        (offset, len, block_size): (u64, u64, u64),
        reader: impl FnOnce() -> Result<(PartReader, Arc<Mutex<PartHashes>>)>,
    ) -> Result<Option<(RemoteRef, PartHashes)>> {
        const SAME_SHAPE: &str = "state = 'live' AND overhead = 0 AND len = ?1 AND block_size = ?2";
        let shape = (len as i64, block_size as i64);
        // hashing a part that is not wholly local would download it
        let unit = self
            .inner
            .cache
            .entry(node.id)?
            .map_or(self.inner.cfg.block_size, |e| e.res_block.max(1));
        let (first, last) = (offset / unit, (offset + len - 1) / unit);
        let local = self.inner.cache.resident_in(node.id, first, last)?.len() as u64;
        if self.inner.cipher.is_some()
            || local != last - first + 1
            || !self.inner.db.with(|c| {
                Ok(c.query_row(
                    &format!("SELECT EXISTS (SELECT 1 FROM parts WHERE {SAME_SHAPE})"),
                    shape,
                    |r| r.get::<_, bool>(0),
                )?)
            })?
        {
            return Ok(None);
        }
        // an unreadable source is reported by the upload that follows
        let Ok(hashes) = reader().and_then(|(part, _)| Ok(part.drain()?)) else {
            return Ok(None);
        };
        let source = self.inner.db.with(|c| {
            Ok(c.query_row(
                &format!("SELECT remote_ref FROM parts WHERE {SAME_SHAPE} AND hash = ?3 LIMIT 1"),
                (shape.0, shape.1, hashes.whole.as_slice()),
                |r| r.get::<_, String>(0),
            )
            .optional()?)
        })?;
        let Some(source) = source.map(RemoteRef) else {
            return Ok(None);
        };
        let namespace = upload_namespace(&self.inner.catalog, node)?;
        match self
            .inner
            .storage
            .forward_part(namespace, &source, upload_id)
            .await
        {
            Ok(copy) => Ok(copy.map(|remote| (remote, hashes))),
            Err(error) => {
                tracing::warn!("could not forward a part, uploading it: {error}");
                Ok(None)
            }
        }
    }
}
