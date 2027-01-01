//! Remote storage contract and an in-memory test double with fault injection.

use crate::error::StorageError;
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};

/// Durable identity for one dirty publication. The queue keeps this value across retries and
/// derives a distinct value for each part of that publication.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UploadId([u8; 16]);

impl UploadId {
    pub fn new_random() -> std::io::Result<Self> {
        let mut id = [0; 16];
        getrandom::fill(&mut id).map_err(|error| std::io::Error::other(error.to_string()))?;
        Ok(Self(id))
    }

    /// The identity of something that is what it says: the same bytes are the same publication.
    pub fn of_content(bytes: &[u8]) -> Self {
        let hash = blake3::derive_key("telefs content identity v1", bytes);
        Self(hash[..16].try_into().expect("fixed digest length"))
    }

    pub fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }

    pub(crate) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        Some(Self(bytes.try_into().ok()?))
    }

    /// Derive a stable identity from one part's complete encryption and upload geometry.
    /// Retries with different ranges, block sizes, encryption overhead or content versions must
    /// not be deduplicated as the same remote document.
    pub fn for_part(
        self,
        index: u32,
        offset: u64,
        len: u64,
        block_size: u64,
        overhead: u64,
        version: u64,
    ) -> Self {
        let mut hash = blake3::Hasher::new_derive_key("telefs remote part identity v1");
        hash.update(&self.0);
        hash.update(&index.to_le_bytes());
        hash.update(&offset.to_le_bytes());
        hash.update(&len.to_le_bytes());
        hash.update(&block_size.to_le_bytes());
        hash.update(&overhead.to_le_bytes());
        hash.update(&version.to_le_bytes());
        let digest = hash.finalize();
        Self(
            digest.as_bytes()[..16]
                .try_into()
                .expect("fixed digest length"),
        )
    }
}

/// Opaque handle to one uploaded part (for Telegram: a message/file reference).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RemoteRef(pub String);

/// Remote part store. Errors are classified transient (retry) or permanent.
pub trait RemoteStorage: Send + Sync + 'static {
    /// Largest part this backend accepts (Telegram: 4000 x 512 KiB = 2,097,152,000 bytes).
    fn max_part_size(&self) -> u64 {
        u64::MAX
    }

    /// Bytes of upload chunks the remote has acknowledged so far, counted as they are answered.
    /// `None` when the backend only knows finished parts.
    fn uploaded_bytes(&self) -> Option<u64> {
        None
    }

    /// Time left of a wait the remote asked for before it takes more requests.
    fn wait_remaining(&self) -> Option<std::time::Duration> {
        None
    }

    /// Maximum chunk requests one part upload starts in parallel. The volume uses this to keep
    /// enough ready parts available for backends that split each part into concurrent requests.
    fn upload_chunks_per_part(&self) -> usize {
        1
    }

    /// Bytes one upload chunk request carries. The default sends a part as a single request.
    fn upload_chunk_size(&self) -> u64 {
        u64::MAX
    }

    /// Backend-wide upload chunk window. Backends without a shared request window leave the
    /// limit to `VolumeConfig::max_remote_concurrency`.
    fn max_upload_chunk_window(&self) -> usize {
        usize::MAX
    }

    /// Upload one part of exactly `len` bytes streamed from `data`, so no part is ever held
    /// whole in RAM. Reading fewer than `len` bytes is an error.
    fn put_part<R: AsyncRead + Send + Unpin>(
        &self,
        len: u64,
        data: R,
    ) -> impl Future<Output = Result<RemoteRef, StorageError>> + Send;

    /// Upload to the backend namespace selected for a file's first-level folder. Backends that
    /// use one namespace can ignore it.
    fn put_part_to<R: AsyncRead + Send + Unpin>(
        &self,
        _namespace: Option<String>,
        len: u64,
        data: R,
    ) -> impl Future<Output = Result<RemoteRef, StorageError>> + Send {
        self.put_part(len, data)
    }

    /// Upload one part using a durable idempotency key. Backends without remote deduplication
    /// retain the legacy behavior; idempotent backends should return the original reference for
    /// repeated calls with the same ID.
    fn put_part_with_id<R: AsyncRead + Send + Unpin>(
        &self,
        _id: UploadId,
        len: u64,
        data: R,
    ) -> impl Future<Output = Result<RemoteRef, StorageError>> + Send {
        self.put_part(len, data)
    }

    /// Whether uploads into these two namespaces land in the same place, so that files of both
    /// may share one document.
    fn same_destination(&self, a: Option<&str>, b: Option<&str>) -> bool {
        a == b
    }

    /// Idempotent upload into the namespace chosen for a folder: [`put_part_with_id`] plus the
    /// routing of [`put_part_to`]. Backends with one namespace ignore `namespace`.
    ///
    /// [`put_part_with_id`]: RemoteStorage::put_part_with_id
    /// [`put_part_to`]: RemoteStorage::put_part_to
    fn put_part_with_id_to<R: AsyncRead + Send + Unpin>(
        &self,
        _namespace: Option<String>,
        id: UploadId,
        len: u64,
        data: R,
    ) -> impl Future<Output = Result<RemoteRef, StorageError>> + Send {
        self.put_part_with_id(id, len, data)
    }

    /// Copy the published part `source` into the namespace chosen for a folder without sending
    /// its bytes. `len` is the part's stored length: a document holding more than that (a bundle)
    /// is refused, so no other file's bytes travel with it. `None` when the backend has nothing to copy: it is already there, or there
    /// is only one namespace.
    fn forward_part(
        &self,
        _namespace: Option<String>,
        _source: &RemoteRef,
        _len: u64,
        _id: UploadId,
    ) -> impl Future<Output = Result<Option<RemoteRef>, StorageError>> + Send {
        async { Ok(None) }
    }

    /// Resolve a prior upload identity without retransmitting its bytes. `None` means the
    /// backend can confirm that no part was published for this ID; errors mean it cannot yet
    /// determine the result or does not support lookup.
    fn resolve_part_upload(
        &self,
        _id: UploadId,
    ) -> impl Future<Output = Result<Option<RemoteRef>, StorageError>> + Send {
        async {
            Err(StorageError::permanent(
                "remote storage cannot resolve upload identities",
            ))
        }
    }

    /// Like [`RemoteStorage::resolve_part_upload`], for an identity whose upload is being decided
    /// now. A backend whose search can lag behind a publication may look again over its own search
    /// window before it reports `None`, so that a part the remote never took is not kept back for
    /// ever. The default is the plain lookup.
    fn settle_part_upload(
        &self,
        id: UploadId,
    ) -> impl Future<Output = Result<Option<RemoteRef>, StorageError>> + Send {
        self.resolve_part_upload(id)
    }

    fn get_range(
        &self,
        r: &RemoteRef,
        offset: u64,
        len: u64,
    ) -> impl Future<Output = Result<Vec<u8>, StorageError>> + Send;
    /// Ask the remote, not a local cache, whether the part is still there, without downloading
    /// it. Called before a part is referenced instead of sent; an error means send it.
    fn check_part(&self, _r: &RemoteRef) -> impl Future<Output = Result<(), StorageError>> + Send {
        async { Ok(()) }
    }
    /// [`RemoteStorage::check_part`] for many parts, in as few requests as the backend can; one
    /// answer per part, in order.
    fn check_parts(
        &self,
        refs: &[RemoteRef],
    ) -> impl Future<Output = Vec<Result<(), StorageError>>> + Send {
        async move {
            let mut out = Vec::with_capacity(refs.len());
            for r in refs {
                out.push(self.check_part(r).await);
            }
            out
        }
    }
    /// Deleting an already missing part succeeds.
    fn delete(&self, r: &RemoteRef) -> impl Future<Output = Result<(), StorageError>> + Send;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Put,
    Get,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    Transient,
    Permanent,
}

enum When {
    Nth(u64),
    Next(u32),
    Always,
}

struct Rule {
    op: Op,
    when: When,
    fault: Fault,
}

#[derive(Default)]
struct Inner {
    parts: HashMap<String, Vec<u8>>,
    upload_ids: HashMap<UploadId, RemoteRef>,
    next_id: u64,
    calls: [u64; 3],
    check_requests: u64,
    check_gate: Option<std::sync::Arc<tokio::sync::watch::Sender<bool>>>,
    rules: Vec<Rule>,
    corrupt_gets: u32,
    latency: Duration,
    /// Bytes per second an upload is paced to (0 = unlimited).
    throughput: u64,
    max_part_size: Option<u64>,
    /// (chunk requests per part, bytes per chunk request); `None` sends a part in one request.
    upload_chunks: Option<(usize, u64)>,
    get_bytes: u64,
    inflight: [u64; 3],
    max_inflight: [u64; 3],
    /// (op, calls that must be in flight together, first calls still to be held)
    rendezvous: Option<(Op, u64, u64)>,
    /// Per-op gate: calls wait here (still counted as in flight) while it is closed.
    gates: [Option<std::sync::Arc<tokio::sync::watch::Sender<bool>>>; 3],
    /// Per-op turnstile: each call waits (still counted as in flight) for one pass.
    turnstiles: [Option<std::sync::Arc<tokio::sync::Semaphore>>; 3],
    /// Bytes an identified put reads before it waits for the gate.
    stall_after: Option<(u64, std::sync::Arc<tokio::sync::watch::Sender<bool>>)>,
    /// Identified puts still to be stored and then answered with an error.
    lose_answers: u32,
    wait_remaining: Option<Duration>,
}

/// In-memory [`RemoteStorage`] for tests, with call counters and fault injection.
#[derive(Default)]
pub struct MemoryStorage {
    inner: Mutex<Inner>,
}

impl MemoryStorage {
    pub fn new() -> Self {
        Self::default()
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Fail the `n`th call (1-based, counted per operation) of `op`.
    pub fn fail_nth(&self, op: Op, n: u64, fault: Fault) {
        self.inner().rules.push(Rule {
            op,
            when: When::Nth(n),
            fault,
        });
    }

    /// Fail the next `count` calls of `op`.
    pub fn fail_next(&self, op: Op, count: u32, fault: Fault) {
        self.inner().rules.push(Rule {
            op,
            when: When::Next(count),
            fault,
        });
    }

    pub fn fail_always(&self, op: Op, fault: Fault) {
        self.inner().rules.push(Rule {
            op,
            when: When::Always,
            fault,
        });
    }

    /// Store the next `count` identified puts and report each as failed: the answer was lost.
    pub fn lose_answers(&self, count: u32) {
        self.inner().lose_answers = count;
    }

    /// What [`RemoteStorage::wait_remaining`] reports, as a remote that asked to wait does.
    pub fn set_wait_remaining(&self, left: Option<Duration>) {
        self.inner().wait_remaining = left;
    }

    pub fn clear_faults(&self) {
        let mut i = self.inner();
        i.rules.clear();
        i.corrupt_gets = 0;
    }

    /// Flip a byte in the data returned by the next `n` reads (stored data is untouched).
    pub fn corrupt_next_gets(&self, n: u32) {
        self.inner().corrupt_gets = n;
    }

    /// Corrupt the stored bytes of `r` permanently.
    pub fn corrupt(&self, r: &RemoteRef) {
        if let Some(b) = self.inner().parts.get_mut(&r.0).and_then(|d| d.first_mut()) {
            *b ^= 0xff;
        }
    }

    /// Corrupt one stored byte of `r` at `offset`.
    pub fn corrupt_at(&self, r: &RemoteRef, offset: usize) {
        if let Some(b) = self
            .inner()
            .parts
            .get_mut(&r.0)
            .and_then(|d| d.get_mut(offset))
        {
            *b ^= 0xff;
        }
    }

    pub fn set_max_part_size(&self, n: u64) {
        self.inner().max_part_size = Some(n);
    }

    /// Split every upload into chunk requests, as a chunked backend does.
    pub fn set_upload_chunks(&self, per_part: usize, size: u64) {
        self.inner().upload_chunks = Some((per_part, size));
    }

    /// Total bytes returned by `get_range`.
    pub fn get_bytes(&self) -> u64 {
        self.inner().get_bytes
    }

    pub fn set_latency(&self, d: Duration) {
        self.inner().latency = d;
    }

    /// Pace every upload to `bytes_per_sec` (a slow network); the wait is cancel-safe.
    pub fn set_throughput(&self, bytes_per_sec: u64) {
        self.inner().throughput = bytes_per_sec;
    }

    async fn pace(&self, bytes: u64) {
        let rate = self.inner().throughput;
        if rate > 0 {
            tokio::time::sleep(Duration::from_secs_f64(bytes as f64 / rate as f64)).await;
        }
    }

    /// Most simultaneous calls of `op` seen (meaningful with a latency set).
    pub fn max_in_flight(&self, op: Op) -> u64 {
        self.inner().max_inflight[op as usize]
    }

    /// Hold the next `n` calls of `op` until all `n` are in flight at once, so concurrency
    /// tests measure a deterministic peak instead of racing a latency. Gives up after five
    /// seconds, so a concurrency bound below `n` fails the assertion rather than hanging.
    pub fn rendezvous(&self, op: Op, n: u64) {
        self.inner().rendezvous = Some((op, n, n));
    }

    /// Make every call of `op` wait, still counted as in flight, until [`open_gate`] is called.
    /// Tests use it to hold an operation open without racing a timer.
    ///
    /// [`open_gate`]: MemoryStorage::open_gate
    pub fn close_gate(&self, op: Op) {
        let mut i = self.inner();
        let gate = i.gates[op as usize]
            .get_or_insert_with(|| std::sync::Arc::new(tokio::sync::watch::channel(true).0));
        gate.send_replace(false);
    }

    /// Make every call of `op` wait, still counted as in flight, for a pass given by
    /// [`let_through`](MemoryStorage::let_through): tests finish calls one at a time.
    pub fn hold_each(&self, op: Op) {
        self.inner().turnstiles[op as usize] =
            Some(std::sync::Arc::new(tokio::sync::Semaphore::new(0)));
    }

    /// Let `n` calls held by [`hold_each`](MemoryStorage::hold_each) go on.
    pub fn let_through(&self, op: Op, n: usize) {
        if let Some(t) = self.inner().turnstiles[op as usize].as_ref() {
            t.add_permits(n);
        }
    }

    /// Make every identified put read `bytes` of its stream and then wait until
    /// [`resume_puts`](MemoryStorage::resume_puts): a part caught half sent.
    pub fn stall_puts_after(&self, bytes: u64) {
        let gate = std::sync::Arc::new(tokio::sync::watch::channel(false).0);
        self.inner().stall_after = Some((bytes, gate));
    }

    pub fn resume_puts(&self) {
        if let Some((_, gate)) = self.inner().stall_after.as_ref() {
            gate.send_replace(true);
        }
    }

    /// Release every call held by [`close_gate`](MemoryStorage::close_gate).
    pub fn open_gate(&self, op: Op) {
        if let Some(gate) = self.inner().gates[op as usize].as_ref() {
            gate.send_replace(true);
        }
    }

    /// Make every existence check wait, already counted, until
    /// [`open_check_gate`](MemoryStorage::open_check_gate): a check the remote holds back.
    pub fn close_check_gate(&self) {
        self.inner().check_gate = Some(std::sync::Arc::new(tokio::sync::watch::channel(false).0));
    }

    pub fn open_check_gate(&self) {
        if let Some(gate) = self.inner().check_gate.take() {
            gate.send_replace(true);
        }
    }

    pub fn calls(&self, op: Op) -> u64 {
        self.inner().calls[op as usize]
    }

    /// Existence-check requests made so far.
    pub fn check_requests(&self) -> u64 {
        self.inner().check_requests
    }

    pub fn part_count(&self) -> usize {
        self.inner().parts.len()
    }

    pub fn stored_bytes(&self) -> u64 {
        self.inner().parts.values().map(|d| d.len() as u64).sum()
    }

    /// Raw bytes of every stored part (tests: check what the remote can see).
    pub fn all_parts(&self) -> Vec<Vec<u8>> {
        self.inner().parts.values().cloned().collect()
    }

    pub fn contains(&self, r: &RemoteRef) -> bool {
        self.inner().parts.contains_key(&r.0)
    }

    /// Count the call, sleep the configured latency, and return the injected fault if any.
    async fn enter(&self, op: Op) -> Result<(), StorageError> {
        let (latency, fault, hold, gate, turnstile) = {
            let mut i = self.inner();
            i.calls[op as usize] += 1;
            i.inflight[op as usize] += 1;
            i.max_inflight[op as usize] = i.max_inflight[op as usize].max(i.inflight[op as usize]);
            let n = i.calls[op as usize];
            let mut hit = None;
            for r in i.rules.iter_mut().filter(|r| r.op == op) {
                let fire = match &mut r.when {
                    When::Nth(k) => *k == n,
                    When::Next(c) if *c > 0 => {
                        *c -= 1;
                        true
                    }
                    When::Next(_) => false,
                    When::Always => true,
                };
                if fire {
                    hit = Some(r.fault);
                    break;
                }
            }
            let mut hold = None;
            if let Some((rop, n, remaining)) = &mut i.rendezvous
                && *rop == op
                && *remaining > 0
            {
                *remaining -= 1;
                hold = Some(*n);
            }
            let gate = i.gates[op as usize].as_ref().map(|g| g.subscribe());
            let turnstile = i.turnstiles[op as usize].clone();
            (i.latency, hit, hold, gate, turnstile)
        };
        if let Some(t) = turnstile
            && let Ok(pass) = t.acquire().await
        {
            pass.forget();
        }
        if let Some(n) = hold {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while self.inner().inflight[op as usize] < n && std::time::Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
        if let Some(mut gate) = gate {
            let _ = gate.wait_for(|open| *open).await;
        }
        if !latency.is_zero() {
            tokio::time::sleep(latency).await;
        }
        self.inner().inflight[op as usize] -= 1;
        match fault {
            Some(Fault::Transient) => Err(StorageError::transient("injected")),
            Some(Fault::Permanent) => Err(StorageError::permanent("injected")),
            None => Ok(()),
        }
    }
}

impl RemoteStorage for MemoryStorage {
    fn upload_chunks_per_part(&self) -> usize {
        self.inner()
            .upload_chunks
            .map_or(1, |(per_part, _)| per_part)
    }

    fn upload_chunk_size(&self) -> u64 {
        self.inner()
            .upload_chunks
            .map_or(u64::MAX, |(_, size)| size)
    }

    fn same_destination(&self, _a: Option<&str>, _b: Option<&str>) -> bool {
        true // one namespace
    }

    fn max_part_size(&self) -> u64 {
        self.inner().max_part_size.unwrap_or(u64::MAX)
    }

    fn wait_remaining(&self) -> Option<Duration> {
        self.inner().wait_remaining
    }

    async fn put_part<R: AsyncRead + Send + Unpin>(
        &self,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        self.enter(Op::Put).await?;
        let mut buf = Vec::new();
        let n = data
            .take(len)
            .read_to_end(&mut buf)
            .await
            .map_err(|e| StorageError::transient(e.to_string()))?;
        if n as u64 != len {
            return Err(StorageError::permanent(
                "stream shorter than announced length",
            ));
        }
        self.pace(n as u64).await;
        let mut i = self.inner();
        i.next_id += 1;
        let id = format!("mem-{}", i.next_id);
        i.parts.insert(id.clone(), buf);
        Ok(RemoteRef(id))
    }

    async fn put_part_with_id<R: AsyncRead + Send + Unpin>(
        &self,
        upload_id: UploadId,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        self.enter(Op::Put).await?;
        let mut buf = Vec::new();
        let mut data = data.take(len);
        let stall = self.inner().stall_after.clone();
        if let Some((bytes, gate)) = stall {
            (&mut data)
                .take(bytes)
                .read_to_end(&mut buf)
                .await
                .map_err(|e| StorageError::transient(e.to_string()))?;
            let _ = gate.subscribe().wait_for(|open| *open).await;
        }
        data.read_to_end(&mut buf)
            .await
            .map_err(|e| StorageError::transient(e.to_string()))?;
        let n = buf.len();
        if n as u64 != len {
            return Err(StorageError::permanent(
                "stream shorter than announced length",
            ));
        }
        self.pace(n as u64).await;
        let mut i = self.inner();
        if let Some(remote) = i.upload_ids.get(&upload_id) {
            return match i.parts.get(&remote.0) {
                Some(original) if *original == buf => Ok(remote.clone()),
                Some(_) => Err(StorageError::permanent(
                    "upload identity was reused with different bytes",
                )),
                None => Err(StorageError::permanent(
                    "upload identity refers to a deleted part",
                )),
            };
        }
        i.next_id += 1;
        let remote = RemoteRef(format!("mem-{}", i.next_id));
        i.parts.insert(remote.0.clone(), buf);
        i.upload_ids.insert(upload_id, remote.clone());
        if i.lose_answers > 0 {
            i.lose_answers -= 1;
            return Err(StorageError::transient("the answer was lost"));
        }
        Ok(remote)
    }

    async fn resolve_part_upload(
        &self,
        upload_id: UploadId,
    ) -> Result<Option<RemoteRef>, StorageError> {
        let i = self.inner();
        Ok(i.upload_ids
            .get(&upload_id)
            .filter(|remote| i.parts.contains_key(&remote.0))
            .cloned())
    }

    async fn get_range(
        &self,
        r: &RemoteRef,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>, StorageError> {
        self.enter(Op::Get).await?;
        let mut i = self.inner();
        let data = i
            .parts
            .get(&r.0)
            .ok_or_else(|| StorageError::permanent("part not found"))?;
        let end = offset.checked_add(len).filter(|e| *e <= data.len() as u64);
        let Some(end) = end else {
            return Err(StorageError::permanent("range out of bounds"));
        };
        let mut out = data[offset as usize..end as usize].to_vec();
        i.get_bytes += out.len() as u64;
        if i.corrupt_gets > 0 {
            i.corrupt_gets -= 1;
            if let Some(b) = out.first_mut() {
                *b ^= 0xff;
            }
        }
        Ok(out)
    }

    async fn check_part(&self, r: &RemoteRef) -> Result<(), StorageError> {
        self.inner().check_requests += 1;
        if self.contains(r) {
            Ok(())
        } else {
            Err(StorageError::permanent("part not found"))
        }
    }

    async fn check_parts(&self, refs: &[RemoteRef]) -> Vec<Result<(), StorageError>> {
        // Telegram takes 100 messages per request
        let gate = {
            let mut i = self.inner();
            i.check_requests += refs.len().div_ceil(100) as u64;
            // nothing to ask about is no request, as on Telegram: it is never held
            let held = i.check_gate.as_ref().filter(|_| !refs.is_empty());
            held.map(|gate| gate.subscribe())
        };
        if let Some(mut gate) = gate {
            let _ = gate.wait_for(|open| *open).await;
        }
        refs.iter()
            .map(|r| {
                if self.contains(r) {
                    Ok(())
                } else {
                    Err(StorageError::permanent("part not found"))
                }
            })
            .collect()
    }

    async fn delete(&self, r: &RemoteRef) -> Result<(), StorageError> {
        self.enter(Op::Delete).await?;
        let mut i = self.inner();
        i.parts.remove(&r.0);
        i.upload_ids.retain(|_, remote| remote != r);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
