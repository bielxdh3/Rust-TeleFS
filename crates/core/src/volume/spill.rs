//! Progressive upload while a file is still being written, and the release of local bytes
//! the remote already confirmed. Backpressure: a writer waits while the queue drains.
//!
//! A block leaves the disk only after (1) the remote confirmed the part holding it, and (2)
//! the journal recorded that part (a durable transaction that also forgets the block's
//! residency). A crash in between leaves the block resident, never missing.

use super::dirty::{Backoff, Refusal, planned_geometry};
use super::*;
use std::collections::{HashMap, HashSet};
use std::time::Instant;

/// Largest part uploaded while its blocks live in RAM, unless a person chose another size.
pub(super) const MEMORY_STAGING_PART_CAP: u64 = 32 << 20;

/// Complete parts of a file chosen for upload, and what uploading them needs.
struct PartPlan {
    node: Node,
    parts: Vec<u64>,
    epoch: u64,
    publication_id: UploadId,
}

/// The parts of one file a writer sent out and that are still on the network.
#[derive(Default)]
pub(super) struct SpillWindow {
    /// The node's upload lock, held by the parts in flight (each owns a clone): it is released
    /// when the last of them finishes, whoever waits on it.
    lock: Mutex<std::sync::Weak<tokio::sync::OwnedMutexGuard<()>>>,
    pub(super) state: Mutex<WindowState>,
    pub(super) done: tokio::sync::Notify,
}

/// A finished part's result, with the epoch and byte range of the content it was cut from
/// (`None` for a cancel).
pub(super) type FinishedPart = (Option<(u64, u64, u64)>, Result<Spilled>);

#[derive(Default)]
pub(super) struct WindowState {
    in_flight: HashSet<u64>,
    /// What finished parts reported, for the next writer that waits.
    pub(super) results: std::collections::VecDeque<FinishedPart>,
}

/// What one attempt to upload a part early did.
pub(super) enum Spilled {
    Uploaded,
    /// A write touched the part meanwhile: its upload is void, try again.
    Superseded,
    Nothing,
}

impl<S: RemoteStorage> Volume<S> {
    /// Changes the part size of the parts planned from now on.
    pub fn set_part_size(&self, bytes: u64) {
        let bytes = bytes.max(1);
        self.inner.part_size.store(bytes, Ordering::Relaxed);
        self.inner.memory_part_cap.store(bytes, Ordering::Relaxed);
        let (overhead, block_size, part) = self.part_geometry();
        let remote = part.saturating_add(part.div_ceil(block_size).saturating_mul(overhead));
        let budget = remote.saturating_mul(self.inner.max_upload_parts as u64);
        self.inner.upload_bytes.grow(budget as usize);
    }

    /// [`Volume::part_geometry`] for file `id`: a file already being uploaded keeps its part size.
    pub(super) fn file_geometry(&self, id: NodeId) -> (u64, u64, u64) {
        let (overhead, bs, ps) = self.part_geometry();
        let pinned = lock(&self.inner.pinned_parts).get(&id).copied();
        (overhead, bs, pinned.unwrap_or(ps))
    }

    /// Call under the node guard, with the size [`Volume::file_geometry`] gave under it.
    pub(super) fn pin_part_size(&self, id: NodeId, ps: u64) {
        let mut pinned = lock(&self.inner.pinned_parts);
        pinned.entry(id).or_insert(ps);
        self.apply_staging_limit(&pinned);
    }

    pub(super) fn unpin_part_size(&self, id: NodeId) {
        let mut pinned = lock(&self.inner.pinned_parts);
        if pinned.remove(&id).is_some() {
            self.apply_staging_limit(&pinned);
        }
    }

    /// A RAM buffer smaller than a pinned part could never send it, so a shrink waits for the
    /// files that started with larger parts.
    pub(super) fn apply_staging_limit(&self, pinned: &HashMap<NodeId, u64>) {
        if self.inner.cfg.memory_staging && self.inner.cfg.staging_limit.is_some() {
            let wanted = self.inner.staging_wanted.load(Ordering::Relaxed);
            let largest = pinned.values().copied().max().unwrap_or(0);
            self.inner.cache.set_staging_limit(wanted.max(largest));
        }
    }

    /// `(encryption overhead per block, plaintext block size, part size)` of new parts. With a
    /// staging limit the part size is capped at half of it and aligned to the residency block,
    /// so a part is a whole number of blocks and one part uploads while the next fills.
    pub(super) fn part_geometry(&self) -> (u64, u64, u64) {
        let (overhead, bs) = match self.inner.cipher {
            Some(_) => (
                BLOCK_OVERHEAD,
                self.inner
                    .cfg
                    .block_size
                    .saturating_sub(BLOCK_OVERHEAD)
                    .max(1),
            ),
            None => (0, self.inner.cfg.block_size),
        };
        let max_remote = self.inner.storage.max_part_size();
        let fit = match max_remote / (bs + overhead) {
            0 => max_remote.saturating_sub(overhead).max(1),
            blocks if overhead > 0 => blocks * bs,
            _ => max_remote,
        };
        let wanted = self.inner.part_size.load(Ordering::Relaxed);
        let mut ps = wanted.min(fit).max(1);
        if self.inner.cfg.staging_limit.is_some() {
            let limit = self.inner.staging_wanted.load(Ordering::Relaxed);
            let r = self.inner.cfg.block_size.max(1);
            ps = ps.min(limit / 2);
            if self.inner.cfg.memory_staging {
                // A writer blocked on a full RAM buffer waits for a whole part to be confirmed;
                // small parts keep that wait (and so the latency of a cancelled copy) short.
                ps = ps.min(self.inner.memory_part_cap.load(Ordering::Relaxed));
            }
            ps = (ps / r).max(1) * r;
        }
        (overhead, bs, ps)
    }

    /// The error of a writer that stopped waiting for room: `Cancelled` once it is stopped (the
    /// caller is going away, so a full queue is not the answer), else `err`.
    fn stopped_waiting(err: CoreError, stop: &CancellationToken) -> CoreError {
        if stop.is_cancelled() {
            CoreError::Cancelled
        } else {
            err
        }
    }

    /// The retry can proceed only when both RAM and durable dirty staging have room. A restored
    /// disk-backed file may consume the latter while using none of the RAM write buffer.
    fn reservation_fits(&self, id: NodeId, refusal: Refusal) -> Result<bool> {
        Ok(self.inner.cache.ram_reservation_fits(refusal.need)
            && self
                .inner
                .cache
                .dirty_reservation_fits(id, refusal.dirty_growth)?)
    }

    /// Spill a local part while listening for shared RAM returned by another volume. Either
    /// event is useful: a slow or offline local upload must not hide a release that lets this
    /// writer continue.
    async fn spill_or_shared_release(
        &self,
        id: NodeId,
        keep: &[u64],
        need: u64,
        ram_released: &mut Option<tokio::sync::watch::Receiver<u64>>,
        stop: &CancellationToken,
    ) -> Result<Option<Spilled>> {
        if self.inner.cfg.memory_staging
            && self.inner.cache.ram_held_elsewhere(need)
            && let Some(released) = ram_released.as_mut()
        {
            return tokio::select! {
                biased;
                () = stop.cancelled() => Err(CoreError::Cancelled),
                changed = released.changed() => {
                    if changed.is_ok() { Ok(None) } else { Err(CoreError::NoSpace) }
                }
                spilled = self.spill_some_until(id, keep, stop) => spilled.map(Some),
            };
        }
        self.spill_some_until(id, keep, stop).await.map(Some)
    }

    /// The write queue is full: make room, or wait for the uploads to do so. Fails with
    /// `NoSpace` when nothing can free space (or the wait ran out); a network that stays down
    /// past the wait surfaces as its own transient error. `keep`: blocks the caller is about
    /// to use, which must stay on disk. `refusal`: the RAM the write still has to hold, and the
    /// room seen when it was refused (see [`Refusal`]).
    pub(super) async fn make_room(
        &self,
        id: NodeId,
        wait: &mut Backoff,
        keep: &[u64],
        refusal: Refusal,
        stop: &CancellationToken,
    ) -> Result<()> {
        self.hook("make_room.decide");
        if self.inner.cfg.staging_limit.is_none() {
            return Err(CoreError::NoSpace);
        }
        // Subscribe before retrying so a shared-budget release cannot slip between the failed
        // reservation and the decision to wait or fail.
        let mut ram_released = self.inner.cache.ram_release_listener();
        if self.reservation_fits(id, refusal)? {
            return Ok(());
        }
        // 1. bytes the remote already holds can simply leave the disk
        if self.release_confirmed(id, keep)? > 0 {
            return Ok(());
        }
        // 2. other files may hold confirmed bytes too. Check for staged parts in one
        // catalog query so a buffer full of small files does not need a scan per file.
        let others = self.inner.db.with(|c| {
            let mut st = c.prepare(
                "SELECT e.node, n.size, EXISTS (
                    SELECT 1 FROM parts p WHERE p.node = e.node AND p.version = n.version + 1
                    AND p.state = 'staged' AND p.state <> 'obsolete'
                 )
                 FROM cache_entries e JOIN nodes n ON n.id = e.node
                 WHERE e.dirty = 1 AND e.node <> ?1 AND n.deleted = 0",
            )?;
            let rows = st.query_map([id as i64], |r| {
                Ok((
                    r.get::<_, i64>(0)? as u64,
                    r.get::<_, i64>(1)? as u64,
                    r.get::<_, bool>(2)?,
                ))
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })?;
        for &(other, _, staged) in &others {
            if staged && self.release_confirmed(other, &[])? > 0 {
                return Ok(());
            }
        }
        self.hook("make_room.final");
        if self.reservation_fits(id, refusal)? {
            return Ok(());
        }
        // 3. send a complete part of this file
        match self
            .spill_or_shared_release(id, keep, refusal.need, &mut ram_released, stop)
            .await
        {
            Ok(None | Some(Spilled::Uploaded | Spilled::Superseded)) => return Ok(()),
            Ok(Some(Spilled::Nothing)) => {}
            Err(CoreError::Storage(e)) if e.transient => {
                // A RAM-backed writer keeps retrying while the network may recover.
                let retry = if self.inner.cfg.memory_staging {
                    wait.retry().await
                } else {
                    wait.wait().await
                };
                return if retry {
                    Ok(())
                } else {
                    Err(Self::stopped_waiting(CoreError::Storage(e), stop))
                };
            }
            Err(e) => return Err(e),
        }
        // 4. send complete parts from other dirty files if this is a RAM buffer.
        if self.inner.cfg.memory_staging {
            for &(other, size, _) in &others {
                if size < self.file_geometry(other).2 {
                    continue;
                }
                match self
                    .spill_or_shared_release(other, &[], refusal.need, &mut ram_released, stop)
                    .await
                {
                    Ok(None | Some(Spilled::Uploaded | Spilled::Superseded)) => return Ok(()),
                    Ok(Some(Spilled::Nothing)) => {}
                    Err(CoreError::Storage(e)) if e.transient => {
                        let retry = wait.retry().await;
                        return if retry {
                            Ok(())
                        } else {
                            Err(Self::stopped_waiting(CoreError::Storage(e), stop))
                        };
                    }
                    // another file's error is that file's to report, not this writer's
                    Err(CoreError::Storage(e)) => {
                        tracing::warn!(reason = %e, "could not send another file to free RAM");
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        // Closed small files can be uploadable only through the queue: they are shorter than a
        // part, so neither the writer's spill window nor the other-file scan above can send them.
        // Stats read while the file is paused show nothing under way, even if it has been
        // resumed by the time the pause is checked below, so the pause is noted here too.
        let mut held = self.inner.queue.is_paused(id)?;
        let mut q = self.inner.queue.stats()?;
        if self.inner.cfg.memory_staging && q.queued > 0 {
            let mut reports = Vec::new();
            while let Some(batch) = self.process_batch(stop).await? {
                // Return the writer as soon as its retry can fit. Unrelated uploads are
                // still queued for the uploader.
                if self.reservation_fits(id, refusal)? {
                    return Ok(());
                }
                reports.extend(batch);
            }
            let mut transient_failure = false;
            for report in reports
                .iter()
                .filter(|r| r.outcome == UploadOutcome::Failed)
            {
                let Some(job) = self.inner.queue.job(report.node)? else {
                    continue;
                };
                let mine = report.node == id;
                let Some(message) = job.last_error else {
                    if !mine {
                        continue;
                    }
                    return Err(CoreError::Storage(StorageError::permanent(
                        "queued upload failed while freeing RAM",
                    )));
                };
                if message.strip_prefix("transient storage error: ").is_some() {
                    self.inner.queue.retry_failed_node(report.node)?;
                    transient_failure = true;
                } else if !mine {
                    // it stays failed, with its reason, for the window to show
                    continue;
                } else if let Some(message) = message.strip_prefix("permanent storage error: ") {
                    return Err(CoreError::Storage(StorageError::permanent(message)));
                } else {
                    return Err(CoreError::Storage(StorageError::permanent(message)));
                }
            }
            if transient_failure || !reports.is_empty() {
                return if wait.retry().await {
                    Ok(())
                } else {
                    Err(Self::stopped_waiting(CoreError::Cancelled, stop))
                };
            }
            held |= self.inner.queue.is_paused(id)?;
            q = self.inner.queue.stats()?;
        }
        self.hook("make_room.paused");
        // A paused file sends nothing more: its writer waits for the resume.
        if held || self.inner.queue.is_paused(id)? {
            tokio::select! {
                () = stop.cancelled() => return Err(CoreError::Cancelled),
                () = tokio::time::sleep(Duration::from_millis(100)) => return Ok(()),
            }
        }
        // 5. uploads under way (here or elsewhere) will free space, and so will the RAM that
        // another volume holds under the shared budget once its uploads confirm
        let may_release_ram = self.inner.cache.ram_held_elsewhere(refusal.need);
        if self.reservation_fits(id, refusal)? {
            return Ok(());
        }
        // RAM-backed volumes already tried every dirty file for confirmed bytes and complete
        // parts above. Only another volume can now release useful RAM; queued jobs with no
        // complete part must not turn the buffer wait into an unbounded quiet-timer wait.
        let can_make_room = if self.inner.cfg.memory_staging {
            q.queued + q.uploading > 0 || may_release_ram
        } else {
            q.queued + q.uploading > 0 || self.inner.cache.at_disk_reserve()
        };
        if can_make_room {
            if let Some(released) = ram_released.as_mut() {
                if self.inner.cfg.memory_staging {
                    return tokio::select! {
                        biased;
                        () = stop.cancelled() => Err(CoreError::Cancelled),
                        changed = released.changed() => {
                            if changed.is_ok() { Ok(()) } else { Err(CoreError::NoSpace) }
                        }
                        keep_waiting = wait.retry() => {
                            if keep_waiting { Ok(()) } else { Err(Self::stopped_waiting(CoreError::NoSpace, stop)) }
                        }
                    };
                }
                return tokio::select! {
                    biased;
                    changed = released.changed() => {
                        if changed.is_ok() { Ok(()) } else { Err(CoreError::NoSpace) }
                    }
                    keep_waiting = wait.wait() => {
                        if keep_waiting { Ok(()) } else { Err(Self::stopped_waiting(CoreError::NoSpace, stop)) }
                    }
                };
            }
            if self.inner.cfg.memory_staging {
                return if wait.retry().await {
                    Ok(())
                } else {
                    Err(Self::stopped_waiting(CoreError::NoSpace, stop))
                };
            }
            return if wait.wait().await {
                Ok(())
            } else {
                Err(Self::stopped_waiting(CoreError::NoSpace, stop))
            };
        }
        if self.reservation_fits(id, refusal)? {
            return Ok(());
        }
        // A release during the scan may already belong to a writer whose file was not in
        // the scan. Retry with a fresh set of candidates before reporting that nothing fits.
        if ram_released
            .as_ref()
            .is_some_and(|released| released.has_changed().unwrap_or(false))
        {
            return Ok(());
        }
        Err(CoreError::NoSpace)
    }

    /// Drop the local copy of resident blocks that parts uploaded for this publication already
    /// hold. Returns how many blocks were released.
    pub(super) fn release_confirmed(&self, id: NodeId, keep: &[u64]) -> Result<usize> {
        let guard = self.guard(id);
        let _st = lock(&guard);
        let Ok(node) = self.file(id) else {
            return Ok(0);
        };
        let Some(ent) = self.inner.cache.entry(id)?.filter(|e| e.dirty) else {
            return Ok(0);
        };
        let rv = self.remote_view(&node, ent.base_len)?;
        if rv.staged.is_empty() {
            return Ok(0);
        }
        let r = ent.res_block;
        let keep: std::collections::HashSet<u64> = keep.iter().copied().collect();
        let covered = |a: u64, b: u64| {
            rv.staged
                .iter()
                .any(|p| p.offset <= a && p.offset + p.len >= b)
        };
        let blocks: Vec<u64> = self
            .inner
            .cache
            .resident_all(id)?
            .into_iter()
            .filter(|b| {
                let (a, z) = (b * r, ((b + 1) * r).min(node.size));
                !keep.contains(b) && (z <= a || covered(a, z))
            })
            .collect();
        self.release_blocks(id, &blocks, node.size)?;
        Ok(blocks.len())
    }

    /// The oldest complete, fully resident parts of the file not yet uploaded, skipping `busy`
    /// ones and blocks in `keep`, at most `max` of them, with what uploading them needs.
    fn plan_parts(
        &self,
        id: NodeId,
        keep: &[u64],
        busy: &HashSet<u64>,
        max: usize,
    ) -> Result<Option<PartPlan>> {
        if max == 0 || self.inner.queue.is_paused(id)? {
            return Ok(None);
        }
        let guard = self.guard(id);
        let st = lock(&guard);
        let (overhead, bs, ps) = self.file_geometry(id);
        let Ok(node) = self.file(id) else {
            return Ok(None);
        };
        let arrived = node.size.min(self.direct_prefix(id).unwrap_or(u64::MAX));
        if arrived < ps {
            return Ok(None);
        }
        let Some(ent) = self.inner.cache.entry(id)?.filter(|e| e.dirty) else {
            return Ok(None);
        };
        let r = ent.res_block;
        if ps % r != 0 {
            return Ok(None); // the block size changed since this entry began
        }
        let resident: HashSet<u64> = self.inner.cache.resident_all(id)?.into_iter().collect();
        let rv = self.remote_view(&node, ent.base_len)?;
        // an index held by a staged part of another geometry is not free until the upload
        // has regularized that part (see `regularize_staged`)
        let held: HashSet<u32> = rv
            .staged
            .iter()
            .filter(|p| !planned_geometry(p, node.size, ps, bs, overhead))
            .map(|p| p.idx)
            .collect();
        let done = |idx: u64| {
            rv.staged
                .iter()
                .any(|p| (p.offset, p.len) == (idx * ps, ps))
        };
        let mut parts: Vec<u64> = resident.iter().map(|b| b * r / ps).collect();
        parts.sort_unstable();
        parts.dedup();
        let found: Vec<u64> = parts
            .into_iter()
            .filter(|&idx| {
                (idx + 1) * ps <= arrived
                    && !held.contains(&u32::try_from(idx).unwrap_or(u32::MAX))
                    && !busy.contains(&idx)
                    && !done(idx)
                    && !(idx * ps / r..=((idx + 1) * ps - 1) / r).any(|b| keep.contains(&b))
                    && (idx * ps / r..=((idx + 1) * ps - 1) / r).all(|b| resident.contains(&b))
            })
            .take(max)
            .collect();
        if found.is_empty() {
            return Ok(None);
        }
        self.pin_part_size(id, ps);
        Ok(Some(PartPlan {
            node,
            parts: found,
            epoch: st.epoch,
            publication_id: self.inner.queue.upload_id(id)?,
        }))
    }

    /// For a writer waiting on a full write queue: keep the backend's chunk window supplied with
    /// complete parts and return as soon as one is done (its blocks are then released). The parts
    /// in flight hold the node's upload lock together.
    pub(super) async fn spill_some(&self, id: NodeId, keep: &[u64]) -> Result<Spilled> {
        self.spill_some_until(id, keep, &self.inner.quiesce).await
    }

    /// [`Volume::spill_some`], waiting only until `stop`.
    async fn spill_some_until(
        &self,
        id: NodeId,
        keep: &[u64],
        stop: &CancellationToken,
    ) -> Result<Spilled> {
        let window = self.spill_window(id);
        loop {
            let notified = window.done.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            // a part that finished meanwhile already made room
            let popped = lock(&window.state).results.pop_front();
            if let Some(r) = popped {
                if r.1.is_ok() && !stop.is_cancelled() {
                    self.top_up_window(id, keep, &window, stop).await?;
                }
                return self.fresh_result(id, r);
            }
            self.top_up_window(id, keep, &window, stop).await?;
            let (popped, idle) = {
                let mut state = lock(&window.state);
                (state.results.pop_front(), state.in_flight.is_empty())
            };
            if let Some(r) = popped {
                return self.fresh_result(id, r);
            }
            if idle {
                return Ok(Spilled::Nothing);
            }
            // The parts in flight go on without this writer; the writer itself stops waiting
            // for them once it is stopped.
            tokio::select! {
                biased;
                () = stop.cancelled() => return Err(CoreError::Cancelled),
                () = notified => {}
            }
        }
    }

    /// For an interactive writer, after it wrote `len` bytes at `offset`: in RAM mode, once the
    /// buffer is a quarter full, send complete parts as they appear. A writer that only started
    /// them on reaching a full buffer would wait for a whole part from a standing start, and so
    /// would a cancelled copy. Never waits: an upload already holding the file sends them.
    pub async fn start_ready_parts(&self, h: Handle, offset: u64, len: u64) -> Result<()> {
        let id = self.node_of(h)?;
        let part = self.file_geometry(id).2.max(1);
        // only a write that completed a part has anything new to send
        if !self.inner.cfg.memory_staging
            || offset / part == (offset + len) / part
            || self.inner.cache.memory_staging_stats().0 < self.inner.cache.staging_limit() / 4
        {
            return Ok(());
        }
        // The end of the file stays local until it is closed: it is what gets read back right
        // after the copy, and it is queued then anyway.
        let size = self.file(id)?.size;
        if size == 0 {
            return Ok(());
        }
        let Some(keep) = self
            .inner
            .cache
            .entry(id)?
            .map(|e| [(size - 1) / e.res_block])
        else {
            return Ok(());
        };
        let window = self.spill_window(id);
        tokio::select! {
            biased;
            started = self.top_up_window(id, &keep, &window, &self.inner.quiesce) => started,
            () = std::future::ready(()) => Ok(()),
        }
    }

    /// Start ready parts until the backend's shared chunk window has no more part slots.
    pub(super) async fn top_up_window(
        &self,
        id: NodeId,
        keep: &[u64],
        window: &Arc<SpillWindow>,
        stop: &CancellationToken,
    ) -> Result<()> {
        let held = window
            .lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .upgrade();
        let held = match held {
            Some(held) => held,
            None => {
                // an upload of this file holds the lock for as long as its remote takes
                let lock = self.upload_lock(id).lock_owned();
                let guard = tokio::select! {
                    biased;
                    () = stop.cancelled() => return Err(CoreError::Cancelled),
                    guard = lock => Arc::new(guard),
                };
                *window.lock.lock().unwrap_or_else(PoisonError::into_inner) =
                    Arc::downgrade(&guard);
                guard
            }
        };
        // taken before the plan, so a delete from here on cannot slip past the upload
        let node_cancel = self.node_cancel(id);
        if node_cancel.is_cancelled() {
            return Ok(());
        }
        let busy = {
            let state = lock(&window.state);
            state.in_flight.clone()
        };
        let allowed = self.part_starts(busy.len());
        if self.plan_parts(id, keep, &busy, allowed)?.is_none() {
            return Ok(());
        }
        self.hook("spill.planned");
        let mut state = lock(&window.state);
        // Another writer may have finished the plan while this one waited. Re-plan under the
        // lock that records in-flight parts so completed parts cannot be dispatched again (F02).
        let busy = state.in_flight.clone();
        let allowed = self.part_starts(busy.len());
        let Some(plan) = self.plan_parts(id, keep, &busy, allowed)? else {
            return Ok(());
        };
        let mut room = self.part_starts(state.in_flight.len());
        for idx in plan.parts {
            if room == 0 {
                break;
            }
            if !state.in_flight.insert(idx) {
                continue; // already in flight: started by the other writer
            }
            room -= 1;
            let (volume, node, node_cancel) =
                (self.clone(), plan.node.clone(), node_cancel.clone());
            let (window, held) = (window.clone(), held.clone());
            let (epoch, publication_id) = (plan.epoch, plan.publication_id);
            // the bytes spill_part cuts for this index (complete parts only)
            let (_, _, ps) = self.file_geometry(id);
            let (start, end) = (idx * ps, idx * ps + ps);
            let mut tasks = lock(&self.inner.spill_tasks);
            while tasks.try_join_next().is_some() {} // reap the finished ones
            tasks.spawn(async move {
                let r = volume
                    .spill_part(id, node, idx, epoch, publication_id, node_cancel)
                    .await;
                {
                    let mut state = lock(&window.state);
                    state.in_flight.remove(&idx);
                    state.results.push_back((Some((epoch, start, end)), r));
                }
                window.done.notify_waiters();
                drop(held);
            });
        }
        Ok(())
    }

    /// How many more ready parts may start inside the backend's shared chunk window.
    fn part_starts(&self, in_flight: usize) -> usize {
        self.inner.max_upload_parts.saturating_sub(in_flight)
    }

    /// Before the volume is put away (unmount): give the parts writers left on the network up
    /// to `grace` to finish, then stop the rest. A stopped part's journal row stays, so a part
    /// the remote committed anyway is settled by the next upload of the file.
    pub async fn stop_part_uploads(&self, grace: Duration) {
        let mut tasks = std::mem::take(&mut *lock(&self.inner.spill_tasks));
        let finished =
            tokio::time::timeout(grace, async { while tasks.join_next().await.is_some() {} }).await;
        if finished.is_err() {
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}
        }
        // nothing is in flight any more: wake whoever still waits on a window
        let windows: Vec<_> = lock(&self.inner.spill_windows).drain().collect();
        for (_, window) in windows {
            let mut state = lock(&window.state);
            if !state.in_flight.is_empty() {
                state.in_flight.clear();
                state.results.push_back((None, Err(CoreError::Cancelled)));
            }
            drop(state);
            window.done.notify_waiters();
        }
    }

    /// Are parts a writer sent still on the network (holding the node's upload lock)?
    pub(super) fn writer_parts_in_flight(&self, id: NodeId) -> bool {
        let Some(window) = lock(&self.inner.spill_windows).get(&id).cloned() else {
            return false;
        };
        window
            .lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .strong_count()
            > 0
    }

    /// A finished part's result reaches a writer only while no write has touched the part's
    /// bytes since it was cut. A failure of bytes that were replaced says nothing about the file
    /// now, so `Superseded` makes the writer plan again instead (B5). Writes elsewhere in the
    /// file do not count: they leave the part, and its result, as they were.
    fn fresh_result(
        &self,
        id: NodeId,
        (part, r): (Option<(u64, u64, u64)>, Result<Spilled>),
    ) -> Result<Spilled> {
        let Some((epoch, start, end)) = part else {
            return r;
        };
        let guard = self.guard(id);
        if lock(&guard).changed(epoch, start, end) {
            Ok(Spilled::Superseded)
        } else {
            r
        }
    }

    pub(super) fn spill_window(&self, id: NodeId) -> Arc<SpillWindow> {
        let mut map = lock(&self.inner.spill_windows);
        if map.len() > 4096 {
            map.retain(|_, w| Arc::strong_count(w) > 1);
        }
        map.entry(id).or_default().clone()
    }

    /// Upload every complete, fully resident part of the file, for a caller that already holds
    /// the node's upload lock: ready parts start inside the backend's chunk window. Stops starting
    /// parts once `stop` is cancelled, the node is deleted
    /// or replaced, a part fails or a write superseded one; the parts in flight still finish.
    /// Reports the first failure, else `Uploaded` if any part was, else `Superseded` if any was.
    pub(super) async fn spill_some_locked(
        &self,
        id: NodeId,
        keep: &[u64],
        node_cancel: Arc<CancellationToken>,
        stop: &CancellationToken,
    ) -> Result<Spilled> {
        let mut set = tokio::task::JoinSet::new();
        let mut busy = HashSet::new();
        let mut outcome = Spilled::Nothing;
        let mut failure = None;
        let mut superseded = false;
        loop {
            if failure.is_none()
                && !superseded
                && !stop.is_cancelled()
                && !node_cancel.is_cancelled()
            {
                let allowed = self.part_starts(busy.len());
                match self.plan_parts(id, keep, &busy, allowed) {
                    Ok(Some(plan)) => {
                        for idx in plan.parts {
                            busy.insert(idx);
                            let (volume, node, node_cancel) =
                                (self.clone(), plan.node.clone(), node_cancel.clone());
                            let (epoch, publication_id) = (plan.epoch, plan.publication_id);
                            let attempt = stall::attempt();
                            set.spawn(async move {
                                let part = volume.spill_part(
                                    id,
                                    node,
                                    idx,
                                    epoch,
                                    publication_id,
                                    node_cancel,
                                );
                                (idx, stall::within(attempt, part).await)
                            });
                        }
                    }
                    Ok(None) => {}
                    Err(e) => {
                        failure.get_or_insert(e);
                    }
                }
            }
            let done = set.join_next().await;
            let Some(done) = done else {
                break;
            };
            match done {
                Ok((idx, r)) => {
                    busy.remove(&idx);
                    match r {
                        Ok(Spilled::Uploaded) => outcome = Spilled::Uploaded,
                        Ok(Spilled::Superseded) => {
                            superseded = true;
                            if !matches!(outcome, Spilled::Uploaded) {
                                outcome = Spilled::Superseded;
                            }
                        }
                        Ok(Spilled::Nothing) => {}
                        Err(e) => {
                            failure.get_or_insert(e);
                        }
                    }
                }
                Err(e) => {
                    // the task is gone: its index stays busy so it is not planned again here
                    failure.get_or_insert(CoreError::Integrity(format!("part upload task: {e}")));
                }
            }
        }
        // the first failure surfaces as it did when parts went one at a time
        match failure {
            Some(e) => Err(e),
            None => Ok(outcome),
        }
    }

    /// The hashes of a part as it will be stored, read once from what the writer handed over.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn part_hashes(
        &self,
        id: NodeId,
        node: &Node,
        ent: &CacheEntry,
        rv: &super::dirty::RemoteView,
        guard: &Arc<Mutex<NodeState>>,
        epoch: u64,
        (offset, len, bs): (u64, u64, u64),
        upload_id: UploadId,
        idx: u32,
    ) -> Result<PartHashes> {
        let crypt = self.inner.cipher.as_ref().map(|cipher| CryptCtx {
            cipher: cipher.clone(),
            node: id,
            version: node.version + 1,
            part: idx,
            upload_id,
        });
        let (reader, _) =
            self.part_reader(id, node, ent, rv, guard, epoch, (offset, len, bs), crypt)?;
        Ok(reader.watch_range(offset, offset + len).drain()?)
    }

    /// Upload one complete part of the file and release its blocks.
    pub(super) async fn spill_part(
        &self,
        id: NodeId,
        node: Node,
        idx: u64,
        epoch: u64,
        publication_id: UploadId,
        node_cancel: Arc<CancellationToken>,
    ) -> Result<Spilled> {
        let (overhead, bs, ps) = self.file_geometry(id);
        // the part's put is in flight under this publication until it ends (F13)
        let _live = LiveHold::new(&self.inner.live, publication_id);
        let guard = self.guard(id);
        let (offset, len) = (idx * ps, ps);
        let (end, target) = (offset + len, node.version + 1);
        let idx = u32::try_from(idx).map_err(|_| CoreError::TooLarge)?;
        let upload_id = publication_id.for_part(idx, offset, len, bs, overhead, target);
        let ent = self
            .inner
            .cache
            .entry(id)?
            .filter(|entry| entry.dirty)
            .ok_or_else(|| CoreError::Integrity("dirty cache entry vanished".into()))?;
        let rv = self.remote_view(&node, ent.base_len)?;
        let (reader, hashes) = self.part_reader(
            id,
            &node,
            &ent,
            &rv,
            &guard,
            epoch,
            (offset, len, bs),
            self.inner.cipher.as_ref().map(|cipher| CryptCtx {
                cipher: cipher.clone(),
                node: id,
                version: target,
                part: idx,
                upload_id,
            }),
        )?;
        let reader = reader.watch_range(offset, end);
        let remote_len = len + len.div_ceil(bs) * overhead;
        let _permit;
        // held until the part is recorded, so the file shows "pausing" until it is confirmed
        let _finishing;
        // an earlier try under this identity may already have been accepted by the remote
        let earlier_try: bool = self.inner.db.with(|c| {
            Ok(c.query_row(
                "SELECT EXISTS (SELECT 1 FROM upload_attempts WHERE upload_id = ?1)",
                [upload_id.as_bytes().as_slice()],
                |r| r.get(0),
            )?)
        })?;
        // The part of a direct copy is hashed before it leaves: should its answer be lost and the
        // copy end, the row of the attempt still says what the remote holds.
        let direct = self.direct_live(id).is_some();
        let known = if direct {
            match self.part_hashes(
                id,
                &node,
                &ent,
                &rv,
                &guard,
                epoch,
                (offset, len, bs),
                upload_id,
                idx,
            ) {
                Ok(hashes) => Some(hashes),
                Err(_) if lock(&guard).changed(epoch, offset, end) => {
                    return Ok(Spilled::Superseded);
                }
                Err(e) => return Err(e),
            }
        } else {
            None
        };
        // A copy of a file already on the drive: point at its part instead of sending it.
        let reused = if !earlier_try
            && self.has_reuse_candidate(idx, offset, len, bs, overhead, false)?
        {
            let (source, _) = self.part_reader(
                id,
                &node,
                &ent,
                &rv,
                &guard,
                epoch,
                (offset, len, bs),
                self.inner.cipher.as_ref().map(|cipher| CryptCtx {
                    cipher: cipher.clone(),
                    node: id,
                    version: target,
                    part: idx,
                    upload_id,
                }),
            )?;
            self.hook("spill.reuse");
            // like the upload reader: only a write inside this part voids its hash
            match source.watch_range(offset, end).drain() {
                Ok(h) => self.identical_part(idx, offset, len, bs, overhead, h.content, false)?,
                Err(_) if lock(&guard).changed(epoch, offset, end) => {
                    return Ok(Spilled::Superseded);
                }
                Err(e) => return Err(e.into()),
            }
        } else {
            None
        };
        let (reused, is_copy) = self.placed_part(&node, upload_id, reused).await?;
        let (remote, h, place) = if let Some(source) = reused {
            self.direct_resumed(id, len);
            (source.remote, source.hashes, source.place)
        } else {
            // only now: a part waiting for its copy check holds no upload slot
            let permit_started = Instant::now();
            let Some(permit) = upload_permits(
                &self.inner.upload_slots,
                &self.inner.upload_bytes,
                remote_len,
                &node_cancel,
            )
            .await?
            else {
                return Ok(Spilled::Superseded);
            };
            self.inner
                .write_buffer_stats
                .add_permit_wait(permit_started.elapsed());
            if node_cancel.is_cancelled() {
                return Ok(Spilled::Superseded);
            }
            _permit = permit;
            let (paused_now, finishing) = self.pause_gate(id, len);
            _finishing = finishing;
            if self.inner.queue.is_paused(id)? {
                return Ok(Spilled::Superseded);
            }
            let _sending = self.track_sending(
                upload_id,
                SendingPart {
                    node: id,
                    len,
                    remote_len,
                    hashes: hashes.clone(),
                },
            );
            self.inner.db.tx_durable(|c| {
            c.execute(
                "INSERT INTO upload_attempts(upload_id, publication_id, node, version, idx, offset, len, block_size, overhead, dispatched)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1)
                 ON CONFLICT(upload_id) DO UPDATE SET dispatched = 1",
                (
                    upload_id.as_bytes().as_slice(),
                    publication_id.as_bytes().as_slice(),
                    id as i64,
                    target as i64,
                    idx,
                    offset as i64,
                    len as i64,
                    bs as i64,
                    overhead as i64,
                ),
            )?;
            if let Some(known) = &known {
                note_hashes_tx(c, upload_id, known)?;
            }
            Ok(())
        })?;
            self.hook("spill.journaled");
            // A deleted or replaced file stops its in-flight part at once; the journal row stays so
            // a part the remote committed anyway is settled by the reconciliation pass.
            tracing::info!("starting write-buffer part upload");
            let put = self.put_part_once(
                upload_namespace(&self.inner.catalog, &node)?,
                upload_id,
                remote_len,
                reader,
                earlier_try,
            );
            let put = tokio::select! {
                biased;
                () = node_cancel.cancelled() => return Ok(Spilled::Superseded),
                () = paused_now.cancelled() => return Ok(Spilled::Superseded),
                put = put => put,
            };
            let remote = match put {
                Ok(r) => r,
                Err(e) => {
                    let changed = lock(&guard).changed(epoch, offset, end);
                    if changed {
                        // Only a put that never took the whole stream (and no earlier try) is
                        // known not to have been accepted. A lost answer is not a rejection: the
                        // row stays so the reconciliation pass finds and collects the object.
                        let sent = hashes.lock().unwrap_or_else(PoisonError::into_inner).read;
                        if !earlier_try && sent < remote_len {
                            self.inner.db.tx(|c| {
                                c.execute(
                                    "DELETE FROM upload_attempts WHERE upload_id = ?1",
                                    [upload_id.as_bytes().as_slice()],
                                )?;
                                Ok(())
                            })?;
                        }
                        return Ok(Spilled::Superseded);
                    }
                    return Err(e.into());
                }
            };
            let h = hashes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if h.read != remote_len {
                return Err(CoreError::Integrity("the part stream ended early".into()));
            }
            (remote, h, super::reuse::OWN_PLACE)
        };
        self.hook("spill.sent");
        // Record the part and, only if nothing changed it meanwhile, forget its blocks'
        // residency in one durable transaction; the bytes go afterwards.
        let st = lock(&guard);
        let mut stale = st.changed(epoch, offset, end)
            || !self.inner.cache.entry(id)?.is_some_and(|e| e.dirty)
            || self.inner.catalog.get(id).map(|n| n.version).ok() != Some(node.version);
        let size = self.inner.catalog.get(id).map_or(0, |n| n.size);
        let r = self
            .inner
            .cache
            .entry(id)?
            .map_or(self.inner.cfg.block_size, |e| e.res_block.max(1));
        let blocks: Vec<u64> = (offset / r..=(end - 1) / r).collect();
        self.inner.db.tx_durable(|c| {
            stale = stale || (is_copy && !super::reuse::still_live(c, &remote)?);
            let replaced = c.execute(
                "UPDATE parts SET state = 'obsolete', obsolete_at = ?4
                 WHERE node = ?1 AND version = ?2 AND idx = ?3 AND state = 'staged'",
                (id as i64, target as i64, idx, next_retention_timestamp_tx(c)?),
            )?;
            if !stale && replaced == 0 {
                crate::queue::Queue::progressed_tx(c, id)?;
            }
            let state = if stale { "obsolete" } else { "staged" };
            let keep_until = if stale { self.direct_keep_until(id) } else { 0 };
            let at = if stale && keep_until == 0 { next_retention_timestamp_tx(c)? } else { 0 };
            c.execute(
                "INSERT INTO parts(node, version, idx, offset, len, hash, remote_ref, state, block_size, block_hashes, overhead, obsolete_at, content_hash, seal_node, seal_version, ref_offset, keep_until)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
                rusqlite::params![
                    id as i64,
                    target as i64,
                    idx,
                    offset as i64,
                    len as i64,
                    h.whole.as_slice(),
                    &remote.0,
                    state,
                    bs as i64,
                    h.block_bytes(),
                    overhead as i64,
                    at,
                    h.content.as_slice(),
                    place.0,
                    place.1,
                    place.2,
                    keep_until,
                ],
            )?;
            c.execute(
                "DELETE FROM upload_attempts WHERE upload_id = ?1",
                [upload_id.as_bytes().as_slice()],
            )?;
            if !stale {
                self.inner.cache.release_tx(c, id, &blocks, size)?;
            }
            Ok(())
        })?;
        if stale {
            return Ok(Spilled::Superseded);
        }
        // Keep this node's guard through the RAM punch so a writer cannot re-reserve a
        // released block between the database update and the staging removal.
        self.hook("spill.recorded");
        self.inner.cache.punch_released_blocks(id, &blocks, r)?;
        self.direct_sent(id, u64::from(idx));
        Ok(Spilled::Uploaded)
    }
}

/// What the remote will hold under `upload_id`, kept with the attempt.
pub(super) fn note_hashes_tx(c: &Connection, upload_id: UploadId, h: &PartHashes) -> Result<()> {
    c.execute(
        "UPDATE upload_attempts SET hash = ?2, block_hashes = ?3, content_hash = ?4
         WHERE upload_id = ?1",
        (
            upload_id.as_bytes().as_slice(),
            h.whole.as_slice(),
            h.block_bytes(),
            h.content.as_slice(),
        ),
    )?;
    Ok(())
}
