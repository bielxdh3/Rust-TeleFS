//! Small files packed into one remote document (see `docs/small-file-bundling.md`).
//!
//! Each member is sealed and hashed on its own and gets an ordinary part row pointing into the
//! shared document. The members are journaled with their hashes before the send, so a document
//! the remote accepted without answering is adopted instead of sent again. Dirty data is kept
//! until the part row is committed.

use super::*;
use crate::cache::RamBudgetReservation;
use crate::queue::JobState;
use std::collections::VecDeque;
use std::sync::atomic::AtomicUsize;
use tokio::io::AsyncReadExt;
use tokio::sync::OwnedSemaphorePermit;

/// A part row whose file is still there. A deleted file's row stays `live` for as long as
/// another file shares its document, so that state alone does not say what is in use. `:cut` is
/// the time before which a deletion is past its grace.
const ALIVE: &str = "p.state = 'live' AND NOT EXISTS (
    SELECT 1 FROM nodes n WHERE n.id = p.node AND n.deleted = 1 AND n.deleted_at <= :cut)";
/// Most copies one gathering reads: they take no room in a document, but their files wait for
/// it, and the next gathering waits for this one.
const MAX_COPIES: usize = 10_000;
/// Most times a small group waits for more files, however steadily they keep coming.
const MAX_WAITS: u32 = 5;
/// The least time between two questions about the messages of copies: those of the files that
/// arrive meanwhile share the next one.
const COPY_CHECK_SPACING: Duration = Duration::from_secs(3);
/// With grouping off, copies up to this size are still gathered to be checked together.
pub(super) const COPY_BATCH_LIMIT: u64 = 1 << 20;
/// How long a message the remote confirmed is not asked about again. Kept short: one removed
/// meanwhile from outside this program would still be referenced by the next copy.
const COPY_CHECK_VALID: Duration = Duration::from_secs(30);
/// When a copy the remote could not answer about is tried again, if it named no time.
const COPY_CHECK_RETRY: Duration = Duration::from_secs(30);

struct Member {
    node: NodeId,
    /// The version being published.
    target: u64,
    publication_id: UploadId,
    ref_offset: u64,
    len: u64,
    block_size: u64,
    overhead: u64,
    hash: [u8; 32],
    block_hashes: Vec<u8>,
    /// Hash of the plaintext, by which a later copy finds this part.
    content_hash: [u8; 32],
    /// Node and version the bytes were sealed under, when they are another file's.
    seal: (i64, i64),
    /// Change counter of the file when its bytes were read.
    epoch: u64,
    /// No other upload of the file runs beside this one.
    _uploading: tokio::sync::OwnedMutexGuard<()>,
    /// Nor of another file with the same bytes; see `Inner::arriving`.
    _arriving: Option<tokio::sync::OwnedMutexGuard<()>>,
}

/// The jobs a bundle worker has claimed and not ended. They are given back when it stops early,
/// is cancelled or its future is dropped.
struct Claims<'a> {
    queue: &'a Queue,
    open: Vec<NodeId>,
}

impl Claims<'_> {
    fn end(&mut self, id: NodeId) {
        self.open.retain(|open| *open != id);
    }
}

impl Drop for Claims<'_> {
    fn drop(&mut self) {
        for &id in &self.open {
            // settling may have ended the job already
            if matches!(self.queue.job(id), Ok(Some(j)) if j.state == JobState::Uploading)
                && let Err(e) = self.queue.requeue(id)
            {
                tracing::warn!("could not give back the upload job of node {id}: {e}");
            }
        }
    }
}

#[derive(Default)]
pub(super) struct CopyChecks {
    asked: Option<tokio::time::Instant>,
    /// Messages it did not confirm, for those that were waiting for that answer.
    refused: HashMap<String, (StorageError, tokio::time::Instant)>,
}

/// A question the remote could not answer yet: the part is there as far as anyone knows, so the
/// copy is tried again instead of sent. A wait with a time uses up no attempt.
pub(super) fn ask_later(error: &StorageError) -> StorageError {
    let wait = error.retry_after.unwrap_or(COPY_CHECK_RETRY);
    StorageError::transient_after(error.message.clone(), wait)
}

/// The messages one upload waits for, counted among those to ask about until it has its
/// answer or gives up.
struct Wanted<'a> {
    all: &'a Mutex<HashMap<String, usize>>,
    refs: &'a [RemoteRef],
}

impl<'a> Wanted<'a> {
    fn on(all: &'a Mutex<HashMap<String, usize>>, refs: &'a [RemoteRef]) -> Self {
        let mut wanted = lock(all);
        for r in refs {
            *wanted.entry(r.0.clone()).or_default() += 1;
        }
        drop(wanted);
        Self { all, refs }
    }
}

impl Drop for Wanted<'_> {
    fn drop(&mut self) {
        let mut wanted = lock(self.all);
        for r in self.refs {
            if let Some(count) = wanted.get_mut(&r.0) {
                *count -= 1;
                if *count == 0 {
                    wanted.remove(&r.0);
                }
            }
        }
    }
}

/// The messages waiting to be asked about, and how many uploads wait for an answer.
#[derive(Default)]
pub(super) struct CopyQueue {
    wanted: Mutex<HashMap<String, usize>>,
    /// Messages the remote confirmed, and when. Not in [`CopyChecks`], whose lock is held for
    /// as long as a question takes: a deletion forgets its message without waiting.
    pub(super) confirmed: Mutex<HashMap<String, tokio::time::Instant>>,
    pub(super) waiting: AtomicUsize,
    /// Upload jobs among them whose file is too large to share the chunk window.
    pub(super) large: AtomicUsize,
    /// Wakes the upload pass: a job that starts waiting leaves its place to another.
    pub(super) started: tokio::sync::Notify,
}

/// Counts an upload as waiting for a copy check for as long as it lives.
pub(super) struct Waiting<'a>(&'a AtomicUsize);

impl<'a> Waiting<'a> {
    pub(super) fn on(count: &'a AtomicUsize) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(count)
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Files identical to published parts, and the folder channel they go to.
type Copies = (Option<String>, Vec<(Member, reuse::SourcePart)>);

/// What a worker found to do once it holds the bundle lock.
enum Gathered<'a> {
    Nothing,
    /// One file, for the ordinary path.
    Alone(NodeId),
    Send {
        namespace: Option<String>,
        members: Vec<Member>,
        data: Vec<u8>,
        /// The RAM budget charge for `data`.
        _charged: Vec<RamBudgetReservation>,
        _slot: Option<SemaphorePermit<'a>>,
    },
}

/// Marks a bundle as on its way for as long as it lives.
struct Live<'a> {
    ids: &'a Mutex<HashSet<UploadId>>,
    id: UploadId,
}

impl Drop for Live<'_> {
    fn drop(&mut self) {
        lock(self.ids).remove(&self.id);
    }
}

enum Prepared {
    /// Read into the bundle.
    Member(Member),
    /// Identical to a published part: it is referenced, not sent.
    Copy(Member, reuse::SourcePart),
    /// Nothing to bundle: the job was ended.
    Done(UploadOutcome),
    /// The ordinary path handles this one.
    Alone,
}

/// A member of a document that is on the remote, to be recorded.
#[derive(Clone, Copy)]
struct Sent<'a> {
    upload_id: UploadId,
    member: &'a Member,
    remote: &'a RemoteRef,
    unchanged_since: Option<u64>,
    /// the message is another file's: it must still be in use
    shared: bool,
}

/// The catalog rows of one [`Sent`]; `current` is cleared when the message it shares is gone.
fn record_member(c: &Connection, sent: &Sent, current: &mut bool) -> Result<()> {
    let Sent {
        upload_id,
        member: m,
        remote,
        shared,
        ..
    } = *sent;
    *current = *current && (!shared || reuse::still_live(c, remote)?);
    let (state, at) = if *current {
        ("staged", 0)
    } else {
        ("obsolete", next_retention_timestamp_tx(c)?)
    };
    c.execute(
        "INSERT INTO parts(node, version, idx, offset, len, hash, remote_ref, state,
                           block_size, block_hashes, overhead, obsolete_at, ref_offset, content_hash,
                           seal_node, seal_version)
         VALUES (?1, ?2, 0, 0, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        (
            m.node as i64,
            m.target as i64,
            m.len as i64,
            m.hash.as_slice(),
            &remote.0,
            state,
            m.block_size as i64,
            &m.block_hashes,
            m.overhead as i64,
            at,
            m.ref_offset as i64,
            m.content_hash.as_slice(),
            m.seal.0,
            m.seal.1,
        ),
    )?;
    c.execute(
        "DELETE FROM bundle_members WHERE upload_id = ?1 AND node = ?2",
        (upload_id.as_bytes().as_slice(), m.node as i64),
    )?;
    if *current {
        publish(c, m.node, m.target - 1, m.len, 1)?;
    }
    Ok(())
}

impl<S: RemoteStorage> Volume<S> {
    /// Pack files of up to `limit` bytes into shared documents (0 turns it off).
    pub fn set_bundle_limit(&self, limit: u64) {
        self.inner.bundle_limit.store(limit, Ordering::SeqCst);
        if let Some(budget) = &self.inner.cfg.ram_budget {
            // a full part for each document on the way, if an eighth of the buffer holds that
            budget.set_bundle_max(if limit == 0 {
                0
            } else {
                self.part_geometry()
                    .2
                    .saturating_mul(self.inner.max_upload_parts.max(1) as u64)
            });
        }
    }

    /// Zero while small files are not grouped.
    pub fn bundle_limit(&self) -> u64 {
        self.inner.bundle_limit.load(Ordering::SeqCst)
    }

    /// How long a small group waits for more small files before it is sent (none by default).
    pub fn set_bundle_wait(&self, wait: Duration) {
        let ms = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX);
        self.inner.bundle_wait_ms.store(ms, Ordering::SeqCst);
    }

    fn bundle_wait(&self) -> Duration {
        Duration::from_millis(self.inner.bundle_wait_ms.load(Ordering::SeqCst))
    }

    /// Let a small group grow while files keep arriving: they are usually part of one copy.
    async fn await_more_files(&self, limit: u64, full: u64) -> Result<()> {
        let wait = self.bundle_wait();
        if wait.is_zero() {
            return Ok(());
        }
        // how many files are due, and whether they already fill a document
        let due = || {
            self.inner.queue.due_small(limit).map(|due| {
                let bytes: u64 = due.iter().map(|&(_, size)| size).sum();
                (due.len(), bytes >= full)
            })
        };
        let (mut seen, mut filled) = due()?;
        for _ in 0..MAX_WAITS {
            if filled {
                break;
            }
            tokio::time::sleep(wait).await;
            let (now, now_filled) = due()?;
            if now <= seen {
                break;
            }
            (seen, filled) = (now, now_filled);
        }
        Ok(())
    }

    /// Upload the next due job, together with other small ones when bundling is on.
    pub(super) async fn process_batch(
        &self,
        token: &CancellationToken,
    ) -> Result<Option<Vec<UploadReport>>> {
        if token.is_cancelled() {
            return Ok(None);
        }
        let Some(node) = self.inner.queue.claim_next()? else {
            return Ok(None);
        };
        let mut claim = Claim {
            vol: self.clone(),
            node,
            settled: false,
        };
        let reports = if self.bundles(node)? {
            // the grouper guards the job from here: a second release would take it from whoever
            // claimed it after the first
            claim.settled = true;
            self.upload_bundle(node, token, None).await?
        } else {
            let report = self.upload_claimed(node, token).await?;
            claim.settled = true;
            vec![report]
        };
        Ok(Some(reports))
    }

    /// The largest file the gatherer takes.
    pub(super) fn gather_limit(&self) -> u64 {
        match self.bundle_limit() {
            0 => COPY_BATCH_LIMIT,
            limit => limit,
        }
    }

    /// Does `id` go to the gatherer: to share a document or, with grouping off, only because
    /// it may be a copy.
    pub(super) fn bundles(&self, id: NodeId) -> Result<bool> {
        let (overhead, block_size, room) = self.part_geometry();
        let size = match self.inner.catalog.get(id) {
            Ok(node) => node.size,
            Err(CoreError::NotFound) => return Ok(false),
            Err(e) => return Err(e),
        };
        if size == 0 || size > self.gather_limit().min(room) {
            return Ok(false);
        }
        if self.bundle_limit() > 0 {
            return Ok(true);
        }
        Ok(!lock(&self.inner.not_copies).contains(&id)
            && self.has_reuse_candidate(0, 0, size, block_size, overhead)?)
    }

    /// `turn` is held while the files are gathered, not while the remote is asked about them
    /// or while they are sent.
    pub(super) async fn upload_bundle(
        &self,
        first: NodeId,
        token: &CancellationToken,
        turn: Option<OwnedSemaphorePermit>,
    ) -> Result<Vec<UploadReport>> {
        let mut claims = Claims {
            queue: &self.inner.queue,
            open: vec![first],
        };
        let mut reports = Vec::new();
        // files that go up on their own, after the gathering
        let mut alone = Vec::new();
        // waiting for the lock, the remote's answer and the reads: all can be given up
        let gathered = tokio::select! {
            biased;
            () = token.cancelled() => None,
            gathered = tokio::time::timeout(
                ATTEMPT_BUDGET,
                self.gather_bundle(first, turn, &mut claims, &mut reports),
            ) => Some(gathered),
        };
        let gathered = match gathered {
            None => {
                reports.extend(claims.open.iter().map(|&node| UploadReport {
                    node,
                    outcome: UploadOutcome::Cancelled,
                }));
                return Ok(reports);
            }
            Some(Err(_)) => {
                for id in claims.open.clone() {
                    let late = StorageError::transient("bundle upload exceeded its time budget");
                    reports.push(self.finish_attempt(id, Err(late.into()))?);
                    claims.end(id);
                }
                return Ok(reports);
            }
            Some(Ok(gathered)) => gathered?,
        };
        let (gathered, copies) = gathered;
        match gathered {
            Gathered::Nothing => {}
            Gathered::Alone(id) => alone.push(id),
            Gathered::Send {
                namespace,
                members,
                data,
                _charged,
                _slot,
            } => {
                self.send_bundle(namespace, members, data, token, &mut claims, &mut reports)
                    .await?;
            }
        }
        // after the send: new files do not wait for the answer about the copies
        if let Some((namespace, copies)) = copies {
            let committed = tokio::select! {
                biased;
                () = token.cancelled() => None,
                committed = tokio::time::timeout(
                    ATTEMPT_BUDGET,
                    self.commit_copies(
                        namespace.as_deref(),
                        copies,
                        &mut claims,
                        &mut reports,
                        &mut alone,
                    ),
                ) => Some(committed),
            };
            match committed {
                None => {
                    reports.extend(claims.open.iter().map(|&node| UploadReport {
                        node,
                        outcome: UploadOutcome::Cancelled,
                    }));
                    return Ok(reports);
                }
                Some(Err(_)) => {
                    for id in claims.open.clone() {
                        if !alone.contains(&id) {
                            let late =
                                StorageError::transient("copy check exceeded its time budget");
                            reports.push(self.finish_attempt(id, Err(late.into()))?);
                            claims.end(id);
                        }
                    }
                }
                Some(Ok(committed)) => committed?,
            }
        }
        for id in alone {
            // cut like a bundle send, so a cancel does not wait for the wire; the job stays
            // on the list, which gives it back
            let sent = tokio::select! {
                biased;
                () = token.cancelled() => None,
                sent = self.upload_claimed(id, token) => Some(sent),
            };
            match sent {
                Some(report) => {
                    reports.push(report?);
                    claims.end(id);
                }
                None => reports.push(UploadReport {
                    node: id,
                    outcome: UploadOutcome::Cancelled,
                }),
            }
        }
        let _ = self.inner.cache.flush_counters();
        Ok(reports)
    }

    /// Settle what was journaled, then claim and read the files that go with `first`.
    async fn gather_bundle(
        &self,
        first: NodeId,
        turn: Option<OwnedSemaphorePermit>,
        claims: &mut Claims<'_>,
        reports: &mut Vec<UploadReport>,
    ) -> Result<(Gathered<'_>, Option<Copies>)> {
        // the slot comes first: a failed send takes the lock while it still holds its own
        let slot = self
            .inner
            .bundle_slots
            .acquire()
            .await
            .map_err(|_| CoreError::Cancelled)?;
        let (overhead, block_size, room) = self.part_geometry();
        // what the remote receives is longer than the files when they are sealed
        let stored = |len: u64| len + len.div_ceil(block_size) * overhead;
        // the buffer is charged to the RAM budget, which writers leave a share of free for it
        // with grouping off nothing is kept to be sent, so there is nothing to charge
        let grouping = self.bundle_limit() > 0;
        let budget = self.inner.cfg.ram_budget.as_ref().filter(|_| grouping);
        let limit = self.gather_limit().min(room);
        // a document takes a full part when the share holds one; a smaller share is split, so
        // several are on the way at once, and still holds one of the largest files
        let slots = self.inner.max_upload_parts.max(1) as u64;
        let most = |share: u64| {
            if share >= stored(room) {
                stored(room)
            } else {
                (share / slots).max(share.min(stored(limit)))
            }
        };
        let _bundling = loop {
            let bundling = self.inner.bundling.lock().await;
            let Some(budget) = budget else {
                break bundling;
            };
            let mut released = budget.releases();
            if budget.bundle_room() >= most(budget.bundle_share()) {
                break bundling;
            }
            // not while holding the lock: a failed send takes it before it gives its room back
            drop(bundling);
            released.changed().await.map_err(|_| CoreError::Cancelled)?;
        };
        let settling = std::time::Instant::now();
        if let Err(e) = self.settle_bundles().await {
            reports.push(self.finish_attempt(first, Err(e))?);
            claims.end(first);
            return Ok((Gathered::Nothing, None));
        }
        if settling.elapsed() > Duration::from_secs(5) {
            tracing::info!(
                ms = settling.elapsed().as_millis() as u64,
                "slow check of earlier small-file documents"
            );
        }
        // settling may have adopted this very file
        if self
            .inner
            .queue
            .job(first)?
            .is_some_and(|j| j.state != JobState::Uploading)
        {
            claims.end(first);
            reports.push(UploadReport {
                node: first,
                outcome: UploadOutcome::Confirmed,
            });
            return Ok((Gathered::Nothing, None));
        }
        let largest = self
            .inner
            .storage
            .max_part_size()
            .min(budget.map_or(u64::MAX, |b| most(b.bundle_share())));
        let mut charged = Vec::new();
        let first_node = match self.inner.catalog.get(first) {
            Ok(node) => node,
            // deleted while this worker waited: nothing is left to send
            Err(CoreError::NotFound) => {
                claims.end(first);
                reports.push(UploadReport {
                    node: first,
                    outcome: self.drop_job(first)?,
                });
                return Ok((Gathered::Nothing, None));
            }
            Err(e) => return Err(e),
        };
        let namespace = upload_namespace(&self.inner.catalog, &first_node)?;
        let mut members: Vec<Member> = Vec::new();
        let mut copies = Vec::new();
        let (mut data, mut plain) = (Vec::new(), 0);
        let mut started = std::time::Instant::now();
        // spent on copies, which add nothing to send: not part of the time a document has to fill
        let mut copying = Duration::ZERO;
        let budget_ms = self.inner.bundle_gather_ms.load(Ordering::SeqCst);
        let mut pending = VecDeque::from([first]);
        let mut waited = false;
        while let Some(id) = pending.pop_front() {
            // reading thousands of files can take minutes on a slow PC: send what is ready
            // with no new file yet there is nothing to fill, and the copies are what waits
            let spent = if members.is_empty() {
                started.elapsed()
            } else {
                started.elapsed().saturating_sub(copying)
            };
            if copies.len() >= MAX_COPIES
                || ((members.len() >= 2 || !copies.is_empty())
                    && spent.as_millis() >= u128::from(budget_ms))
            {
                break;
            }
            let began = std::time::Instant::now();
            self.hook("bundle.member");
            if id != first {
                let node = match self.inner.catalog.get(id) {
                    Ok(node) => node,
                    Err(CoreError::NotFound) => continue,
                    Err(e) => return Err(e),
                };
                let too_big =
                    plain + node.size > room || data.len() as u64 + stored(node.size) > largest;
                // all but full: the rest of a long queue is not worth looking through
                let left = (room - plain).min(largest.saturating_sub(data.len() as u64));
                if too_big && left < room.min(largest) / 32 {
                    break;
                }
                if too_big
                    || !self.inner.storage.same_destination(
                        namespace.as_deref(),
                        upload_namespace(&self.inner.catalog, &node)?.as_deref(),
                    )
                    || (!grouping && !self.bundles(id)?)
                    || !self.inner.queue.claim(id)?
                {
                    continue;
                }
                claims.open.push(id);
            }
            if let Some(budget) = budget {
                let size = stored(self.inner.catalog.get(id).map_or(0, |n| n.size));
                match budget.try_reserve_bundle(size) {
                    Some(charge) if size <= largest => charged.push(charge),
                    // no room to copy it: the ordinary path streams it
                    _ if id == first => return Ok((Gathered::Alone(id), None)),
                    _ => {
                        self.inner.queue.requeue(id)?;
                        claims.end(id);
                        break;
                    }
                }
            }
            match self.prepare_member(id, &mut data).await {
                // Grouping is off and it only had the size of a published file: it goes up on
                // its own, and is not read here again.
                Ok(Prepared::Member(_)) if !grouping => {
                    data.clear();
                    lock(&self.inner.not_copies).insert(id);
                    if id == first {
                        return Ok((Gathered::Alone(id), None));
                    }
                    self.inner.queue.requeue(id)?;
                    claims.end(id);
                }
                // This read only showed that `first` groups. It is read again after the wait, so
                // nothing is held meanwhile and an edit made during it is what gets sent.
                Ok(Prepared::Member(_)) if !waited && !self.bundle_wait().is_zero() => {
                    data.clear();
                    charged.clear();
                    pending.push_back(first);
                }
                Ok(Prepared::Member(member)) => {
                    plain += member.len;
                    members.push(member);
                }
                Ok(Prepared::Copy(member, source)) => {
                    charged.pop(); // nothing of it stays in the buffer
                    copies.push((member, source));
                    copying += began.elapsed();
                }
                Ok(Prepared::Done(outcome)) => {
                    claims.end(id);
                    reports.push(UploadReport { node: id, outcome });
                }
                Ok(Prepared::Alone) if id == first => return Ok((Gathered::Alone(id), None)),
                Ok(Prepared::Alone) => {
                    self.inner.queue.requeue(id)?;
                    claims.end(id);
                }
                Err(e) => {
                    reports.push(self.finish_attempt(id, Err(e))?);
                    claims.end(id);
                }
            }
            // Only now wait for more: a first file that is not sent (a copy of one already on
            // the drive) does not pay the wait.
            if id == first && !waited {
                waited = true;
                if copies.is_empty() {
                    self.await_more_files(limit, room.min(largest)).await?;
                }
                let others = self.inner.queue.due_small(limit)?;
                pending.extend(
                    others
                        .into_iter()
                        .map(|(id, _)| id)
                        .filter(|id| *id != first),
                );
                started = std::time::Instant::now();
                copying = Duration::ZERO;
            }
        }
        tracing::info!(
            files = members.len(),
            copies = copies.len(),
            bytes = data.len(),
            ms = started.elapsed().as_millis() as u64,
            "small files grouped"
        );
        // a document slot is only for bytes to send: copies waiting for the remote take none
        let slot = (members.len() >= 2).then_some(slot);
        // neither lock is held while the files are sent or the remote is asked about copies
        drop((_bundling, turn));
        let gathered = match members.as_slice() {
            [] => Gathered::Nothing,
            // a lone file goes the ordinary way
            [member] if copies.is_empty() => Gathered::Alone(member.node),
            // not behind the copies' check: it is claimed again, by itself
            [member] => {
                self.inner.queue.requeue(member.node)?;
                claims.end(member.node);
                Gathered::Nothing
            }
            _ => Gathered::Send {
                namespace: namespace.clone(),
                members,
                data,
                _charged: charged,
                _slot: slot,
            },
        };
        let copies = (!copies.is_empty()).then_some((namespace, copies));
        Ok((gathered, copies))
    }

    /// Reference the published parts that `copies` are identical to, asking the remote about
    /// all of them together. Those whose original is gone are left in `alone`, to be sent;
    /// those it cannot answer about yet are tried again later.
    async fn commit_copies(
        &self,
        namespace: Option<&str>,
        copies: Vec<(Member, reuse::SourcePart)>,
        claims: &mut Claims<'_>,
        reports: &mut Vec<UploadReport>,
        alone: &mut Vec<NodeId>,
    ) -> Result<()> {
        // (file, where its part is, whether that is still the original's message)
        let mut ready = Vec::new();
        let mut held = Vec::new();
        for (member, source) in copies {
            let id = member.publication_id.for_part(
                0,
                0,
                member.len,
                member.block_size,
                member.overhead,
                member.target,
            );
            let namespace = namespace.map(str::to_owned);
            let len = member.len + member.len.div_ceil(member.block_size) * member.overhead;
            match self
                .inner
                .storage
                .forward_part(namespace, &source.remote, len, id)
                .await
            {
                Ok(None) => held.push((member, source.remote)),
                Ok(Some(remote)) => ready.push((member, remote, false)),
                Err(error) => {
                    tracing::warn!("could not forward a part, uploading it: {error}");
                    alone.push(member.node);
                }
            }
        }
        // files of one bundled original share its document: ask about it once
        let mut asked = HashMap::new();
        let mut refs = Vec::new();
        let mut waiting = Vec::new();
        for (member, remote) in held {
            // the token before the look: a deletion in between is then seen by one of the two
            let dropped = self.node_cancel(member.node);
            if !self.is_version_read(member.node, member.target, member.len)? {
                let outcome = self.superseded(member.node)?;
                claims.end(member.node);
                reports.push(UploadReport {
                    node: member.node,
                    outcome,
                });
                continue;
            }
            asked.entry(remote.0.clone()).or_insert_with(|| {
                refs.push(remote.clone());
                refs.len() - 1
            });
            waiting.push((member, remote, dropped));
        }
        // once every file was deleted or cancelled, there is nothing left to ask about
        let answers = tokio::select! {
            answers = self.check_copies(&refs) => Some(answers),
            () = async {
                for (.., dropped) in &waiting {
                    dropped.cancelled().await;
                }
            } => None,
        };
        for (member, remote, dropped) in waiting {
            match answers.as_ref().map(|all| &all[asked[&remote.0]]) {
                Some(Ok(())) => ready.push((member, remote, true)),
                Some(Err(error)) if !dropped.is_cancelled() => {
                    if error.transient {
                        tracing::warn!("could not confirm a published part yet: {error}");
                        let later = ask_later(error).into();
                        reports.push(self.finish_attempt(member.node, Err(later))?);
                        claims.end(member.node);
                    } else {
                        tracing::warn!("a published part is gone, uploading it: {error}");
                        alone.push(member.node);
                    }
                }
                _ => {
                    let outcome = self.superseded(member.node)?;
                    claims.end(member.node);
                    reports.push(UploadReport {
                        node: member.node,
                        outcome,
                    });
                }
            }
        }
        let sent: Vec<Sent> = ready
            .iter()
            .map(|(m, remote, shared)| Sent {
                upload_id: m.publication_id,
                member: m,
                remote,
                unchanged_since: Some(m.epoch),
                shared: *shared,
            })
            .collect();
        let outcomes = self.commit_members(&sent)?;
        let mut committed = Vec::new();
        for ((m, ..), outcome) in ready.iter().zip(outcomes) {
            let outcome = match outcome {
                Some(outcome) => outcome,
                None => self.superseded(m.node)?,
            };
            claims.end(m.node);
            if outcome == UploadOutcome::Confirmed {
                committed.push((m.node, m.epoch));
            }
            reports.push(UploadReport {
                node: m.node,
                outcome,
            });
        }
        self.release_published(&committed)
    }

    /// Whether the messages of `refs` are still there. One question is on the way at a time, so
    /// a flood wait holds one request and not one per worker. It carries everything that is
    /// waiting by then, and what was confirmed a moment ago is not asked again.
    pub(super) async fn check_copies(
        &self,
        refs: &[RemoteRef],
    ) -> Vec<std::result::Result<(), StorageError>> {
        if refs.is_empty() {
            return Vec::new();
        }
        let queue = &self.inner.copy_queue;
        let _waiting = Waiting::on(&queue.waiting);
        queue.started.notify_one();
        let since = tokio::time::Instant::now();
        let _wanted = Wanted::on(&queue.wanted, refs);
        let mut checks = self.inner.copy_checks.lock().await;
        lock(&queue.confirmed).retain(|_, at| at.elapsed() < COPY_CHECK_VALID);
        checks
            .refused
            .retain(|_, (_, at)| at.elapsed() < COPY_CHECK_VALID);
        // answered meanwhile: a refusal only counts for those already waiting for it
        let answered = |checks: &CopyChecks, r: &RemoteRef| {
            lock(&queue.confirmed).contains_key(&r.0)
                || checks.refused.get(&r.0).is_some_and(|(_, at)| *at >= since)
        };
        if !refs.iter().all(|r| answered(&checks, r)) {
            // Explorer writes one file after another, so copies arrive one by one: spacing the
            // questions lets those that came meanwhile share the next one.
            // Nor is it asked during a flood wait, such as one met by an upload whose files
            // were deleted meanwhile.
            let spaced = checks.asked.map(|last| last + COPY_CHECK_SPACING);
            let flood = self.inner.storage.wait_remaining();
            let flood = flood.map(|left| tokio::time::Instant::now() + left);
            if let Some(until) = spaced.max(flood) {
                tokio::time::sleep_until(until).await;
            }
            checks.asked = Some(tokio::time::Instant::now());
            let mut asked: Vec<String> = lock(&queue.wanted).keys().cloned().collect();
            asked.retain(|r| {
                !lock(&queue.confirmed).contains_key(r)
                    && (!checks.refused.contains_key(r)
                        || refs
                            .iter()
                            .any(|own| own.0 == *r && !answered(&checks, own)))
            });
            let asked: Vec<RemoteRef> = asked.into_iter().map(RemoteRef).collect();
            let mut answers = self.inner.storage.check_parts(&asked).await.into_iter();
            let now = tokio::time::Instant::now();
            for r in asked {
                match answers.next() {
                    Some(Ok(())) => {
                        checks.refused.remove(&r.0);
                        lock(&queue.confirmed).insert(r.0, now);
                    }
                    Some(Err(error)) => {
                        checks.refused.insert(r.0, (error, now));
                    }
                    None => {}
                }
            }
        }
        let confirmed = lock(&queue.confirmed);
        refs.iter()
            .map(|r| {
                if confirmed.contains_key(&r.0) {
                    return Ok(());
                }
                Err(checks.refused.get(&r.0).map_or_else(
                    || StorageError::transient("the remote did not answer about a part"),
                    |(error, _)| error.clone(),
                ))
            })
            .collect()
    }

    /// Append the stored bytes of a claimed small file to `data`.
    async fn prepare_member(&self, id: NodeId, data: &mut Vec<u8>) -> Result<Prepared> {
        if self.writer_parts_in_flight(id) || self.inner.queue.is_paused(id)? {
            return Ok(Prepared::Alone);
        }
        let Ok(uploading) = self.upload_lock(id).try_lock_owned() else {
            return Ok(Prepared::Alone);
        };
        let guard = self.guard(id);
        let snapshot = {
            let st = lock(&guard);
            if self.inner.cache.write_pending(id)? {
                self.inner.queue.mark_unverified(id)?;
                return Ok(Prepared::Done(UploadOutcome::Cancelled));
            }
            if self.held_for_writer(id)? {
                return Ok(Prepared::Done(UploadOutcome::Cancelled));
            }
            match self.inner.catalog.get(id) {
                Ok(n) if self.inner.cache.entry(id)?.is_some_and(|e| e.dirty) => {
                    Some((n, st.epoch))
                }
                Ok(_) | Err(CoreError::NotFound) => None,
                Err(e) => return Err(e),
            }
        };
        let Some((node, epoch)) = snapshot else {
            return Ok(Prepared::Done(self.drop_job(id)?));
        };
        // parts already on the way or on the remote belong to the ordinary path
        let started: bool = self.inner.db.with(|c| {
            Ok(c.query_row(
                "SELECT EXISTS (SELECT 1 FROM upload_attempts WHERE node = ?1)
                     OR EXISTS (SELECT 1 FROM parts WHERE node = ?1 AND state = 'staged')",
                [id as i64],
                |r| r.get(0),
            )?)
        })?;
        if started || !self.bundles(id)? {
            return Ok(Prepared::Alone);
        }
        self.sync_before_upload(id, epoch)?;
        let publication_id = self.inner.queue.upload_id(id)?;
        let at = data.len();
        let (hashes, block_size, overhead) = match self
            .read_member(id, &node, epoch, publication_id, data)
            .await
        {
            Ok(read) => read,
            // the file changed or went away while it was read
            Err(_) if lock(&guard).epoch != epoch => {
                data.truncate(at);
                return Ok(Prepared::Done(self.superseded(id)?));
            }
            Err(e) => {
                data.truncate(at);
                return Err(e);
            }
        };
        let mut member = Member {
            node: id,
            target: node.version + 1,
            publication_id,
            ref_offset: at as u64,
            len: node.size,
            block_size,
            overhead,
            hash: hashes.whole,
            block_hashes: hashes.block_bytes(),
            content_hash: hashes.content,
            seal: (reuse::OWN_PLACE.0, reuse::OWN_PLACE.1),
            epoch,
            _uploading: uploading,
            _arriving: None,
        };
        // taken before looking: the one holding it publishes before it lets go
        let turn = self.content_lock(hashes.content).try_lock_owned().ok();
        let Some(source) =
            self.identical_part(0, 0, node.size, block_size, overhead, hashes.content)?
        else {
            // the same bytes are on their way: taken again once they arrived
            let Some(turn) = turn else {
                data.truncate(at);
                return Ok(Prepared::Alone);
            };
            member._arriving = Some(turn);
            return Ok(Prepared::Member(member));
        };
        data.truncate(at);
        // it reads the original's bytes, as they were sealed
        member.hash = source.hashes.whole;
        member.block_hashes = source.hashes.block_bytes();
        member.seal = (source.place.0, source.place.1);
        member.ref_offset = source.place.2 as u64;
        Ok(Prepared::Copy(member, source))
    }

    /// The stored (sealed, if encrypted) bytes of a whole file, appended to `data`.
    async fn read_member(
        &self,
        id: NodeId,
        node: &Node,
        epoch: u64,
        publication_id: UploadId,
        data: &mut Vec<u8>,
    ) -> Result<(PartHashes, u64, u64)> {
        let (overhead, bs, _) = self.part_geometry();
        let (len, target) = (node.size, node.version + 1);
        let ent = self
            .inner
            .cache
            .entry(id)?
            .filter(|e| e.dirty)
            .ok_or_else(|| CoreError::Integrity("dirty cache entry vanished".into()))?;
        let rv = self.remote_view(node, ent.base_len)?;
        let crypt = self.inner.cipher.as_ref().map(|cipher| CryptCtx {
            cipher: cipher.clone(),
            node: id,
            version: target,
            part: 0,
            upload_id: publication_id.for_part(0, 0, len, bs, overhead, target),
        });
        let guard = self.guard(id);
        let (mut reader, hashes) =
            self.part_reader(id, node, &ent, &rv, &guard, epoch, (0, len, bs), crypt)?;
        let at = data.len();
        reader.read_to_end(data).await?;
        let hashes = lock(&hashes).clone();
        let stored = len + len.div_ceil(bs) * overhead;
        if hashes.read != stored || (data.len() - at) as u64 != stored {
            return Err(CoreError::Integrity("the part stream ended early".into()));
        }
        Ok((hashes, bs, overhead))
    }

    async fn send_bundle(
        &self,
        namespace: Option<String>,
        members: Vec<Member>,
        data: Vec<u8>,
        token: &CancellationToken,
        claims: &mut Claims<'_>,
        reports: &mut Vec<UploadReport>,
    ) -> Result<()> {
        let permit = upload_permits(
            &self.inner.upload_slots,
            &self.inner.upload_bytes,
            data.len() as u64,
            token,
        )
        .await?;
        let Some(_permit) = permit else {
            for m in &members {
                self.inner.queue.requeue(m.node)?;
                claims.end(m.node);
                reports.push(UploadReport {
                    node: m.node,
                    outcome: UploadOutcome::Cancelled,
                });
            }
            return Ok(());
        };
        let upload_id = UploadId::new_random()?;
        lock(&self.inner.live_bundles).insert(upload_id);
        let live = Live {
            ids: &self.inner.live_bundles,
            id: upload_id,
        };
        self.inner.db.tx_durable(|c| {
            let mut st = c.prepare(
                "INSERT INTO bundle_members(upload_id, node, version, publication_id, ref_offset,
                                            len, hash, block_size, block_hashes, overhead,
                                            content_hash)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            )?;
            for m in &members {
                st.execute((
                    upload_id.as_bytes().as_slice(),
                    m.node as i64,
                    m.target as i64,
                    m.publication_id.as_bytes().as_slice(),
                    m.ref_offset as i64,
                    m.len as i64,
                    m.hash.as_slice(),
                    m.block_size as i64,
                    &m.block_hashes,
                    m.overhead as i64,
                    m.content_hash.as_slice(),
                ))?;
            }
            Ok(())
        })?;
        let put = {
            let _active = ActiveUploadPart::new(&self.inner.active_upload_parts);
            let send = self.inner.storage.put_part_with_id_to(
                namespace,
                upload_id,
                data.len() as u64,
                data.as_slice(),
            );
            // cut: the journal stays, so the next pass asks the remote first
            tokio::select! {
                biased;
                () = token.cancelled() => None,
                put = tokio::time::timeout(ATTEMPT_BUDGET, send) => Some(put.unwrap_or_else(|_| {
                    Err(StorageError::transient(
                        "bundle upload exceeded its time budget",
                    ))
                })),
                paused = self.a_member_is_paused(&members) => {
                    paused?;
                    None
                }
            }
        };
        // Unless every member was recorded, nobody may settle the journal before the jobs are
        // back in the queue, or a file could be sent again while its document is being adopted.
        let _settling = match put {
            Some(Ok(_)) => None,
            _ => Some(self.inner.bundling.lock().await),
        };
        let _live = live; // dropped before the lock above
        let Some(put) = put else {
            // give them all back: the others go again without the paused one
            for m in &members {
                self.inner.queue.requeue(m.node)?;
                claims.end(m.node);
                reports.push(UploadReport {
                    node: m.node,
                    outcome: UploadOutcome::Cancelled,
                });
            }
            return Ok(());
        };
        match put {
            Ok(remote) => {
                let mut committed = Vec::new();
                self.record_document(&remote, data.len() as u64)?;
                let sent: Vec<Sent> = members
                    .iter()
                    .map(|m| Sent {
                        upload_id,
                        member: m,
                        remote: &remote,
                        unchanged_since: Some(m.epoch),
                        shared: false,
                    })
                    .collect();
                let outcomes = self.commit_members(&sent)?;
                for (m, outcome) in members.iter().zip(outcomes) {
                    let outcome = match outcome {
                        Some(outcome) => outcome,
                        // changed or deleted while the bundle was on its way
                        None => self.superseded(m.node)?,
                    };
                    // settled: from here the job may be claimed by someone else
                    claims.end(m.node);
                    if outcome == UploadOutcome::Confirmed {
                        committed.push((m.node, m.epoch));
                    }
                    reports.push(UploadReport {
                        node: m.node,
                        outcome,
                    });
                }
                self.release_published(&committed)?;
            }
            // The journal stays: the next pass asks the remote before anything is sent again.
            Err(e) => {
                for m in &members {
                    reports.push(self.finish_attempt(m.node, Err(e.clone().into()))?);
                    claims.end(m.node);
                }
            }
        }
        Ok(())
    }

    /// Returns once one of `members` is paused.
    async fn a_member_is_paused(&self, members: &[Member]) -> Result<()> {
        loop {
            let paused = self.inner.paused.notified();
            tokio::pin!(paused);
            paused.as_mut().enable(); // before looking, so no pause slips between
            for m in members {
                if self.inner.queue.is_paused(m.node)? {
                    return Ok(());
                }
            }
            paused.await;
        }
    }

    /// Is the file still the version and size that a member sent as version `target` was read
    /// from? A deleted file is not; a failed read is neither answer.
    pub(super) fn is_version_read(&self, node: NodeId, target: u64, len: u64) -> Result<bool> {
        match self.inner.catalog.get(node) {
            Ok(n) => Ok(n.version + 1 == target && n.size == len),
            Err(CoreError::NotFound) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Record the parts of members of documents that are on the remote, and drop their journal
    /// rows, all in one durable commit: one commit per file kept the next document waiting.
    /// A part becomes its file's published version only if the file is still as it was read
    /// (`unchanged_since`); otherwise the part is garbage and its outcome is `None`.
    /// Each node must appear once.
    fn commit_members(&self, sent: &[Sent]) -> Result<Vec<Option<UploadOutcome>>> {
        if sent.is_empty() {
            return Ok(Vec::new());
        }
        // in node order, as whoever else holds several node guards takes them
        let mut order: Vec<usize> = (0..sent.len()).collect();
        order.sort_by_key(|&i| sent[i].member.node);
        let guards: Vec<_> = order
            .iter()
            .map(|&i| self.guard(sent[i].member.node))
            .collect();
        let mut states: Vec<_> = guards.iter().map(|g| lock(g)).collect();
        let mut current = Vec::with_capacity(order.len());
        for (&i, st) in order.iter().zip(&states) {
            let Sent {
                member: m,
                unchanged_since,
                ..
            } = sent[i];
            // the job must still be the journaled generation, and not one held for the user: a
            // rewrite of equal bytes rotates its identity while size and version stay the same
            let same_job = self
                .inner
                .queue
                .job(m.node)?
                .is_some_and(|j| j.state != JobState::Unverified)
                && self.inner.queue.upload_id(m.node)? == m.publication_id;
            current.push(
                unchanged_since == Some(st.epoch)
                    && same_job
                    && !self.inner.queue.is_paused(m.node)?
                    && self.inner.cache.entry(m.node)?.is_some_and(|e| e.dirty)
                    && self.is_version_read(m.node, m.target, m.len)?,
            );
        }
        self.inner.db.tx_durable(|c| {
            for (&i, current) in order.iter().zip(&mut current) {
                record_member(c, &sent[i], current)?;
            }
            Ok(())
        })?;
        let mut outcomes = vec![None; sent.len()];
        for ((&i, st), current) in order.iter().zip(&mut states).zip(current) {
            if current {
                st.staged = false;
                st.unsynced = false;
                outcomes[i] = Some(UploadOutcome::Confirmed);
            }
        }
        Ok(outcomes)
    }

    /// Drop the local copies of published members that are not kept as cache.
    /// [`Volume::commit_members`] has made their parts durable.
    fn release_published(&self, published: &[(NodeId, u64)]) -> Result<()> {
        if published.is_empty()
            || (self.inner.cache.read_cache_enabled() && !self.inner.cache.memory_staging_enabled())
        {
            return Ok(());
        }
        let mut published = published.to_vec();
        published.sort_unstable();
        let guards: Vec<_> = published
            .iter()
            .map(|&(node, _)| self.guard(node))
            .collect();
        let states: Vec<_> = guards.iter().map(|g| lock(g)).collect();
        self.inner.db.tx(|c| {
            for (&(node, epoch), st) in published.iter().zip(&states) {
                if st.epoch == epoch {
                    self.inner.cache.drop_entry(c, node)?;
                }
            }
            Ok(())
        })
    }

    /// Ask the remote about journaled bundles: adopt what it holds, forget what it does not.
    /// Only the holder of `bundling` may call this. Bundles on their way are left alone.
    pub(super) async fn settle_bundles(&self) -> Result<()> {
        let journaled: Vec<Vec<u8>> = self.inner.db.with(|c| {
            let mut st = c.prepare("SELECT DISTINCT upload_id FROM bundle_members")?;
            let rows = st.query_map([], |r| r.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })?;
        for raw in journaled {
            let upload_id = UploadId::from_bytes(&raw)
                .ok_or_else(|| CoreError::Integrity("invalid bundle identity".into()))?;
            if lock(&self.inner.live_bundles).contains(&upload_id) {
                continue;
            }
            let remote = match self.inner.storage.settle_part_upload(upload_id).await {
                Ok(remote) => remote,
                Err(e) if e.transient => return Err(e.into()),
                // a backend that cannot look uploads up sends again
                Err(_) => None,
            };
            if let Some(remote) = remote {
                self.adopt_bundle(upload_id, &remote).await?;
            } else {
                self.inner.db.tx(|c| {
                    c.execute("DELETE FROM bundle_members WHERE upload_id = ?1", [&raw])?;
                    Ok(())
                })?;
            }
        }
        Ok(())
    }

    async fn adopt_bundle(&self, upload_id: UploadId, remote: &RemoteRef) -> Result<()> {
        type Row = (
            u64,
            u64,
            Vec<u8>,
            u64,
            u64,
            Vec<u8>,
            u64,
            Vec<u8>,
            u64,
            Vec<u8>,
        );
        let rows: Vec<Row> = self.inner.db.with(|c| {
            let mut st = c.prepare(
                "SELECT node, version, publication_id, ref_offset, len, hash, block_size,
                        block_hashes, overhead, content_hash
                 FROM bundle_members WHERE upload_id = ?1",
            )?;
            let rows = st.query_map([upload_id.as_bytes().as_slice()], |r| {
                Ok((
                    r.get::<_, i64>(0)? as u64,
                    r.get::<_, i64>(1)? as u64,
                    r.get(2)?,
                    r.get::<_, i64>(3)? as u64,
                    r.get::<_, i64>(4)? as u64,
                    r.get(5)?,
                    r.get::<_, i64>(6)? as u64,
                    r.get(7)?,
                    r.get::<_, i64>(8)? as u64,
                    r.get(9)?,
                ))
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })?;
        // the document held at least every member that was journaled
        let len = rows
            .iter()
            .map(|r| r.3 + r.4 + r.4.div_ceil(r.6.max(1)) * r.8)
            .max()
            .unwrap_or(0);
        self.record_document(remote, len)?;
        let mut members = Vec::new();
        for (
            node,
            target,
            publication,
            ref_offset,
            len,
            hash,
            block_size,
            block_hashes,
            overhead,
            content,
        ) in rows
        {
            // an upload of this file is running: its row waits for the next pass
            let Ok(uploading) = self.upload_lock(node).try_lock_owned() else {
                continue;
            };
            let bad = || CoreError::Integrity("invalid bundle journal row".into());
            let member = Member {
                node,
                target,
                publication_id: UploadId::from_bytes(&publication).ok_or_else(bad)?,
                ref_offset,
                len,
                block_size,
                overhead,
                hash: hash.try_into().map_err(|_| bad())?,
                block_hashes,
                content_hash: content.try_into().map_err(|_| bad())?,
                seal: (reuse::OWN_PLACE.0, reuse::OWN_PLACE.1),
                epoch: lock(&self.guard(node)).epoch,
                _uploading: uploading,
                _arriving: None,
            };
            let unchanged = self.still_the_same(&member).await?.then_some(member.epoch);
            members.push((member, unchanged));
        }
        let sent: Vec<Sent> = members
            .iter()
            .map(|(member, unchanged)| Sent {
                upload_id,
                member,
                remote,
                unchanged_since: *unchanged,
                shared: false,
            })
            .collect();
        let published: Vec<(NodeId, u64)> = self
            .commit_members(&sent)?
            .iter()
            .zip(&members)
            .filter(|(outcome, _)| outcome.is_some())
            .map(|(_, (m, _))| (m.node, m.epoch))
            .collect();
        self.release_published(&published)
    }

    /// Would reading the file now give the bytes that were journaled?
    async fn still_the_same(&self, m: &Member) -> Result<bool> {
        let node = match self.inner.catalog.get(m.node) {
            Ok(node) => node,
            Err(CoreError::NotFound) => return Ok(false),
            Err(e) => return Err(e),
        };
        if node.version + 1 != m.target
            || node.size != m.len
            || !self.inner.cache.entry(m.node)?.is_some_and(|e| e.dirty)
        {
            return Ok(false);
        }
        let mut data = Vec::new();
        Ok(self
            .read_member(m.node, &node, m.epoch, m.publication_id, &mut data)
            .await
            .is_ok_and(|(hashes, ..)| hashes.whole == m.hash))
    }

    fn record_document(&self, remote: &RemoteRef, len: u64) -> Result<()> {
        self.inner.db.tx(|c| {
            c.execute(
                "INSERT OR IGNORE INTO bundle_documents(remote_ref, len) VALUES (?1, ?2)",
                (&remote.0, len as i64),
            )?;
            Ok(())
        })
    }

    /// `None` while a bundle is gathered, sent or settled; holding it keeps new ones waiting.
    pub(super) fn no_bundle_under_way(
        &self,
    ) -> Option<(tokio::sync::MutexGuard<'_, ()>, SemaphorePermit<'_>)> {
        let lock = self.inner.bundling.try_lock().ok()?;
        let all = u32::try_from(self.inner.max_upload_parts).ok()?;
        let slots = self.inner.bundle_slots.try_acquire_many(all).ok()?;
        Some((lock, slots))
    }

    /// With nothing to upload, rewrite one bundle of which less than a quarter is still live.
    pub(super) async fn compact_when_idle(&self) -> Result<()> {
        if self.inner.bundle_limit.load(Ordering::SeqCst) == 0 {
            return Ok(());
        }
        let Some(_alone) = self.no_bundle_under_way() else {
            return Ok(());
        };
        // Other PCs refer to synced documents; enrollment protects the gap before the first
        // sync record is published, and compaction would send them no move record.
        // Not `queue.stats()`: a whole-queue report would hold up this runtime thread.
        let busy_or_synced: bool = self.inner.db.with(|c| {
            Ok(c.query_row(
                "SELECT EXISTS (SELECT 1 FROM sync_nodes)
                    OR EXISTS (SELECT 1 FROM meta_text WHERE key = 'sync_device')
                    OR EXISTS (SELECT 1 FROM upload_jobs WHERE state IN ('queued', 'uploading'))",
                [],
                |r| r.get(0),
            )?)
        })?;
        if busy_or_synced {
            return Ok(());
        }
        let Some(old) = self.mostly_dead_document()? else {
            return Ok(());
        };
        match tokio::time::timeout(ATTEMPT_BUDGET, self.compact(&old)).await {
            // cut or unreachable: the next idle pass tries again
            Err(_) => Ok(()),
            Ok(Err(CoreError::Storage(e))) if e.transient => Ok(()),
            Ok(Err(e @ CoreError::Integrity(_))) => {
                tracing::warn!("a shared document was not rewritten: {e}");
                lock(&self.inner.damaged_documents).insert(old.0);
                Ok(())
            }
            Ok(other) => other,
        }
    }

    /// Files deleted before this are past their grace (see [`Volume::purge_tombstones`]).
    fn deleted_before(&self) -> i64 {
        let grace = self.inner.cfg.purge_grace.as_millis();
        now_ms() - grace.min(i64::MAX as u128 / 2) as i64
    }

    fn mostly_dead_document(&self) -> Result<Option<RemoteRef>> {
        let found: Vec<String> = self.inner.db.with(|c| {
            let mut st = c.prepare(&format!(
                "SELECT d.remote_ref FROM bundle_documents d
                 WHERE NOT EXISTS (SELECT 1 FROM parts p
                                   WHERE p.remote_ref = d.remote_ref AND p.state = 'staged')
                   AND (SELECT COALESCE(SUM(stored), 0) FROM (
                            SELECT DISTINCT ref_offset,
                                   len + (len + block_size - 1) / block_size * overhead AS stored
                            FROM parts p
                            WHERE p.remote_ref = d.remote_ref AND {ALIVE})
                       ) BETWEEN 1 AND (d.len - 1) / 4"
            ))?;
            let rows = st.query_map(
                rusqlite::named_params! { ":cut": self.deleted_before() },
                |r| r.get(0),
            )?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })?;
        let damaged = lock(&self.inner.damaged_documents);
        Ok(found
            .into_iter()
            .find(|r| !damaged.contains(r))
            .map(RemoteRef))
    }

    /// Send the live members of `old` as a new document and point their rows at it. The bytes
    /// are copied as stored, so this needs no key. The old rows stay as obsolete ones, which
    /// keeps the old document for as long as a retained snapshot refers to it.
    async fn compact(&self, old: &RemoteRef) -> Result<()> {
        type Live = (u64, u64, u32, u64, u64, u64, Vec<u8>);
        let members: Vec<Live> = self.inner.db.with(|c| {
            let mut st = c.prepare(&format!(
                "SELECT node, version, idx, ref_offset,
                        len + (len + block_size - 1) / block_size * overhead, block_size, hash
                 FROM parts p WHERE remote_ref = :old AND {ALIVE}
                 GROUP BY ref_offset ORDER BY ref_offset"
            ))?;
            let args = rusqlite::named_params! { ":old": old.0, ":cut": self.deleted_before() };
            let rows = st.query_map(args, |r| {
                Ok((
                    r.get::<_, i64>(0)? as u64,
                    r.get::<_, i64>(1)? as u64,
                    r.get(2)?,
                    r.get::<_, i64>(3)? as u64,
                    r.get::<_, i64>(4)? as u64,
                    r.get::<_, i64>(5)? as u64,
                    r.get(6)?,
                ))
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })?;
        let Some(&(node, version, idx, .., block_size, _)) = members.first() else {
            return Ok(());
        };
        let total: u64 = members.iter().map(|m| m.4).sum();
        let _charge = match &self.inner.cfg.ram_budget {
            Some(budget) => match budget.try_reserve_owned(total) {
                Some(charge) => Some(charge),
                None => return Ok(()),
            },
            None => None,
        };
        let mut data = Vec::new();
        let mut moves = Vec::new();
        for (.., from, len, _, hash) in &members {
            let _permit = self
                .inner
                .remote
                .acquire()
                .await
                .map_err(|_| CoreError::Cancelled)?;
            let bytes = self.inner.storage.get_range(old, *from, *len).await?;
            if blake3::hash(&bytes).as_bytes().as_slice() != hash.as_slice() {
                return Err(CoreError::Integrity(format!(
                    "a member of {old:?} failed verification"
                )));
            }
            moves.push((*from, data.len() as u64));
            data.extend_from_slice(&bytes);
        }
        let namespace = match self.inner.catalog.get(node) {
            Ok(n) => upload_namespace(&self.inner.catalog, &n)?,
            Err(CoreError::NotFound) => None,
            Err(e) => return Err(e),
        };
        let upload_id = UploadId::new_random()?;
        let len = data.len() as u64;
        // journaled like a part send: reconciliation collects a document nobody heard about
        let _live = LiveHold::new(&self.inner.live, upload_id);
        self.inner.db.tx_durable(|c| {
            c.execute(
                "INSERT INTO upload_attempts(upload_id, publication_id, node, version, idx, offset,
                                             len, block_size, overhead, dispatched)
                 VALUES (?1, ?1, ?2, ?3, ?4, 0, ?5, ?6, 0, 1)",
                (
                    upload_id.as_bytes().as_slice(),
                    node as i64,
                    version as i64,
                    idx,
                    len as i64,
                    block_size as i64,
                ),
            )?;
            Ok(())
        })?;
        let Some(_permits) = upload_permits(
            &self.inner.upload_slots,
            &self.inner.upload_bytes,
            len,
            &self.inner.quiesce,
        )
        .await?
        else {
            return Ok(());
        };
        let new = self
            .inner
            .storage
            .put_part_with_id_to(namespace, upload_id, len, data.as_slice())
            .await?;
        self.inner.db.tx_durable(|c| {
            let at = next_retention_timestamp_tx(c)?;
            let mut moved = 0;
            let cut = self.deleted_before();
            let keep_old = format!(
                "INSERT INTO parts(node, version, idx, offset, len, hash, remote_ref, state,
                                   block_size, block_hashes, overhead, obsolete_at,
                                   seal_version, seal_node, content_hash, ref_offset)
                 SELECT node, version, idx, offset, len, hash, remote_ref, 'obsolete',
                        block_size, block_hashes, overhead, :at,
                        seal_version, seal_node, content_hash, ref_offset
                 FROM parts p WHERE remote_ref = :old AND ref_offset = :from AND {ALIVE}"
            );
            let repoint = format!(
                "UPDATE parts AS p SET remote_ref = :new, ref_offset = :to
                 WHERE remote_ref = :old AND ref_offset = :from AND {ALIVE}"
            );
            for &(from, to) in &moves {
                let (from, to) = (from as i64, to as i64);
                c.execute(
                    &keep_old,
                    rusqlite::named_params! { ":old": old.0, ":from": from, ":at": at, ":cut": cut },
                )?;
                moved += c.execute(
                    &repoint,
                    rusqlite::named_params! {
                        ":old": old.0, ":from": from, ":new": new.0, ":to": to, ":cut": cut
                    },
                )?;
            }
            // the rows of deleted files no longer hold the old document
            if moved > 0 {
                c.execute(
                    "UPDATE parts SET state = 'obsolete', obsolete_at = ?2
                     WHERE remote_ref = ?1 AND state = 'live'",
                    (&old.0, at),
                )?;
            }
            // nothing left to point at it: the journal row stays and the document is collected
            if moved > 0 {
                c.execute(
                    "DELETE FROM upload_attempts WHERE upload_id = ?1",
                    [upload_id.as_bytes().as_slice()],
                )?;
                c.execute(
                    "INSERT OR IGNORE INTO bundle_documents(remote_ref, len) VALUES (?1, ?2)",
                    (&new.0, len as i64),
                )?;
                c.execute(
                    "DELETE FROM bundle_documents WHERE remote_ref = ?1
                       AND NOT EXISTS (SELECT 1 FROM parts WHERE remote_ref = ?1 AND state = 'live')",
                    [&old.0],
                )?;
            }
            Ok(())
        })
    }
}
