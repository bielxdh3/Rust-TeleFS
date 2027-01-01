//! Copies inside the drive. Explorer copies by reading and writing, so a copy reaches the
//! uploader as ordinary new data: a part identical to a published one is referenced, not sent.
//! Deletion already counts references by `remote_ref`, and a later write to either file uploads
//! its own new part. A copy into a folder with its own channel gets the part forwarded there.

use super::*;
use crate::stream::PartHashes;

/// Parts an import is about to reference and parts being deleted: never both at once.
#[derive(Default)]
pub(super) struct Claims {
    reusing: HashMap<String, usize>,
    deleting: HashSet<String>,
}

/// Held on one remote part; released on drop.
pub(super) struct Claim {
    all: Arc<Mutex<Claims>>,
    remote: String,
    deleting: bool,
}

impl Drop for Claim {
    fn drop(&mut self) {
        let mut all = lock(&self.all);
        if self.deleting {
            all.deleting.remove(&self.remote);
        } else if let Some(count) = all.reusing.get_mut(&self.remote) {
            *count -= 1;
            if *count == 0 {
                all.reusing.remove(&self.remote);
            }
        }
    }
}

/// `(seal_node, seal_version, ref_offset)`: how a part was sealed and where it starts in its
/// document.
pub(super) type Place = (i64, i64, i64);
/// That of a part uploaded on its own for this row.
pub(super) const OWN_PLACE: Place = (-1, -1, 0);

pub(super) struct SourcePart {
    pub remote: RemoteRef,
    pub hashes: PartHashes,
    pub place: Place,
}

/// The published part may have been dropped between the match and the record of the reference.
/// A part a direct copy that failed left behind counts while it is kept.
pub(super) fn still_live(c: &Connection, remote: &RemoteRef) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS (SELECT 1 FROM parts WHERE remote_ref = ?1
             AND (state = 'live' OR keep_until > ?2))",
        (&remote.0, now_ms()),
        |r| r.get(0),
    )?)
}

impl<S: RemoteStorage> Volume<S> {
    /// Hold `remote` to reference it. `None` when it is being deleted or is already gone.
    pub(super) fn claim_reuse(&self, remote: &RemoteRef) -> Result<Option<Claim>> {
        let claim = {
            let mut all = lock(&self.inner.claims);
            if all.deleting.contains(&remote.0) {
                return Ok(None);
            }
            *all.reusing.entry(remote.0.clone()).or_default() += 1;
            Claim {
                all: self.inner.claims.clone(),
                remote: remote.0.clone(),
                deleting: false,
            }
        };
        // a deletion may have finished since the part was found
        let known = self.inner.db.with(|c| {
            Ok(c.query_row(
                "SELECT EXISTS (SELECT 1 FROM parts WHERE remote_ref = ?1)",
                [&remote.0],
                |r| r.get::<_, bool>(0),
            )?)
        })?;
        Ok(known.then_some(claim))
    }

    /// Hold `remote` to delete it, before checking its references one last time. `None` when
    /// somebody else holds it.
    pub(super) fn claim_delete(&self, remote: &RemoteRef) -> Option<Claim> {
        let mut all = lock(&self.inner.claims);
        if all.reusing.contains_key(&remote.0) || !all.deleting.insert(remote.0.clone()) {
            return None;
        }
        Some(Claim {
            all: self.inner.claims.clone(),
            remote: remote.0.clone(),
            deleting: true,
        })
    }

    /// Where an identical part ends up for `node`: referenced where it is when that is already
    /// the folder's channel, else forwarded there. `None` means upload it, also when a forward
    /// fails or the original's message is gone (one metadata request, only for a match). The flag says whether the part still points at the original's remote message.
    pub(super) async fn placed_part(
        &self,
        node: &Node,
        upload_id: UploadId,
        source: Option<SourcePart>,
    ) -> Result<(Option<SourcePart>, bool)> {
        let Some(mut source) = source else {
            return Ok((None, false));
        };
        let namespace = upload_namespace(&self.inner.catalog, node)?;
        match self
            .inner
            .storage
            .forward_part(namespace, &source.remote, source.hashes.read, upload_id)
            .await
        {
            Ok(None) => match self
                .check_copies(std::slice::from_ref(&source.remote))
                .await
                .pop()
            {
                Some(Err(error)) => {
                    tracing::warn!("could not confirm a published part, uploading it: {error}");
                    Ok((None, false))
                }
                _ => Ok((Some(source), true)),
            },
            // its own message: the original may go. The seal travels with the bytes.
            Ok(Some(remote)) => {
                source.remote = remote;
                Ok((Some(source), false))
            }
            Err(error) => {
                tracing::warn!("could not forward a part, uploading it: {error}");
                Ok((None, false))
            }
        }
    }
}

// Index, offset, block size and overhead must match too: the index is part of what an encrypted
// block authenticates, and reads rely on the rest.
const SAME_PLACE: &str = "len = ?1 AND idx = ?2 AND offset = ?3
    AND block_size = ?4 AND overhead = ?5";

/// A part a file uses, or one a failed direct copy left and that is still kept; also, for an
/// import, one left by an import that did not finish.
fn states(abandoned: bool) -> String {
    if abandoned {
        "state IN ('live', 'obsolete')".into()
    } else {
        format!("(state = 'live' OR keep_until > {})", now_ms())
    }
}

impl<S: RemoteStorage> Volume<S> {
    /// Cheap check before the part is read to hash it.
    pub(super) fn has_reuse_candidate(
        &self,
        idx: u32,
        offset: u64,
        len: u64,
        block_size: u64,
        overhead: u64,
        abandoned: bool,
    ) -> Result<bool> {
        self.inner.db.with(|c| {
            Ok(c.query_row(
                &format!(
                    "SELECT EXISTS (SELECT 1 FROM parts WHERE {} AND {SAME_PLACE})",
                    states(abandoned)
                ),
                (
                    len as i64,
                    idx,
                    offset as i64,
                    block_size as i64,
                    overhead as i64,
                ),
                |r| r.get(0),
            )?)
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn identical_part(
        &self,
        idx: u32,
        offset: u64,
        len: u64,
        block_size: u64,
        overhead: u64,
        content: [u8; 32],
        abandoned: bool,
    ) -> Result<Option<SourcePart>> {
        self.inner.db.with(|c| {
            Ok(c.query_row(
                &format!(
                    "SELECT remote_ref, hash, block_hashes,
                            CASE WHEN seal_node < 0 THEN node ELSE seal_node END,
                            CASE WHEN seal_version < 0 THEN version ELSE seal_version END,
                            ref_offset
                     FROM parts WHERE {} AND {SAME_PLACE}
                       AND COALESCE(content_hash, CASE WHEN overhead = 0 THEN hash END) = ?6
                     ORDER BY id DESC LIMIT 1",
                    states(abandoned)
                ),
                (
                    len as i64,
                    idx,
                    offset as i64,
                    block_size as i64,
                    overhead as i64,
                    content.as_slice(),
                ),
                |r| {
                    let block_hashes: Vec<u8> = r.get(2)?;
                    Ok(SourcePart {
                        remote: RemoteRef(r.get(0)?),
                        hashes: PartHashes {
                            blocks: block_hashes.as_chunks::<32>().0.to_vec(),
                            whole: r.get(1)?,
                            content,
                            read: len + len.div_ceil(block_size) * overhead,
                        },
                        place: (r.get(3)?, r.get(4)?, r.get(5)?),
                    })
                },
            )
            .optional()?)
        })
    }
}
