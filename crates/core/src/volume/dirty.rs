//! Dirty (not yet published) content, kept per block.
//!
//! A block is *resident* when the local cache file is the authority for its bytes. Every
//! other byte of a dirty file lives remotely: in a part already uploaded for the publication
//! in progress (staged), else in the published version below `base_len`, else it is zero. So a
//! write fetches only the blocks it must merge with, and bytes already confirmed remotely can
//! leave the disk (see `spill.rs`) while the file is still being written.

use super::*;
use crate::stream::{PartHashes, Source};

/// How much RAM a refused write still needs; `make_room` retries this reservation before failing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Refusal {
    /// Additional RAM required by the refused write.
    pub(super) need: u64,
    /// Additional dirty cache bytes required by the same operation.
    pub(super) dirty_growth: u64,
}

/// Outcome of one synchronous attempt of a content change.
pub(super) enum Step {
    Done,
    /// These blocks must be fetched first (taken at the given epoch of the node). `keep` are
    /// the blocks the operation is about to use: making room must not release them again.
    Fetch {
        blocks: Vec<u64>,
        epoch: u64,
        keep: Vec<u64>,
    },
    /// The write queue is full: make room, then retry. `refusal`: the RAM that the blocks of
    /// this step take once they are resident, and the room seen before they were refused.
    NeedSpace {
        keep: Vec<u64>,
        refusal: Refusal,
    },
}

/// How a [`Volume::fetch_blocks`] round ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Fetched {
    Done,
    /// The file changed meanwhile: plan again.
    Stale,
    /// The write queue has no room for the blocks. `refusal`: the RAM the refused block takes,
    /// and the room seen before it was refused.
    NoRoom {
        refusal: Refusal,
    },
}

/// Waits between retries of a stalled writer, up to a deadline and not past `cancel`.
pub(super) struct Backoff {
    deadline: std::time::Instant,
    limit: Duration,
    step: Duration,
    cancel: CancellationToken,
}

impl Backoff {
    pub(super) fn new(limit: Duration, cancel: CancellationToken) -> Self {
        Self {
            deadline: std::time::Instant::now() + limit,
            limit,
            step: Duration::from_millis(1),
            cancel,
        }
    }

    /// Reset the no-progress deadline after a chunk was accepted.
    pub(super) fn reset(&mut self) {
        self.deadline = std::time::Instant::now() + self.limit;
        self.step = Duration::from_millis(1);
    }

    /// Sleep before the next try; `false` once the deadline passed or the volume is quiesced.
    pub(super) async fn wait(&mut self) -> bool {
        if self.cancel.is_cancelled() || std::time::Instant::now() >= self.deadline {
            return false;
        }
        let slept = tokio::select! {
            biased;
            () = self.cancel.cancelled() => false,
            () = tokio::time::sleep(self.step) => true,
        };
        if slept {
            self.step = (self.step * 2).min(Duration::from_millis(200));
        }
        slept
    }

    /// Retry RAM backpressure or a transient upload failure until progress or cancellation.
    pub(super) async fn retry(&mut self) -> bool {
        if self.cancel.is_cancelled() {
            return false;
        }
        let slept = tokio::select! {
            biased;
            () = self.cancel.cancelled() => false,
            () = tokio::time::sleep(self.step) => true,
        };
        if slept {
            self.step = (self.step * 2).min(Duration::from_millis(200));
        }
        slept
    }
}

/// Where the content of a dirty file lives besides the local file.
pub(super) struct RemoteView {
    pub base: Vec<PartRec>,
    pub staged: Vec<PartRec>,
    pub base_len: u64,
}

impl RemoteView {
    /// The span (first byte, end) of `[from, to)` whose content exists remotely, if any.
    pub fn span(&self, from: u64, to: u64) -> Option<(u64, u64)> {
        let mut lo = u64::MAX;
        let mut hi = 0;
        for p in &self.staged {
            let (a, b) = (from.max(p.offset), to.min(p.offset + p.len));
            if a < b {
                lo = lo.min(a);
                hi = hi.max(b);
            }
        }
        let b_end = to.min(self.base_len);
        for p in &self.base {
            let (a, b) = (from.max(p.offset), b_end.min(p.offset + p.len));
            if a < b {
                lo = lo.min(a);
                hi = hi.max(b);
            }
        }
        (lo < hi).then_some((lo, hi))
    }
}

/// `[a, b)` minus the sorted, disjoint `cut` ranges.
fn subtract(range: (u64, u64), cut: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let (mut a, b) = range;
    let mut out = Vec::new();
    for &(c0, c1) in cut {
        if c1 <= a || c0 >= b {
            continue;
        }
        if c0 > a {
            out.push((a, c0));
        }
        a = a.max(c1);
        if a >= b {
            break;
        }
    }
    if a < b {
        out.push((a, b));
    }
    out
}

/// Whether staged part `p` has exactly the geometry the upload plans for its index (`ps` bytes
/// per part, `bs` plaintext per block, `overhead` bytes of encryption per block).
pub(super) fn planned_geometry(p: &PartRec, size: u64, ps: u64, bs: u64, overhead: u64) -> bool {
    let off = u64::from(p.idx) * ps;
    off < size
        && (p.offset, p.len, p.block_size, p.overhead) == (off, ps.min(size - off), bs, overhead)
}

impl<S: RemoteStorage> Volume<S> {
    /// Make sure the node has a dirty entry and an upload job. Returns `true` when the entry
    /// was already dirty (an earlier mutation of this publication exists).
    pub(super) fn ensure_dirty(&self, node: &Node, st: &mut NodeState) -> Result<bool> {
        let cache = &self.inner.cache;
        let was_dirty = cache.entry(node.id)?.is_some_and(|e| e.dirty);
        if was_dirty {
            // Rotate before changing bytes so a previous accepted document can never be
            // mistaken for the new content generation. A direct copy only adds bytes that were
            // not there: its parts stay what they were, and keeping the identity lets a part
            // whose answer was lost be found instead of sent again.
            if self.direct_live(node.id).is_none() {
                self.inner
                    .db
                    .tx(|c| Queue::rotate_upload_id_tx(c, node.id))?;
            }
        } else {
            cache.begin_dirty(node.id, node.version, node.size, self.inner.cfg.block_size)?;
            st.staged = false;
        }
        if !st.staged {
            // also revives jobs that already failed or were confirmed for older content
            self.inner.db.tx(|c| Queue::stage_tx(c, node.id))?;
            st.staged = true;
        }
        if !self.being_written(node.id, None) {
            self.inner.queue.list_current_id(node.id)?;
        }
        Ok(was_dirty)
    }

    pub(super) fn remote_view(&self, node: &Node, base_len: u64) -> Result<RemoteView> {
        let id = node.id;
        let (base, staged) = self.inner.db.with(|c| {
            let base = if node.version > 0 && base_len > 0 {
                parts_in(c, id, node.version, "live", 0, u64::MAX)?
            } else {
                Vec::new()
            };
            let staged = parts_in(c, id, node.version + 1, "staged", 0, u64::MAX)?;
            Ok((base, staged))
        })?;
        Ok(RemoteView {
            base,
            staged,
            base_len,
        })
    }

    /// Verified plaintext of `[from, to)` taken from `parts` (which must cover it), without
    /// touching the read cache.
    pub(super) async fn fetch_plain(
        &self,
        parts: &[PartRec],
        from: u64,
        to: u64,
    ) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity((to - from) as usize);
        for p in parts
            .iter()
            .filter(|p| p.offset < to && p.offset + p.len > from)
        {
            let (f, t) = (from.max(p.offset), to.min(p.offset + p.len));
            let (b0, b1) = (
                (f - p.offset) / p.block_size,
                (t - 1 - p.offset) / p.block_size,
            );
            let mut k = b0;
            while k <= b1 {
                let k1 = (k + MAX_RUN_BLOCKS - 1).min(b1);
                let data = self.fetch_run(p, k, k1).await?;
                for j in k..=k1 {
                    let blk = &data[((j - k) * p.block_size) as usize..][..p.block_len(j) as usize];
                    let jstart = p.offset + j * p.block_size;
                    let (a, b) = (f.max(jstart), t.min(jstart + blk.len() as u64));
                    out.extend_from_slice(&blk[(a - jstart) as usize..(b - jstart) as usize]);
                }
                k = k1 + 1;
            }
        }
        if out.len() as u64 != to - from {
            return Err(CoreError::Integrity(
                "remote parts do not cover the requested range".into(),
            ));
        }
        Ok(out)
    }

    /// Content of `[from, to)` of a dirty file as far as it lives remotely: staged parts win
    /// over the published version, and anything else is zero.
    pub(super) async fn compose_remote(
        &self,
        rv: &RemoteView,
        from: u64,
        to: u64,
    ) -> Result<Vec<u8>> {
        let mut out = vec![0u8; (to - from) as usize];
        let mut staged: Vec<(u64, u64)> = rv
            .staged
            .iter()
            .map(|p| (p.offset, p.offset + p.len))
            .collect();
        staged.sort_unstable();
        for (a, b) in subtract((from, to.min(rv.base_len)), &staged) {
            if a < b {
                let bytes = self.fetch_plain(&rv.base, a, b).await?;
                out[(a - from) as usize..(b - from) as usize].copy_from_slice(&bytes);
            }
        }
        for p in rv
            .staged
            .iter()
            .filter(|p| p.offset < to && p.offset + p.len > from)
        {
            let (a, b) = (from.max(p.offset), to.min(p.offset + p.len));
            let bytes = self.fetch_plain(std::slice::from_ref(p), a, b).await?;
            out[(a - from) as usize..(b - from) as usize].copy_from_slice(&bytes);
        }
        Ok(out)
    }

    /// One synchronous attempt to apply a write to a dirty file.
    pub(super) fn write_step(
        &self,
        h: Handle,
        id: NodeId,
        offset: u64,
        end: u64,
        data: &[u8],
    ) -> Result<Step> {
        let guard = self.guard(id);
        let mut st = lock(&guard);
        let node = self.file(id)?;
        self.ensure_not_remote_view(&node)?;
        if st.importing {
            // the import's staged parts are not this write's to compose with (F15)
            return Err(CoreError::AlreadyExists);
        }
        let cache = &self.inner.cache;
        self.ensure_dirty(&node, &mut st)?;
        let ent = cache
            .entry(id)?
            .filter(|e| e.dirty)
            .ok_or_else(|| CoreError::Integrity("dirty entry vanished".into()))?;
        if end > node.size && !ent.volatile {
            self.cut_stale_tail(id, node.size)?;
        }
        let r = ent.res_block;
        let (b0, b1) = (offset / r, (end - 1) / r);
        let resident = cache.resident_in(id, b0, b1)?;
        let rv = self.remote_view(&node, ent.base_len)?;

        // A part already uploaded for this publication is rewritten, so it must come back to
        // disk whole before its remote copy is dropped.
        let touched: Vec<&PartRec> = rv
            .staged
            .iter()
            .filter(|p| p.offset < end && p.offset + p.len > offset)
            .collect();
        let mut fetch: Vec<u64> = Vec::new();
        let mut keep: Vec<u64> = (b0..=b1).collect();
        for p in &touched {
            let (p0, p1) = (p.offset / r, (p.offset + p.len - 1) / r);
            let have = cache.resident_in(id, p0, p1)?;
            fetch.extend((p0..=p1).filter(|b| !have.contains(b)));
            keep.extend(p0..=p1);
        }
        for b in b0..=b1 {
            if resident.contains(&b) {
                continue;
            }
            if let Some((a, z)) = rv.span(b * r, ((b + 1) * r).min(node.size).max(b * r))
                && !(offset <= a && end >= z)
            {
                fetch.push(b);
            }
        }
        if !fetch.is_empty() {
            fetch.sort_unstable();
            fetch.dedup();
            keep.extend(fetch.iter().copied());
            return Ok(Step::Fetch {
                blocks: fetch,
                epoch: st.epoch,
                keep,
            });
        }

        let new_blocks: Vec<u64> = (b0..=b1).filter(|b| !resident.contains(b)).collect();
        let new_size = node.size.max(end);
        cache.mark_write_pending(id)?;
        match cache.mark_resident(id, &new_blocks, new_size) {
            Ok(()) => {}
            Err(CoreError::NoSpace) if self.inner.cfg.staging_limit.is_some() => {
                cache.clear_write_pending(id)?;
                let need = cache.ram_growth(id, new_size, &new_blocks)?;
                let dirty_growth = cache.dirty_growth(id, new_size, &new_blocks)?;
                return Ok(Step::NeedSpace {
                    keep,
                    refusal: Refusal { need, dirty_growth },
                });
            }
            Err(e) => {
                cache.clear_write_pending(id)?;
                return Err(e);
            }
        }
        let mut apply = || -> Result<()> {
            // Only once nothing can refuse the change: a refused write must not make its
            // handle a writer, or the job already queued is held back.
            self.mark_handle_wrote(h);
            cache.mark_open_write(id)?;
            st.bump(offset, end);
            self.note_unsynced(id, &mut st)?;
            self.hook("dirty.bytes");
            for p in &touched {
                self.obsolete_staged_row(id, p)?;
            }
            cache.write_bytes(id, offset, data)?;
            self.inner.catalog.set_size(id, new_size)?;
            cache.clear_write_pending(id)
        };
        if let Err(e) = apply() {
            // the bytes may be missing: those blocks go back to their remote content
            if !ent.volatile && matches!(cache.open_read(id), Err(CoreError::Integrity(_))) {
                // A missing disk file is a known integrity failure, not an interrupted write.
                // Keep the job claimable so upload reports the damage instead of hiding it.
                cache.clear_write_pending(id)?;
            } else {
                self.inner.queue.mark_unverified(id)?;
            }
            let _ = self.release_blocks(id, &new_blocks, node.size);
            // a refused growth also lengthened the blocks that were resident before
            // the catalog's size, not `node.size`: the failure may have come after its commit
            if let Ok(now) = self.inner.catalog.get(id) {
                self.uncount(id, now.size);
            }
            return Err(e);
        }
        Ok(Step::Done)
    }

    /// [`Cache::uncount`] after a refused size change. The refusal is what the caller reports.
    fn uncount(&self, id: NodeId, size: u64) {
        if let Err(e) = self.inner.cache.uncount(id, size) {
            tracing::warn!(node = id, "could not take back the refused length: {e}");
        }
    }

    /// The staged part `p` of the publication in progress is no longer valid. Only that row
    /// goes: another staged part may share its index with a different range.
    pub(super) fn obsolete_staged_row(&self, id: NodeId, p: &PartRec) -> Result<()> {
        let node = self.inner.catalog.get(id)?;
        self.inner
            .db
            .tx(|c| obsolete_staged_row_tx(c, id, node.version + 1, p))
    }

    /// Before a file of length `size` grows: drop what an interrupted shrink may have left past
    /// its end. A missing cache file has nothing to cut and is reported by what reads it.
    /// Disk entries only: RAM data does not outlive a crash, and its blocks are cut without failing.
    fn cut_stale_tail(&self, id: NodeId, size: u64) -> Result<()> {
        match self.inner.cache.shrink_file(id, size) {
            Err(CoreError::Integrity(_)) => Ok(()),
            r => r,
        }
    }

    /// Make the staged parts of the publication in progress match the geometry the upload plans
    /// for it. An index is unique per version, so a staged part of another geometry (left by a
    /// run with other part sizes) can only stay by keeping its index from a planned part. Its
    /// bytes exist only on the remote, so they come back to disk whole and the planned parts
    /// upload them again. Returns `false` when the file changed meanwhile.
    pub(super) async fn regularize_staged(
        &self,
        id: NodeId,
        node: &Node,
        epoch: u64,
        (ps, bs, overhead): (u64, u64, u64),
    ) -> Result<bool> {
        let target = node.version + 1;
        let staged = self
            .inner
            .db
            .with(|c| parts_in(c, id, target, "staged", 0, u64::MAX))?;
        let Some(r) = self
            .inner
            .cache
            .entry(id)?
            .filter(|e| e.dirty)
            .map(|e| e.res_block.max(1))
        else {
            return Ok(false);
        };
        for p in staged
            .iter()
            .filter(|p| !planned_geometry(p, node.size, ps, bs, overhead))
        {
            let (lo, hi) = (p.offset / r, (p.offset + p.len - 1) / r);
            let have = self.inner.cache.resident_in(id, lo, hi)?;
            let blocks: Vec<u64> = (lo..=hi).filter(|b| !have.contains(b)).collect();
            match self.fetch_blocks(id, &blocks, epoch).await? {
                Fetched::Done => {}
                Fetched::Stale => return Ok(false),
                Fetched::NoRoom { .. } => return Err(CoreError::NoSpace),
            }
            let guard = self.guard(id);
            let st = lock(&guard);
            if st.epoch != epoch {
                return Ok(false);
            }
            self.inner.db.tx(|c| {
                let at = next_retention_timestamp_tx(c)?;
                c.execute(
                    "UPDATE parts SET state = 'obsolete', obsolete_at = ?6
                     WHERE node = ?1 AND version = ?2 AND idx = ?3 AND offset = ?4 AND len = ?5
                     AND state = 'staged'",
                    (
                        id as i64,
                        target as i64,
                        p.idx,
                        p.offset as i64,
                        p.len as i64,
                        at,
                    ),
                )?;
                Ok(())
            })?;
        }
        Ok(true)
    }

    /// Forget blocks' residency (durably) and give their disk space back.
    pub(super) fn release_blocks(&self, id: NodeId, blocks: &[u64], size: u64) -> Result<()> {
        if blocks.is_empty() {
            return Ok(());
        }
        let cache = &self.inner.cache;
        let Some(ent) = cache.entry(id)?.filter(|e| e.dirty) else {
            return Ok(());
        };
        self.inner
            .db
            .tx_durable(|c| cache.release_tx(c, id, blocks, size))?;
        let r = ent.res_block;
        for &b in blocks {
            cache.punch(id, b * r, r);
        }
        Ok(())
    }

    /// Fetch whole blocks of a dirty file and make them resident, then retry the caller's
    /// step. Anything that changed meanwhile is dropped and planned again.
    pub(super) async fn fetch_blocks(
        &self,
        id: NodeId,
        blocks: &[u64],
        epoch: u64,
    ) -> Result<Fetched> {
        let (node, ent, rv) = {
            let guard = self.guard(id);
            let _st = lock(&guard);
            let node = self.file(id)?;
            let Some(ent) = self.inner.cache.entry(id)?.filter(|e| e.dirty) else {
                return Ok(Fetched::Stale);
            };
            let rv = self.remote_view(&node, ent.base_len)?;
            (node, ent, rv)
        };
        let r = ent.res_block;
        for &b in blocks {
            let (bs, be) = (b * r, (b + 1) * r);
            let Some((a, z)) = rv.span(bs, be.min(node.size.max(bs))) else {
                continue;
            };
            let bytes = self.compose_remote(&rv, a, z).await?;
            let guard = self.guard(id);
            let st = lock(&guard);
            let still = self
                .inner
                .catalog
                .get(id)
                .is_ok_and(|n| n.version == node.version)
                && self.inner.cache.entry(id)?.is_some_and(|e| e.dirty)
                && !st.changed(epoch, bs, be)
                && self.inner.cache.resident_in(id, b, b)?.is_empty();
            if !still {
                return Ok(Fetched::Stale); // the caller plans again
            }
            let size = self.inner.catalog.get(id)?.size;
            self.inner.cache.mark_write_pending(id)?;
            match self.inner.cache.mark_resident(id, &[b], size) {
                Ok(()) => {}
                Err(CoreError::NoSpace) if self.inner.cfg.staging_limit.is_some() => {
                    self.inner.cache.clear_write_pending(id)?;
                    let need = self.inner.cache.ram_growth(id, size, &[b])?;
                    let dirty_growth = self.inner.cache.dirty_growth(id, size, &[b])?;
                    return Ok(Fetched::NoRoom {
                        refusal: Refusal { need, dirty_growth },
                    });
                }
                Err(e) => {
                    self.inner.cache.clear_write_pending(id)?;
                    return Err(e);
                }
            }
            if let Err(e) = self.inner.cache.write_bytes(id, a, &bytes) {
                self.inner.queue.mark_unverified(id)?;
                let _ = self.release_blocks(id, &[b], size);
                return Err(e);
            }
            self.inner.cache.clear_write_pending(id)?;
        }
        Ok(Fetched::Done)
    }

    /// Reader over `[offset, offset + len)` of the file's current content: bytes the local
    /// file holds come from it, the rest is fetched from the remote while the part streams
    /// out, so a part that changed in a few blocks never has to be rebuilt on disk.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn part_reader(
        &self,
        id: NodeId,
        node: &Node,
        ent: &CacheEntry,
        rv: &RemoteView,
        guard: &Arc<Mutex<NodeState>>,
        epoch: u64,
        (offset, len, block_size): (u64, u64, u64),
        crypt: Option<CryptCtx>,
    ) -> Result<(PartReader, Arc<Mutex<PartHashes>>)> {
        let r = ent.res_block.max(1);
        let (b0, b1) = (offset / r, (offset + len - 1) / r);
        let resident = self.inner.cache.resident_in(id, b0, b1)?;
        let block_span = |b: u64| rv.span(b * r, ((b + 1) * r).min(node.size).max(b * r));
        let remote_backed = (b0..=b1).any(|b| !resident.contains(&b) && block_span(b).is_some());
        let source = if remote_backed {
            let (tx, rx) = tokio::sync::mpsc::channel(2);
            let vol = self.clone();
            let rv = RemoteView {
                base: rv.base.iter().map(PartRec::copy).collect(),
                staged: rv.staged.iter().map(PartRec::copy).collect(),
                base_len: rv.base_len,
            };
            let end = offset + len;
            tokio::spawn(async move {
                let mut pos = offset;
                while pos < end {
                    let n = block_size.min(end - pos);
                    let block = vol
                        .compose_local_remote(id, &resident, &rv, r, pos, pos + n)
                        .await
                        .map_err(std::io::Error::other);
                    let failed = block.is_err();
                    if tx.send(block).await.is_err() || failed {
                        break;
                    }
                    pos += n;
                }
            });
            Source::Blocks(rx)
        } else if ent.volatile {
            Source::Memory(self.inner.cache.memory_reader(id, resident)?)
        } else {
            Source::File(self.inner.cache.open_read(id)?)
        };
        let (reader, hashes) =
            PartReader::from_source(source, offset, len, block_size, guard.clone(), epoch, crypt);
        Ok((
            reader.with_buffer_stats(self.inner.write_buffer_stats.clone()),
            hashes,
        ))
    }

    /// `[from, to)` of a dirty file, taking each residency block from the local file when it
    /// is resident and from the remote view otherwise.
    async fn compose_local_remote(
        &self,
        id: NodeId,
        resident: &std::collections::HashSet<u64>,
        rv: &RemoteView,
        r: u64,
        from: u64,
        to: u64,
    ) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity((to - from) as usize);
        let mut pos = from;
        while pos < to {
            let b = pos / r;
            let stop = ((b + 1) * r).min(to);
            if resident.contains(&b) {
                out.extend(
                    self.inner
                        .cache
                        .read(id, pos, (stop - pos) as usize)?
                        .ok_or_else(|| {
                            CoreError::Integrity("dirty cache block is missing".into())
                        })?,
                );
            } else {
                out.extend(self.compose_remote(rv, pos, stop).await?);
            }
            pos = stop;
        }
        Ok(out)
    }

    /// The published part `b` is still exactly right for the next version: publish the same
    /// remote document again instead of uploading it.
    pub(super) fn reuse_base_part(&self, id: NodeId, target: u64, b: &PartRec) -> Result<()> {
        self.inner.db.tx(|c| {
            c.execute(
                "UPDATE parts SET state = 'obsolete' WHERE node = ?1 AND version = ?2 AND idx = ?3 AND state = 'staged'",
                (id as i64, target as i64, b.idx),
            )?;
            c.execute(
                "INSERT INTO parts(node, version, idx, offset, len, hash, remote_ref, state, block_size, block_hashes, overhead, seal_version, seal_node, ref_offset, content_hash)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'staged', ?8, ?9, ?10, ?11, ?12, ?13,
                         (SELECT content_hash FROM parts
                          WHERE remote_ref = ?7 AND ref_offset = ?13 AND content_hash IS NOT NULL LIMIT 1))",
                (
                    id as i64,
                    target as i64,
                    b.idx,
                    b.offset as i64,
                    b.len as i64,
                    b.hash.as_slice(),
                    &b.remote.0,
                    b.block_size as i64,
                    &b.block_hashes,
                    b.overhead as i64,
                    b.seal as i64,
                    b.node as i64,
                    b.ref_offset as i64,
                ),
            )?;
            Ok(())
        })
    }

    /// Read from a dirty file: resident blocks from the local file, the rest from the remote.
    pub(super) async fn read_dirty(&self, id: NodeId, offset: u64, len: usize) -> Result<Vec<u8>> {
        let end = offset + len as u64;
        let (mut out, segments, rv) = {
            let guard = self.guard(id);
            let _st = lock(&guard);
            let node = self.file(id)?;
            let cache = &self.inner.cache;
            let Some(ent) = cache.entry(id)?.filter(|e| e.dirty) else {
                // published meanwhile: read it as such
                drop(_st);
                return self.read_published(id, &node, offset, len).await;
            };
            let r = ent.res_block;
            let resident = cache.resident_in(id, offset / r, (end - 1) / r)?;
            let mut out = vec![0u8; len];
            let mut segments: Vec<(u64, u64)> = Vec::new();
            let mut pos = offset;
            while pos < end {
                let b = pos / r;
                let stop = ((b + 1) * r).min(end);
                if resident.contains(&b) {
                    let data = cache.read(id, pos, (stop - pos) as usize)?.ok_or_else(|| {
                        CoreError::Integrity("dirty cache data is missing".into())
                    })?;
                    out[(pos - offset) as usize..(stop - offset) as usize].copy_from_slice(&data);
                } else if let Some(last) = segments.last_mut()
                    && last.1 == pos
                {
                    last.1 = stop;
                } else {
                    segments.push((pos, stop));
                }
                pos = stop;
            }
            let rv = if segments.is_empty() {
                None
            } else {
                Some(self.remote_view(&node, ent.base_len)?)
            };
            (out, segments, rv)
        };
        if let Some(rv) = rv {
            for (a, b) in segments {
                let bytes = self.compose_remote(&rv, a, b).await?;
                out[(a - offset) as usize..(b - offset) as usize].copy_from_slice(&bytes);
            }
        }
        Ok(out)
    }

    /// One synchronous attempt to change the length of a file.
    pub(super) fn truncate_step(
        &self,
        id: NodeId,
        len: u64,
        by_import: bool,
        h: Option<Handle>,
    ) -> Result<Step> {
        let guard = self.guard(id);
        let mut st = lock(&guard);
        let node = self.file(id)?;
        self.ensure_not_remote_view(&node)?;
        if st.importing && !by_import {
            return Err(CoreError::AlreadyExists); // as for a write: see `write_step` (F15)
        }
        if len == node.size {
            return self
                .commit_truncate(id, None, h, |_| Ok(()))
                .map(|()| Step::Done); // already that long
        }
        let cache = &self.inner.cache;
        self.ensure_dirty(&node, &mut st)?;
        let ent = cache
            .entry(id)?
            .filter(|e| e.dirty)
            .ok_or_else(|| CoreError::Integrity("dirty entry vanished".into()))?;
        // Only once nothing can refuse the change: a refused truncate must not make its handle
        // a writer, or the job already queued is held back.
        let mark_writer = || -> Result<()> {
            if !by_import {
                if let Some(h) = h {
                    self.mark_handle_wrote(h);
                }
                cache.mark_open_write(id)?;
            }
            Ok(())
        };
        if len > node.size {
            if !ent.volatile {
                self.cut_stale_tail(id, node.size)?;
            }
            st.bump(node.size, len);
            self.note_unsynced(id, &mut st)?;
            match cache.recount(id, len) {
                Ok(()) => {}
                Err(CoreError::NoSpace) if self.inner.cfg.staging_limit.is_some() => {
                    let need = cache.ram_growth(id, len, &[])?;
                    let dirty_growth = cache.dirty_growth(id, len, &[])?;
                    return Ok(Step::NeedSpace {
                        keep: Vec::new(),
                        refusal: Refusal { need, dirty_growth },
                    });
                }
                Err(e) => return Err(e),
            }
            mark_writer().inspect_err(|_| self.uncount(id, node.size))?;
            self.hook("dirty.bytes");
            return self
                .commit_truncate(id, Some(len), h, |_| Ok(()))
                .inspect_err(|_| self.uncount(id, node.size))
                .map(|()| Step::Done);
        }
        let r = ent.res_block;
        let rv = self.remote_view(&node, ent.base_len)?;
        let tail = len / r;
        let mut fetch: Vec<u64> = Vec::new();
        let mut keep: Vec<u64> = Vec::new();
        // staged parts reaching past `len` are dropped; the part of them below it must be local
        for p in rv
            .staged
            .iter()
            .filter(|p| p.offset + p.len > len && p.offset < len)
        {
            let (p0, p1) = (p.offset / r, (len - 1) / r);
            let have = cache.resident_in(id, p0, p1)?;
            fetch.extend((p0..=p1).filter(|b| !have.contains(b)));
            keep.extend(p0..=p1);
        }
        if !len.is_multiple_of(r) && cache.resident_in(id, tail, tail)?.is_empty() {
            let (bs, be) = (tail * r, (tail + 1) * r);
            if rv.span(bs, be.min(len)).is_some() {
                fetch.push(tail);
            }
        }
        if !fetch.is_empty() {
            fetch.sort_unstable();
            fetch.dedup();
            keep.extend(fetch.iter().copied());
            return Ok(Step::Fetch {
                blocks: fetch,
                epoch: st.epoch,
                keep,
            });
        }
        // a damaged cache file fails the truncate before anything changes
        if len > 0 && !ent.volatile {
            cache.shrink_file(id, node.size)?;
        }
        mark_writer()?;
        st.bump_all();
        self.note_unsynced(id, &mut st)?;
        self.hook("dirty.bytes");
        // The new length and everything that goes with it, in one commit: a failure leaves the
        // file as it was, so no cached byte may be destroyed before it.
        self.commit_truncate(id, Some(len), h, |c| {
            for p in rv.staged.iter().filter(|p| p.offset + p.len > len) {
                obsolete_staged_row_tx(c, id, node.version + 1, p)?;
            }
            cache.truncate_resident_tx(c, id, len.div_ceil(r), len)
        })?;
        // The truncate is applied, so it is not reported as failed from here on. Bytes a crash
        // or this failure leaves past the end are cut before the file grows again.
        if let Err(e) = cache.shrink_file(id, len) {
            tracing::warn!(
                node = id,
                "could not cut the cache file after a truncate: {e}"
            );
        }
        Ok(Step::Done)
    }
}

fn obsolete_staged_row_tx(c: &Connection, id: NodeId, target: u64, p: &PartRec) -> Result<()> {
    let at = next_retention_timestamp_tx(c)?;
    c.execute(
        "UPDATE parts SET state = 'obsolete', obsolete_at = ?6
         WHERE node = ?1 AND version = ?2 AND idx = ?3 AND offset = ?4 AND len = ?5
         AND state = 'staged'",
        (
            id as i64,
            target as i64,
            p.idx,
            p.offset as i64,
            p.len as i64,
            at,
        ),
    )?;
    Ok(())
}
