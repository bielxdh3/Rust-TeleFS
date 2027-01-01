//! Direct upload: a copy into the drive advances only as fast as Telegram takes it, and the call
//! that completes it returns only once Telegram confirmed the whole file. Nothing is said to be
//! done before that.
//!
//! A direct copy is the ordinary dirty file with the ordinary part uploader (`spill.rs`,
//! [`Volume::upload`]). What differs: its blocks stay in RAM also on a drive that stages on disk,
//! it holds one of the drive's [`DIRECT_PARTS`] slots for every part it has in RAM, its job is
//! never queued (its own task sends it while the writer waits), and it disappears whole unless it
//! publishes. `direct_copies` lists such files durably, so a crash leaves none behind.

use super::*;
use std::collections::BTreeMap;
use std::sync::atomic::AtomicUsize;
use tokio::sync::{Notify, OwnedSemaphorePermit, watch};
use tokio::time::Instant as Clock;

/// Only a new file larger than this goes direct.
pub const DIRECT_MIN_BYTES: u64 = 1 << 20;
/// How many parts all the direct copies of one drive hold in RAM at once, together.
pub const DIRECT_PARTS: usize = 4;
/// How long a direct copy waits for Telegram or the network without progress before its writer
/// gets an error. Time its writer is idle, paused, or behind other copies does not count.
pub const DIRECT_STALL_LIMIT: Duration = Duration::from_secs(5 * 60);
/// How long the parts sent by a copy that failed stay on Telegram, for a new copy of the same
/// content.
pub const DIRECT_KEEP: Duration = Duration::from_secs(24 * 60 * 60);

/// Waits between tries of a part that failed for a passing reason.
const RETRY_FIRST: Duration = Duration::from_millis(100);
const RETRY_MOST: Duration = Duration::from_secs(10);
/// How often a running copy is looked at, and how long without progress before it says why.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// Why a direct copy is not moving.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectWait {
    /// Telegram asked to wait.
    Telegram,
    /// Telegram does not answer.
    Network,
    /// Paused by the person.
    Paused,
    /// The other direct copies of the drive hold all its parts.
    OtherCopies,
}

/// What the upload list shows of a direct copy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DirectTransfer {
    pub wait: Option<DirectWait>,
    /// While waiting: seconds left before the copy gives up. `None` while paused.
    pub wait_secs_left: Option<u64>,
    /// Bytes found already on Telegram, which this copy did not send again.
    pub resumed_bytes: u64,
}

/// A direct copy as its writer sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectState {
    pub node: NodeId,
    /// The size the writer declared.
    pub len: u64,
    /// Bytes accepted from the start of the file, with no gap.
    pub written: u64,
    pub transfer: DirectTransfer,
}

/// Why a direct copy ended without its file.
#[derive(Debug, Clone)]
enum Failure {
    /// The person gave it up: nothing of it is kept.
    Cancelled,
    /// The drive or the writer went away.
    Interrupted,
    /// The drive may not send.
    Refused,
    Stalled,
    NoSpace,
    Integrity(String),
    Storage(StorageError),
}

impl Failure {
    fn of(error: &CoreError) -> Self {
        match error {
            CoreError::Cancelled => Self::Interrupted,
            CoreError::ReadOnly => Self::Refused,
            CoreError::NoSpace => Self::NoSpace,
            CoreError::Storage(e) => Self::Storage(e.clone()),
            other => Self::Integrity(other.to_string()),
        }
    }

    fn error(&self) -> CoreError {
        match self {
            Self::Cancelled | Self::Interrupted => CoreError::Cancelled,
            Self::Refused => CoreError::ReadOnly,
            Self::Stalled => CoreError::Storage(StorageError::transient(
                "no progress for five minutes: try the copy again",
            )),
            Self::NoSpace => CoreError::NoSpace,
            Self::Integrity(message) => CoreError::Integrity(message.clone()),
            Self::Storage(e) => CoreError::Storage(e.clone()),
        }
    }

    /// When the parts it sent may be deleted.
    fn keep_until(&self) -> i64 {
        let keep = match self {
            Self::Cancelled => 0,
            _ => i64::try_from(DIRECT_KEEP.as_millis()).unwrap_or(i64::MAX),
        };
        now_ms().saturating_add(keep)
    }
}

#[derive(Debug, Clone)]
enum End {
    /// Published.
    Done,
    /// No longer direct: it goes on as any file.
    Left,
    Failed(Failure),
}

/// Which bytes the writer has handed over.
#[derive(Default)]
struct Order {
    /// Everything below is accepted.
    prefix: u64,
    /// Ranges taken on and not yet applied, and applied ones beyond the prefix: start to end.
    pending: BTreeMap<u64, u64>,
    ahead: BTreeMap<u64, u64>,
}

impl Order {
    /// Take on the write of `[from, to)`. `false`: it rewrites bytes, or jumps a part or more
    /// ahead, so the file is not being written from start to end.
    fn claim(&mut self, from: u64, to: u64, part: u64) -> bool {
        let overlaps = |set: &BTreeMap<u64, u64>| {
            set.range(..to)
                .next_back()
                .is_some_and(|(_, &end)| end > from)
        };
        if from < self.prefix
            || from - self.prefix >= part
            || overlaps(&self.pending)
            || overlaps(&self.ahead)
        {
            return false;
        }
        self.pending.insert(from, to);
        true
    }

    /// `[from, to)`, the front of a claimed range, is in the file.
    fn applied(&mut self, from: u64, to: u64) {
        if let Some(end) = self.pending.remove(&from)
            && to < end
        {
            self.pending.insert(to, end);
        }
        self.ahead.insert(from, to);
        while let Some(end) = self.ahead.remove(&self.prefix) {
            self.prefix = end;
        }
    }
}

pub(super) struct DirectCopy {
    node: NodeId,
    name: String,
    len: u64,
    /// The handle that declared it: only its closing ends the copy.
    writer: u64,
    order: Mutex<Order>,
    /// One slot of the drive for each part this copy has in RAM.
    slots: Mutex<HashMap<u64, OwnedSemaphorePermit>>,
    /// Writes waiting for a slot.
    waiting: AtomicUsize,
    /// The writer is held for the confirmation.
    finishing: AtomicBool,
    driving: AtomicBool,
    /// Its outcome is being decided, or was.
    claimed: AtomicBool,
    /// The last progress.
    since: Mutex<Clock>,
    resumed: AtomicU64,
    /// Bytes were accepted, or the writer asks for the confirmation.
    changed: Notify,
    end: watch::Sender<Option<End>>,
    /// Cancelled once the copy has ended, however it did.
    stop: CancellationToken,
}

impl DirectCopy {
    pub(super) fn live(&self) -> bool {
        !self.claimed.load(Ordering::SeqCst)
    }

    /// `[from, to)` of a write this copy took on is in the file.
    pub(super) fn applied(&self, from: u64, to: u64) {
        lock(&self.order).applied(from, to);
        self.changed.notify_waiters();
    }

    /// Resolves once the copy has ended, however it did.
    pub(super) fn stopped(&self) -> tokio_util::sync::WaitForCancellationFuture<'_> {
        self.stop.cancelled()
    }

    /// The error of a copy that failed.
    pub(super) fn check(&self) -> Result<()> {
        match self.failure() {
            Some(failure) => Err(failure.error()),
            None => Ok(()),
        }
    }

    /// Whether `len` is the size the writer declared.
    pub(super) fn declared(&self, len: u64) -> bool {
        len == self.len
    }

    /// The one right to decide how the copy ends.
    fn claim(&self) -> bool {
        !self.claimed.swap(true, Ordering::SeqCst)
    }

    fn finished(&self, end: End) {
        lock(&self.slots).clear();
        self.end.send_replace(Some(end));
        self.stop.cancel();
    }

    fn outcome(&self) -> Option<End> {
        self.end.borrow().clone()
    }

    fn failure(&self) -> Option<Failure> {
        match self.outcome() {
            Some(End::Failed(failure)) => Some(failure),
            _ => None,
        }
    }

    fn complete(&self) -> bool {
        lock(&self.order).prefix == self.len
    }

    /// Nothing was ever written: the writer only gave the new file a size.
    fn untouched(&self) -> bool {
        let order = lock(&self.order);
        order.prefix == 0 && order.pending.is_empty() && order.ahead.is_empty()
    }
}

type Gate = Arc<dyn Fn() -> bool + Send + Sync>;

/// The direct copies of one drive.
pub(super) struct DirectCopies {
    on: AtomicBool,
    may_send: Mutex<Option<Gate>>,
    copies: Mutex<HashMap<NodeId, Arc<DirectCopy>>>,
    /// Fair: copies that wait take turns.
    slots: Arc<Semaphore>,
    left: Mutex<Vec<String>>,
}

impl Default for DirectCopies {
    fn default() -> Self {
        Self {
            on: AtomicBool::new(false),
            may_send: Mutex::default(),
            copies: Mutex::default(),
            slots: Arc::new(Semaphore::new(DIRECT_PARTS)),
            left: Mutex::default(),
        }
    }
}

/// The rows of a direct copy that will not be published. Its parts on the remote become garbage
/// from `keep_until` on; until then a new copy of the same content takes them.
fn discard_tx(c: &Connection, id: NodeId, keep_until: i64) -> Result<()> {
    // never published, so no snapshot and no other PC has them: obsolete since ever
    c.execute(
        "UPDATE parts SET state = 'obsolete', obsolete_at = 0, keep_until = ?2, attempts = 0
         WHERE node = ?1 AND state = 'staged'",
        (id as i64, keep_until),
    )?;
    c.execute(
        "UPDATE upload_attempts SET keep_until = ?2 WHERE node = ?1",
        (id as i64, keep_until),
    )?;
    Cache::forget_tx(c, id)?;
    c.execute("DELETE FROM upload_jobs WHERE node = ?1", [id as i64])?;
    let unpublished: bool = c.query_row(
        "SELECT EXISTS (SELECT 1 FROM nodes WHERE id = ?1 AND deleted = 0 AND version = 0)",
        [id as i64],
        |r| r.get(0),
    )?;
    if unpublished {
        crate::catalog::delete(c, id)?;
    }
    c.execute("DELETE FROM direct_copies WHERE node = ?1", [id as i64])?;
    Ok(())
}

/// The copies a process left half way: no file of theirs appears.
pub(super) fn recover(db: &Db) -> Result<()> {
    let left: Vec<NodeId> = db.with(|c| {
        let mut st = c.prepare("SELECT node FROM direct_copies")?;
        let rows = st.query_map([], |r| r.get::<_, i64>(0))?;
        Ok(rows
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .map(|id| id as u64)
            .collect())
    })?;
    if left.is_empty() {
        return Ok(());
    }
    let keep_until = Failure::Interrupted.keep_until();
    db.tx_durable(|c| {
        for &id in &left {
            discard_tx(c, id, keep_until)?;
        }
        Ok(())
    })
}

/// Whether a part that failed with `error` is tried again.
fn passing(error: &CoreError) -> bool {
    matches!(error, CoreError::Cancelled) || matches!(error, CoreError::Storage(e) if e.transient)
}

impl<S: RemoteStorage> Volume<S> {
    /// The drive's option. Copies that start from now on follow it.
    pub fn set_direct_upload(&self, on: bool) {
        self.inner.direct.on.store(on, Ordering::SeqCst);
    }

    /// How to ask whether the drive may send at all (signed in, its file list readable). While it
    /// says no, a direct copy is refused instead of held.
    pub fn set_direct_gate(&self, may_send: impl Fn() -> bool + Send + Sync + 'static) {
        *lock(&self.inner.direct.may_send) = Some(Arc::new(may_send));
    }

    fn may_send(&self) -> bool {
        let gate = lock(&self.inner.direct.may_send).clone();
        self.require_writable().is_ok() && gate.is_none_or(|may| may())
    }

    /// The writer of the new file behind `h` declared it will be `len` bytes long, and has not
    /// written yet. `true`: the copy is direct. `false`: it goes the usual way.
    pub fn direct_begin(&self, h: Handle, len: u64) -> Result<bool> {
        let (id, creating, wrote) = lock(&self.inner.handles)
            .get(&h.0)
            .map(|open| (open.node, open.creating, open.wrote))
            .ok_or(CoreError::BadHandle)?;
        if self.direct_live(id).is_some() {
            return Ok(true);
        }
        if !self.inner.direct.on.load(Ordering::SeqCst)
            || len <= DIRECT_MIN_BYTES
            || len > MAX_FILE_SIZE
            || !creating
            || wrote
        {
            return Ok(false);
        }
        let node = self.file(id)?;
        if node.version != 0 || node.size != 0 {
            return Ok(false);
        }
        if !self.may_send() {
            return Err(CoreError::ReadOnly);
        }
        let guard = self.guard(id);
        let mut st = lock(&guard);
        if self.inner.cache.entry(id)?.is_some_and(|e| e.dirty) {
            return Ok(false);
        }
        // before any of its bytes: what a crash leaves behind is found by this row
        self.inner.db.tx(|c| {
            c.execute(
                "INSERT OR IGNORE INTO direct_copies(node) VALUES (?1)",
                [id as i64],
            )?;
            Ok(())
        })?;
        let copy = Arc::new(DirectCopy {
            node: id,
            name: node.name.clone(),
            len,
            writer: h.0,
            order: Mutex::default(),
            slots: Mutex::default(),
            waiting: AtomicUsize::new(0),
            finishing: AtomicBool::new(false),
            driving: AtomicBool::new(false),
            claimed: AtomicBool::new(false),
            since: Mutex::new(Clock::now()),
            resumed: AtomicU64::new(0),
            changed: Notify::new(),
            end: watch::Sender::new(None),
            stop: CancellationToken::new(),
        });
        lock(&self.inner.direct.copies).insert(id, copy);
        let prepared = self.ensure_dirty(&node, &mut st).and_then(|_| {
            if self.inner.cfg.memory_staging {
                Ok(())
            } else {
                self.inner.cache.hold_in_ram(id)
            }
        });
        if let Err(e) = prepared {
            lock(&self.inner.direct.copies).remove(&id);
            self.inner
                .db
                .tx(|c| discard_tx(c, id, Failure::of(&e).keep_until()))?;
            return Err(e);
        }
        let mut part = self.file_geometry(id).2;
        if self.inner.cfg.memory_staging {
            // all the part slots together fit the write buffer, or copies each holding a part
            // half filled could leave none of them room to finish one
            let block = self.inner.cfg.block_size.max(1);
            let share = self.inner.staging_wanted.load(Ordering::Relaxed) / DIRECT_PARTS as u64;
            part = part.min((share / block).max(1) * block);
        }
        self.pin_part_size(id, part);
        self.hook("direct.begun");
        Ok(true)
    }

    fn direct_of(&self, id: NodeId) -> Option<Arc<DirectCopy>> {
        lock(&self.inner.direct.copies).get(&id).cloned()
    }

    /// The copy of `id` while it has not ended.
    pub(super) fn direct_live(&self, id: NodeId) -> Option<Arc<DirectCopy>> {
        self.direct_of(id).filter(|copy| copy.live())
    }

    /// Call after every write or size change, before answering it. When the file behind `h` is a
    /// direct copy with all its bytes accepted, this returns only once Telegram confirmed every
    /// part and the file's record is durable here: `true`. An error means no file appears.
    /// `false` at once for anything else.
    pub async fn direct_finish(&self, h: Handle, token: &CancellationToken) -> Result<bool> {
        let id = self.node_of(h)?;
        let Some(copy) = self.direct_of(id) else {
            return Ok(false);
        };
        if copy.outcome().is_none() {
            if !copy.complete() {
                return Ok(false);
            }
            copy.finishing.store(true, Ordering::SeqCst);
            self.start_direct(&copy);
            copy.changed.notify_waiters();
            let mut end = copy.end.subscribe();
            tokio::select! {
                biased;
                // Windows gave the request up: only the person's own cancel deletes
                () = token.cancelled() => {
                    self.direct_end(id, Failure::Interrupted);
                }
                // in its own block: what `wait_for` lends is not to be held across anything
                () = async { let _ = end.wait_for(Option::is_some).await; } => {}
            }
        }
        match copy.outcome() {
            Some(End::Done) => Ok(true),
            Some(End::Failed(failure)) => Err(failure.error()),
            Some(End::Left) | None => Ok(false),
        }
    }

    /// The person gave up: both sides stop, no file appears and what was sent is deleted, also
    /// when the request had already been given up on, which by itself keeps it.
    pub fn direct_cancel(&self, h: Handle) -> Result<()> {
        let id = self.node_of(h)?;
        if !self.direct_cancel_node(id)
            && self
                .direct_of(id)
                .is_some_and(|copy| matches!(copy.failure(), Some(Failure::Interrupted)))
        {
            let due = Failure::Cancelled.keep_until();
            self.inner.db.tx(|c| {
                c.execute(
                    "UPDATE parts SET keep_until = ?2 WHERE node = ?1 AND keep_until > ?2",
                    (id as i64, due),
                )?;
                c.execute(
                    "UPDATE upload_attempts SET keep_until = ?2
                     WHERE node = ?1 AND keep_until > ?2",
                    (id as i64, due),
                )?;
                Ok(())
            })?;
        }
        Ok(())
    }

    /// `true` when `id` was a running direct copy, which is now cancelled and gone.
    pub(super) fn direct_cancel_node(&self, id: NodeId) -> bool {
        self.direct_end(id, Failure::Cancelled)
    }

    /// The same for a copy whose request was given up on: what it sent is kept.
    pub(super) fn direct_interrupt_node(&self, id: NodeId) -> bool {
        self.direct_end(id, Failure::Interrupted)
    }

    /// End the running copy of `id` without its file.
    fn direct_end(&self, id: NodeId, failure: Failure) -> bool {
        let Some(copy) = self.direct_of(id) else {
            return false;
        };
        let guard = self.guard(id);
        let mut st = lock(&guard);
        if !copy.claim() {
            return false;
        }
        let keep_until = failure.keep_until();
        if let Err(e) = self.inner.db.tx_durable(|c| discard_tx(c, id, keep_until)) {
            // the row stays: the next open removes what this one could not
            tracing::warn!(node = id, "could not remove a direct copy: {e}");
        }
        st.bump_all();
        st.staged = false;
        self.cancel_node(id);
        if let Err(e) = self.inner.cache.discard_file(id) {
            tracing::warn!(node = id, "could not drop a direct copy's data: {e}");
        }
        // last: whoever waits for the end finds the file already gone
        copy.finished(End::Failed(failure));
        true
    }

    /// The file is not written from start to end after all: it stays, and from here on it is
    /// sent like any other. `tell`: the person is told, as its writer still expects nothing.
    pub(super) fn direct_leave(&self, id: NodeId, tell: bool) -> Result<()> {
        let Some(copy) = self.direct_of(id) else {
            return Ok(());
        };
        let guard = self.guard(id);
        let _st = lock(&guard);
        if !copy.claim() {
            return Ok(());
        }
        self.inner.db.tx(|c| {
            c.execute("DELETE FROM direct_copies WHERE node = ?1", [id as i64])?;
            Ok(())
        })?;
        // a drive that stages on disk takes the bytes there, as it would have from the start
        let moved = if self.inner.cfg.memory_staging {
            Ok(0)
        } else {
            self.inner.cache.spill_volatile_entry_to_disk(id)
        };
        if tell {
            lock(&self.inner.direct.left).push(copy.name.clone());
        }
        copy.finished(End::Left);
        moved.map(|_| ())
    }

    /// `h` is going away, closed by the writer or (`closed` false) by a forced unmount. `true`:
    /// its direct copy did not make it, so nothing is left to close.
    pub(super) fn direct_release(&self, h: Handle, closed: bool) -> bool {
        let Ok(id) = self.node_of(h) else {
            return false;
        };
        let Some(copy) = self.direct_of(id).filter(|copy| copy.writer == h.0) else {
            return false;
        };
        if copy.live() {
            // held in `direct_finish`, the writer has not been told it is done
            let told = copy.complete() && !copy.finishing.load(Ordering::SeqCst);
            if closed && (told || copy.untouched()) {
                // what the writer was told is there is never dropped, be it bytes or a size
                if let Err(e) = self.direct_leave(id, false) {
                    tracing::warn!(node = id, "could not move a direct copy to disk: {e}");
                }
            } else {
                self.direct_end(id, Failure::Interrupted);
            }
        }
        lock(&self.inner.direct.copies).remove(&id);
        copy.failure().is_some()
    }

    /// The direct copy behind `h`, if it is one.
    pub fn direct_state(&self, h: Handle) -> Result<Option<DirectState>> {
        let id = self.node_of(h)?;
        Ok(self.direct_live(id).map(|copy| DirectState {
            node: id,
            len: copy.len,
            written: lock(&copy.order).prefix,
            transfer: self.direct_transfer_of(&copy),
        }))
    }

    /// How many direct copies are running: exit and unmount ask before they interrupt them.
    pub fn direct_copies(&self) -> u64 {
        lock(&self.inner.direct.copies)
            .values()
            .filter(|copy| copy.live())
            .count() as u64
    }

    /// Stop every direct copy because the drive is going away. No file appears, and what was sent
    /// is kept for [`DIRECT_KEEP`]. Returns how many were stopped.
    pub fn interrupt_direct_copies(&self) -> u64 {
        let running: Vec<NodeId> = lock(&self.inner.direct.copies)
            .values()
            .filter(|copy| copy.live())
            .map(|copy| copy.node)
            .collect();
        running
            .into_iter()
            .filter(|&id| self.direct_end(id, Failure::Interrupted))
            .count() as u64
    }

    /// Names of the files that stopped being direct copies since the last call, because they were
    /// not written from start to end: they are sent in the background instead.
    pub fn take_direct_left(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.inner.direct.left))
    }

    // ----- what the write path asks -----

    /// The copy a write of `[offset, offset + len)` to `id` belongs to. `None` for any other
    /// file, also for one this write takes out of direct mode.
    pub(super) fn direct_write(
        &self,
        id: NodeId,
        offset: u64,
        len: u64,
    ) -> Result<Option<Arc<DirectCopy>>> {
        let Some(copy) = self.direct_of(id) else {
            return Ok(None);
        };
        match copy.outcome() {
            Some(End::Failed(failure)) => return Err(failure.error()),
            Some(End::Done | End::Left) => return Ok(None),
            None => {}
        }
        let part = self.file_geometry(id).2.max(1);
        let taken = offset + len <= copy.len && lock(&copy.order).claim(offset, offset + len, part);
        if !taken {
            self.direct_leave(id, true)?;
            return Ok(None);
        }
        self.start_direct(&copy);
        Ok(Some(copy))
    }

    /// Take a slot of the drive for part `part`, waiting for one. `false`: the file stopped being
    /// a direct copy meanwhile.
    pub(super) async fn direct_slot(
        &self,
        copy: &Arc<DirectCopy>,
        part: u64,
        stop: &CancellationToken,
    ) -> Result<bool> {
        if lock(&copy.slots).contains_key(&part) {
            return Ok(true);
        }
        copy.waiting.fetch_add(1, Ordering::SeqCst);
        let slot = tokio::select! {
            biased;
            () = stop.cancelled() => None,
            () = copy.stop.cancelled() => None,
            slot = self.inner.direct.slots.clone().acquire_owned() => slot.ok(),
        };
        copy.waiting.fetch_sub(1, Ordering::SeqCst);
        match (slot, copy.outcome()) {
            (_, Some(End::Failed(failure))) => Err(failure.error()),
            (_, Some(End::Left)) => Ok(false),
            (Some(slot), _) => {
                // a second write of the same part may have taken one meanwhile: this one is
                // given back
                lock(&copy.slots).entry(part).or_insert(slot);
                // waiting for a turn is not time without progress
                *lock(&copy.since) = Clock::now();
                Ok(true)
            }
            (None, _) => Err(CoreError::Cancelled),
        }
    }

    /// The error a failed direct write reports, ending its copy.
    pub(super) fn direct_write_failed(
        &self,
        copy: &Arc<DirectCopy>,
        error: CoreError,
    ) -> CoreError {
        if let Some(failure) = copy.failure() {
            return failure.error();
        }
        // a cancelled write is the caller's to decide about (`write_cancellable`, `quiesce`)
        if !matches!(error, CoreError::Cancelled) {
            self.direct_end(copy.node, Failure::of(&error));
        }
        error
    }

    // ----- what the uploader asks -----

    /// How far parts of `id` may be cut: a direct copy sends only what has all arrived.
    pub(super) fn direct_prefix(&self, id: NodeId) -> Option<u64> {
        self.direct_live(id).map(|copy| lock(&copy.order).prefix)
    }

    /// Part `part` of `id` is confirmed and out of RAM: its slot is free.
    pub(super) fn direct_sent(&self, id: NodeId, part: u64) {
        if let Some(copy) = self.direct_of(id) {
            lock(&copy.slots).remove(&part);
        }
    }

    /// `len` bytes of `id` were found already on the remote.
    pub(super) fn direct_resumed(&self, id: NodeId, len: u64) {
        if let Some(copy) = self.direct_of(id) {
            copy.resumed.fetch_add(len, Ordering::SeqCst);
        }
    }

    /// For a part recorded too late to be part of its copy: how long it is kept.
    pub(super) fn direct_keep_until(&self, id: NodeId) -> i64 {
        self.direct_of(id)
            .and_then(|copy| copy.failure())
            .map_or(0, |failure| failure.keep_until())
    }

    /// `id` was just published; the caller holds its node guard.
    pub(super) fn direct_done(&self, id: NodeId) {
        if let Some(copy) = self.direct_of(id)
            && copy.claim()
        {
            copy.finished(End::Done);
        }
    }

    // ----- the task of a copy -----

    fn start_direct(&self, copy: &Arc<DirectCopy>) {
        if copy.driving.swap(true, Ordering::SeqCst) {
            return;
        }
        let (volume, copy) = (self.clone(), copy.clone());
        let mut tasks = lock(&self.inner.spill_tasks);
        while tasks.try_join_next().is_some() {} // reap the finished ones
        tasks.spawn(async move {
            tokio::select! {
                biased;
                () = copy.stop.cancelled() => {}
                () = volume.direct_watch(&copy) => {}
                () = volume.direct_send(&copy) => {}
            }
        });
    }

    /// Send the parts as they arrive, and once the writer asks, the rest and the publication.
    async fn direct_send(&self, copy: &Arc<DirectCopy>) {
        let id = copy.node;
        let window = self.spill_window(id);
        let mut delay = RETRY_FIRST;
        loop {
            let sent = window.done.notified();
            let wrote = copy.changed.notified();
            tokio::pin!(sent, wrote);
            sent.as_mut().enable();
            wrote.as_mut().enable();
            let mut failed: Result<()> = Ok(());
            loop {
                let result = lock(&window.state).results.pop_front();
                match result {
                    Some((_, Ok(_))) => delay = RETRY_FIRST,
                    // an error that will not pass is the one that counts
                    Some((_, Err(e))) => {
                        if failed.as_ref().err().is_none_or(passing) {
                            failed = Err(e);
                        }
                    }
                    None => break,
                }
            }
            let finishing = copy.finishing.load(Ordering::SeqCst) && copy.complete();
            if failed.is_ok() {
                if finishing {
                    // the tail and the publication; `direct_done` tells the writer
                    failed = match self.upload(id, &copy.stop).await {
                        Ok(UploadOutcome::Confirmed | UploadOutcome::Dropped) => return,
                        // paused, or it changed meanwhile: again
                        Ok(_) => {
                            tokio::time::sleep(RETRY_FIRST).await;
                            continue;
                        }
                        Err(e) => Err(e),
                    };
                } else {
                    failed = self.top_up_window(id, &[], &window, &copy.stop).await;
                }
            }
            match failed {
                Ok(()) => {
                    tokio::select! {
                        () = sent => {}
                        () = wrote => {}
                        () = tokio::time::sleep(LOOK_EVERY) => {}
                    }
                }
                Err(e) if passing(&e) => {
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(RETRY_MOST);
                }
                Err(e) => {
                    self.direct_end(id, Failure::of(&e));
                    return;
                }
            }
        }
    }

    /// Bytes of parts the remote confirmed and no file lists yet, of one file or of all.
    fn staged_bytes(&self, id: Option<NodeId>) -> u64 {
        self.inner
            .db
            .with(|c| {
                Ok(c.query_row(
                    "SELECT COALESCE(SUM(len), 0) FROM parts
                     WHERE state = 'staged' AND (?1 IS NULL OR node = ?1)",
                    [id.map(|id| id as i64)],
                    |r| r.get::<_, i64>(0),
                )?)
            })
            .unwrap_or(0) as u64
    }

    /// Whether Telegram has something of the copy still to confirm: a whole part the writer
    /// handed over, or everything once it asks for the confirmation. A writer that is slow or
    /// paused keeps no one waiting for the remote.
    fn direct_owes(&self, copy: &DirectCopy) -> bool {
        if copy.finishing.load(Ordering::SeqCst) {
            return true;
        }
        let part = self.file_geometry(copy.node).2.max(1);
        lock(&copy.order).prefix / part * part > self.staged_bytes(Some(copy.node))
    }

    /// Bytes of the copy's parts the remote confirmed, plus those its sends have taken.
    fn direct_moved(&self, id: NodeId) -> u64 {
        let staged = self.staged_bytes(Some(id));
        let sending: u64 = lock(&self.inner.sending)
            .values()
            .filter(|part| part.node == id)
            .map(|part| lock(&part.hashes).read)
            .sum();
        staged + sending
    }

    fn sending_for(&self, id: NodeId) -> bool {
        lock(&self.inner.sending)
            .values()
            .any(|part| part.node == id)
    }

    /// Whether every part slot in use belongs to a copy the person paused.
    fn held_by_paused(&self) -> bool {
        let holders: Vec<NodeId> = lock(&self.inner.direct.copies)
            .values()
            .filter(|copy| !lock(&copy.slots).is_empty())
            .map(|copy| copy.node)
            .collect();
        !holders.is_empty()
            && holders
                .iter()
                .all(|&id| self.inner.queue.is_paused(id).unwrap_or(false))
    }

    /// End the copy once it waited [`DIRECT_STALL_LIMIT`] for Telegram or the network without
    /// progress, or once the drive may no longer send.
    async fn direct_watch(&self, copy: &Arc<DirectCopy>) {
        let id = copy.node;
        // the furthest it got: a part sent again is no progress until it passes that
        let mut best = 0;
        let mut others = 0;
        loop {
            tokio::time::sleep(LOOK_EVERY).await;
            if !self.may_send() {
                self.direct_end(id, Failure::Refused);
                return;
            }
            let moved = self.direct_moved(id);
            let mut progress = moved > best;
            best = best.max(moved);
            progress |= self.inner.queue.is_paused(id).unwrap_or(false) || !self.direct_owes(copy);
            // nothing of it on the wire: its parts wait behind others, and what the remote
            // confirms of theirs brings its turn closer. Bytes a failing send moves do not.
            if !self.sending_for(id) {
                let all = self.staged_bytes(None);
                progress |= all != others;
                others = all;
            }
            if progress {
                *lock(&copy.since) = Clock::now();
            } else if lock(&copy.since).elapsed() >= DIRECT_STALL_LIMIT {
                self.direct_end(id, Failure::Stalled);
                return;
            }
        }
    }

    fn direct_transfer_of(&self, copy: &DirectCopy) -> DirectTransfer {
        let stuck = lock(&copy.since).elapsed();
        let waiting = copy.waiting.load(Ordering::SeqCst) > 0;
        let wait = if self.inner.queue.is_paused(copy.node).unwrap_or(false)
            || (waiting && self.held_by_paused())
        {
            Some(DirectWait::Paused)
        } else if waiting && lock(&copy.slots).is_empty() {
            Some(DirectWait::OtherCopies)
        } else if stuck <= LOOK_EVERY * 2 || !self.direct_owes(copy) {
            None
        } else if self.inner.storage.wait_remaining().is_some() {
            Some(DirectWait::Telegram)
        } else {
            Some(DirectWait::Network)
        };
        DirectTransfer {
            wait,
            // only a wait for Telegram or the network runs out
            wait_secs_left: wait
                .filter(|wait| matches!(wait, DirectWait::Telegram | DirectWait::Network))
                .map(|_| DIRECT_STALL_LIMIT.saturating_sub(stuck).as_secs()),
            resumed_bytes: copy.resumed.load(Ordering::SeqCst),
        }
    }

    /// For the upload list: what to add to the row of `id`.
    pub(super) fn direct_transfer(&self, id: NodeId) -> Option<DirectTransfer> {
        self.direct_live(id)
            .map(|copy| self.direct_transfer_of(&copy))
    }
}
