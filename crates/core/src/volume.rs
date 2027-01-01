//! Volume facade: catalog + staging cache + upload queue + remote storage.
//!
//! Locking: one short `std::sync::Mutex` per node serializes cache mutations, uploads'
//! snapshot reads and publishing for that node. It is never held across an `.await`
//! (the compiler enforces this: the futures must stay `Send`).
//!
//! Content model: a file's published content is a list of parts (version N). Writing makes
//! the file's whole content local ("hydrated") and dirty; the uploader later publishes
//! version N+1 atomically after every part is confirmed remotely.

use crate::cache::CacheEntry;
use crate::cache::{Cache, CacheStats};
use crate::catalog::{Catalog, Node, NodeId, NodeKind, ROOT_ID};
use crate::crypto::{BLOCK_OVERHEAD, BlockCipher, BlockMeta, MasterKey};
use crate::db::{Db, next_retention_timestamp_tx, now_ms};
use crate::error::{CoreError, Result, StorageError};
use crate::path::VPath;
use crate::queue::{ATTEMPT_BUDGET, JobInfo, Queue, QueueConfig, QueueStats};
use crate::storage::{RemoteRef, RemoteStorage, UploadId};
use crate::stream::{CryptCtx, NodeState, PartReader, WriteBufferStats};
use rusqlite::{Connection, OptionalExtension, Row};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::{Semaphore, SemaphorePermit};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

/// Largest supported file (1 PiB); keeps offsets, sizes and part counts far from overflow.
pub const MAX_FILE_SIZE: u64 = 1 << 50;
/// The most a pause may make be sent again: a larger part on the wire is finished instead.
const PAUSE_CANCEL_LIMIT: u64 = 32 << 20;
/// How soon an upload that found a write half applied is tried again, if the write goes on.
const PARTIAL_WRITE_RETRY: Duration = Duration::from_millis(200);
/// Ceiling of RAM staging when an internal caller supplies a larger limit: the largest buffer a
/// person can choose.
pub const MAX_MEMORY_STAGING_BYTES: u64 = 65_535 << 20;
pub const DEFAULT_MEMORY_STAGING_BYTES: u64 = 1024 << 20;
const DEVICE_CACHE_LIMIT_BYTES: u64 = 2 << 30;
const DEVICE_MEMORY_STAGING_LIMIT_BYTES: u64 = 128 << 20;
const DEVICE_UPLOAD_PART_SIZE_BYTES: u64 = 32 << 20;
/// Bounds of the share of the staging limit the remote concurrency is counted in.
const MAX_DEVICE_CONCURRENCY_UNIT_BYTES: u64 = 8 << 20;
const MIN_DEVICE_CONCURRENCY_UNIT_BYTES: u64 = 1 << 20;
const DEVICE_REMOTE_CONCURRENCY: u64 = 4;
/// RAM kept above the write buffer for the two copies of one 512 KiB upload chunk, as on the PC:
/// without it a backend sharing the budget cannot send anything once the buffer is full.
const DEVICE_UPLOAD_HEADROOM_BYTES: u64 = 1 << 20;

pub use crate::cache::FreeSpace;
pub use crate::catalog::RemoteViewFile;

#[derive(Debug, Clone)]
pub struct VolumeConfig {
    /// Local disk budget for the read cache and the write queue together; unconfirmed data
    /// beyond it fails with `NoSpace`.
    pub cache_limit: u64,
    /// Budget of the durable write queue (resident dirty bytes), apart from the read cache.
    /// With a value, writers never need the whole file locally: complete parts are uploaded
    /// while the file is still being written and their local bytes are released once the
    /// remote confirmed them and the journal recorded it; a writer waits (up to
    /// `stall_timeout`) when the network lags. The part size is capped at half of it. `None`
    /// keeps the older behavior: dirty data may use the whole `cache_limit` and nothing is
    /// uploaded before the file is closed.
    pub staging_limit: Option<u64>,
    /// Keep dirty write blocks in RAM instead of the cache files. `staging_limit` is the RAM
    /// cap; confirmed parts leave the buffer and a full buffer applies writer backpressure.
    pub memory_staging: bool,
    /// How long a writer waits for the write queue to drain before failing with `NoSpace`.
    pub stall_timeout: Duration,
    /// Size of the thumbnail and icon cache, apart from the read cache; 0 turns it off.
    pub preview_limit: u64,
    /// Keep downloaded blocks for later reads. `false` stores nothing: every read goes to the
    /// remote.
    pub read_cache: bool,
    /// Where the cache files live (default: `cache` inside the volume directory).
    pub cache_dir: Option<std::path::PathBuf>,
    /// Sparse files and hole punching for the cache files (see `telefs-sparse`); `None` uses
    /// plain files.
    pub sparse: Option<Arc<dyn crate::cache::SparseFiles>>,
    /// Upload segment size, further capped by [`RemoteStorage::max_part_size`]. Uploads are
    /// streamed, so memory use does not depend on it.
    pub part_size: u64,
    /// Integrity block size: every block has its own blake3 hash, reads fetch and verify only
    /// the blocks they need. Keep it a multiple of the remote's download grid (Telegram: 1 MiB).
    pub block_size: u64,
    pub queue: QueueConfig,
    /// Maximum simultaneous remote calls.
    pub max_remote_concurrency: usize,
    /// How long the remote content of deleted or replaced files is kept before
    /// [`Volume::purge_tombstones`] releases it (default 7 days).
    pub purge_grace: Duration,
    /// Direct mode: no read cache (same as `read_cache: false`). Pending data is still queued
    /// locally until the remote confirmed it (it is never dropped), within `staging_limit`.
    pub direct_mode: bool,
    /// Identity of the current OS boot, from the platform side (`telefs-boot`). A change since
    /// the last open means a reboot, after which unflushed data is `unverified`. `None` means
    /// unknown: no reboot is ever detected.
    pub boot_id: Option<String>,
    /// Share (percent) of the cache disk that dirty data on disk must leave free; `0` = no
    /// reserve. Needs `free_space`.
    pub disk_free_reserve_percent: u8,
    /// Drop clean cached files not opened for this long (`None` keeps them until size needs them).
    pub cache_retention: Option<Duration>,
    /// How to read the free and total bytes of the cache folder's disk.
    pub free_space: Option<FreeSpace>,
    /// RAM shared with the other volumes of the agent. A volume with RAM staging keeps its
    /// blocks within it too, so volumes mounted together cannot hold more than its limit.
    pub ram_budget: Option<Arc<crate::cache::RamBudget>>,
}

impl Default for VolumeConfig {
    fn default() -> Self {
        Self {
            cache_limit: 10 << 30,
            staging_limit: None,
            memory_staging: false,
            stall_timeout: Duration::from_secs(600),
            preview_limit: 0,
            read_cache: true,
            cache_dir: None,
            sparse: None,
            part_size: 32 << 20,
            block_size: 1 << 20,
            queue: QueueConfig::default(),
            max_remote_concurrency: 8,
            purge_grace: Duration::from_secs(7 * 24 * 3600),
            direct_mode: false,
            boot_id: None,
            disk_free_reserve_percent: 0,
            cache_retention: None,
            free_space: None,
            ram_budget: None,
        }
    }
}

/// Conservative cache and upload settings derived from a device resource snapshot.
///
/// Create one profile when opening volumes for a device and apply it to each config so the
/// volumes share the same RAM staging budget. Resource readings are snapshots; callers can
/// create a new profile when they next open or remount after available storage changes.
#[derive(Debug, Clone)]
pub struct DeviceResourceProfile {
    pub cache_limit: u64,
    pub staging_limit: u64,
    pub part_size: u64,
    pub max_remote_concurrency: usize,
    ram_budget: Arc<crate::cache::RamBudget>,
}

impl DeviceResourceProfile {
    /// Compute mobile defaults from installed RAM and the cache disk's current free bytes.
    pub fn from_snapshot(total_memory_bytes: u64, free_storage_bytes: u64) -> Self {
        let cache_limit = (free_storage_bytes / 4).min(DEVICE_CACHE_LIMIT_BYTES);
        let staging_limit = (total_memory_bytes / 16)
            .min(free_storage_bytes / 32)
            .min(DEVICE_MEMORY_STAGING_LIMIT_BYTES);
        let unit = (staging_limit / 8).clamp(
            MIN_DEVICE_CONCURRENCY_UNIT_BYTES,
            MAX_DEVICE_CONCURRENCY_UNIT_BYTES,
        );
        let max_remote_concurrency = (staging_limit / unit / DEVICE_REMOTE_CONCURRENCY)
            .clamp(1, DEVICE_REMOTE_CONCURRENCY) as usize;

        Self {
            cache_limit,
            staging_limit,
            part_size: DEVICE_UPLOAD_PART_SIZE_BYTES,
            max_remote_concurrency,
            ram_budget: crate::cache::RamBudget::with_upload_headroom(
                staging_limit,
                DEVICE_UPLOAD_HEADROOM_BYTES.min(staging_limit),
            ),
        }
    }

    /// Apply this profile's limits while preserving other caller-selected volume options.
    pub fn apply_to(&self, config: &mut VolumeConfig) {
        config.cache_limit = self.cache_limit;
        config.staging_limit = Some(self.staging_limit);
        config.memory_staging = true;
        config.part_size = self.part_size;
        config.max_remote_concurrency = self.max_remote_concurrency;
        config.ram_budget = Some(self.ram_budget.clone());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Handle(u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadOutcome {
    /// New version published; data is clean.
    Confirmed,
    /// Transient failure; the job was re-queued with backoff.
    Retry,
    /// Permanent failure or too many attempts; dirty data stays in the cache.
    Failed,
    /// The file changed during the upload; it was re-queued.
    Superseded,
    /// The file was deleted (or had nothing to upload).
    Dropped,
    /// Cancelled by the caller; the job was re-queued without penalty and uploaded parts are kept.
    Cancelled,
}

#[derive(Debug, Clone, Copy)]
pub struct UploadReport {
    pub node: NodeId,
    pub outcome: UploadOutcome,
}

/// Disk flushes issued so far: durable catalog commits and cache file fsyncs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncCounters {
    pub durable_commits: u64,
    pub file_fsyncs: u64,
}

/// Where the bytes are, and what this app wrote to the local disk. Written-byte counters are
/// an application-side estimate of local writes (data and zero fills the app asked the OS to
/// write), not a measure of NAND wear: the OS, file system and drive add their own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StorageDiagnostics {
    /// Bytes of downloaded blocks kept for later reads.
    pub read_cache_bytes: u64,
    /// Bytes of unconfirmed data held locally, waiting for upload.
    pub upload_queue_bytes: u64,
    /// Bytes of parts being sent right now (not yet confirmed by the remote).
    pub pending_confirmation_bytes: u64,
    /// Bytes of parts the remote confirmed whose file version is not published yet.
    pub staged_remote_bytes: u64,
    /// Bytes confirmed remotely and published, since the volume was created.
    pub confirmed_bytes: u64,
    /// Cumulative bytes written locally for the read cache.
    pub local_write_read_cache_bytes: u64,
    /// Cumulative bytes written locally for the upload queue (staging).
    pub local_write_staging_bytes: u64,
}

/// Upload preparation and backpressure time since the previous diagnostic sample.
/// Durations may exceed the sample interval because concurrent parts add their work time together.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UploadWorkTimings {
    pub source_read: Duration,
    pub source_wait: Duration,
    pub buffer_wait: Duration,
    pub hash_encrypt: Duration,
    pub permit_wait_total: Duration,
    pub permit_wait_count: u64,
    pub permit_wait_max: Duration,
}

#[derive(Debug, Clone, Copy)]
pub struct VolumeStats {
    pub queue: QueueStats,
    pub cache: CacheStats,
    pub storage: StorageDiagnostics,
    /// Unpublished files whose bytes exist only in RAM.
    pub ram_only_files: u64,
    /// Direct copies running.
    pub direct_copies: u64,
}

/// Holds a drain's claim on a job until the attempt returns. Dropped with the drain (a caller's
/// timeout, or another worker's error ending it), even before the task first ran, it releases it.
struct Claim<S: RemoteStorage> {
    vol: Volume<S>,
    node: NodeId,
    settled: bool,
}

impl<S: RemoteStorage> Drop for Claim<S> {
    fn drop(&mut self) {
        // a settled job may already be claimed again, by someone else
        if !self.settled
            && let Err(e) = self.vol.inner.queue.release_claim(self.node)
        {
            tracing::warn!(
                "could not release the upload claim of node {}: {e}",
                self.node
            );
        }
    }
}

mod bundle;
mod direct;
#[cfg(test)]
mod direct_tests;
mod dirty;
#[cfg(test)]
mod future_sizes;
mod import;
mod offline;
mod preview;
mod reuse;
pub(crate) use preview::PREVIEW_DIR;
mod spill;
mod stall;
mod sync;
mod sync_gate;
mod sync_merge;
mod trash;
mod upload_progress;
pub use direct::{
    DIRECT_KEEP, DIRECT_MIN_BYTES, DIRECT_PARTS, DIRECT_STALL_LIMIT, DirectState, DirectTransfer,
    DirectWait,
};
pub use sync::{Applied, SyncChange, SyncContent, SyncPart, SyncRecord};

use crate::stream::PartHashes;
use dirty::{Backoff, Fetched, Step};
pub use import::{ImportOptions, ImportReport};
pub use trash::TrashEntry;
pub use upload_progress::{
    SentPack, UnlistedFiles, UploadFileProgress, UploadFileState, UploadWindow,
};

struct PartRec {
    idx: u32,
    offset: u64,
    len: u64,
    hash: [u8; 32],
    remote: RemoteRef,
    block_size: u64,
    /// Concatenated blake3 hashes of the stored blocks, 32 bytes per block.
    block_hashes: Vec<u8>,
    /// Node the blocks were sealed under (differs from the row's node for a copied part).
    node: NodeId,
    /// Bytes encryption adds to each stored block (0 = plaintext). `block_size` is plaintext.
    overhead: u64,
    /// Version the blocks were sealed under (differs from `version` for a reused part).
    seal: u64,
    /// Where the part starts in the remote document: not 0 for a member of a bundle.
    ref_offset: u64,
}

#[derive(Clone)]
struct PendingUploadAttempt {
    upload_id: UploadId,
    publication_id: UploadId,
    version: u64,
    idx: u32,
    offset: u64,
    len: u64,
    block_size: u64,
    overhead: u64,
    dispatched: bool,
}

impl PartRec {
    fn copy(&self) -> PartRec {
        PartRec {
            idx: self.idx,
            offset: self.offset,
            len: self.len,
            hash: self.hash,
            remote: self.remote.clone(),
            block_size: self.block_size,
            block_hashes: self.block_hashes.clone(),
            node: self.node,
            overhead: self.overhead,
            seal: self.seal,
            ref_offset: self.ref_offset,
        }
    }

    fn nblocks(&self) -> u64 {
        self.len.div_ceil(self.block_size)
    }

    fn block_len(&self, k: u64) -> u64 {
        self.block_size.min(self.len - k * self.block_size)
    }

    /// Size of a full block as stored remotely.
    fn stored_block_size(&self) -> u64 {
        self.block_size + self.overhead
    }

    fn remote_len(&self) -> u64 {
        self.len + self.nblocks() * self.overhead
    }
}

fn part_row(r: &Row) -> rusqlite::Result<PartRec> {
    Ok(PartRec {
        ref_offset: r.get::<_, i64>(11)? as u64,
        idx: r.get(0)?,
        offset: r.get::<_, i64>(1)? as u64,
        len: r.get::<_, i64>(2)? as u64,
        hash: r.get(3)?,
        remote: RemoteRef(r.get(4)?),
        block_size: r.get::<_, i64>(5)? as u64,
        block_hashes: r.get(6)?,
        overhead: r.get::<_, i64>(8)? as u64,
        node: r.get::<_, i64>(9)? as u64,
        seal: r.get::<_, i64>(10)? as u64,
    })
}

/// Parts of `node`@`version` in `state` that overlap `[from, to)`.
fn parts_in(
    c: &Connection,
    node: NodeId,
    version: u64,
    state: &str,
    from: u64,
    to: u64,
) -> Result<Vec<PartRec>> {
    let mut st = c.prepare(
        "SELECT idx, offset, len, hash, remote_ref, block_size, block_hashes, version, overhead,
                CASE WHEN seal_node < 0 THEN node ELSE seal_node END,
                CASE WHEN seal_version < 0 THEN version ELSE seal_version END, ref_offset FROM parts
         WHERE node = ?1 AND version = ?2 AND state = ?3 AND offset < ?5 AND offset + len > ?4 ORDER BY idx",
    )?;
    let rows = st.query_map(
        (
            node as i64,
            version as i64,
            state,
            from as i64,
            to.min(i64::MAX as u64) as i64,
        ),
        part_row,
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Most blocks fetched by one remote request.
pub(crate) const MAX_RUN_BLOCKS: u64 = 16;

/// Plain bytes of one downloaded run of blocks of a published file version.
struct RecentRun {
    node: NodeId,
    version: u64,
    /// File offset of `data[0]`.
    start: u64,
    data: Vec<u8>,
}

/// How many downloaded runs are kept in memory (each is at most `MAX_RUN_BLOCKS` blocks).
const RECENT_RUNS: usize = 4;

/// How long nothing new has to be asked of the drive for a copy to count as over.
const COPY_QUIET: Duration = Duration::from_secs(10);

/// Times are tokio's, so tests can move them.
#[derive(Default)]
struct Arrivals {
    last: Option<tokio::time::Instant>,
    refuse_until: Option<tokio::time::Instant>,
}

struct OpenHandle {
    node: NodeId,
    /// Changed content it has not flushed.
    wrote: bool,
    /// Flushed what it wrote while the file is only in RAM: `wrote` stays set, as that data is
    /// not durable yet, but it may be sent.
    flushed: bool,
    /// Created the file (or is saving over lost content): until it is done, an empty file is
    /// not known to be meant as empty.
    creating: bool,
}

struct Inner<S> {
    /// [`VolumeConfig::part_size`], which can change while the volume is open.
    part_size: AtomicU64,
    /// Largest part uploaded from RAM; a part size a person chose raises or lowers it.
    memory_part_cap: AtomicU64,
    /// The part size each file being uploaded started with: a new setting is for later files.
    pinned_parts: Mutex<HashMap<NodeId, u64>>,
    /// The RAM buffer asked for. The cache's cap stays at least one pinned part above zero.
    staging_wanted: AtomicU64,
    db: Db,
    catalog: Catalog,
    cache: Cache,
    write_buffer_stats: Arc<WriteBufferStats>,
    queue: Queue,
    storage: Arc<S>,
    cfg: VolumeConfig,
    cipher: Option<Arc<BlockCipher>>,
    /// Publications with a put in flight (an import, a spill part). Their journal rows are not
    /// orphans, whatever the file's current publication has become (F13).
    live: Live,
    handles: Mutex<HashMap<u64, OpenHandle>>,
    next_handle: AtomicU64,
    guards: Mutex<HashMap<NodeId, Arc<Mutex<NodeState>>>>,
    /// Marked files whose last download failed: see `offline.rs`.
    offline_retry: Mutex<HashMap<NodeId, offline::Retry>>,
    /// Set while the disk has no room for marked data: holds back the whole queue.
    offline_full: Mutex<Option<offline::Full>>,
    /// Serializes one RAM-backed write operation while its chunks wait for buffer room.
    write_locks: Mutex<HashMap<NodeId, Arc<tokio::sync::Mutex<()>>>>,
    /// Held while a node's parts are being uploaded (by the uploader or by a spilling writer).
    upload_locks: Mutex<HashMap<NodeId, Arc<tokio::sync::Mutex<()>>>>,
    /// Direct upload (see `direct.rs`).
    direct: direct::DirectCopies,
    /// Parts a waiting writer sent out and that go on without it (see `spill.rs`).
    spill_windows: Mutex<HashMap<NodeId, Arc<spill::SpillWindow>>>,
    /// The parts writers left on the network (see [`Volume::stop_part_uploads`]).
    spill_tasks: Mutex<JoinSet<()>>,
    /// Cancelled when the node is deleted or replaced, so an upload of its parts that is in
    /// flight stops at once instead of finishing a part nobody wants.
    node_cancels: Mutex<HashMap<NodeId, Arc<CancellationToken>>>,
    /// Cancelled when the node's upload is paused: parts small enough to resend stop at once.
    node_pauses: Mutex<HashMap<NodeId, Arc<CancellationToken>>>,
    /// Parts over [`PAUSE_CANCEL_LIMIT`] on the wire, per node: a pause lets them finish.
    finishing_parts: Mutex<HashMap<NodeId, usize>>,
    /// Parts being sent: `(node, len, remote len, what the reader has handed over)`.
    sending: Mutex<HashMap<UploadId, SendingPart>>,
    /// Remote reads and deletes.
    remote: Semaphore,
    /// Number of concurrent remote part calls, kept separate so small parts can fill lanes.
    upload_slots: Semaphore,
    /// Bytes of remote part uploads in flight, apart from `remote`.
    upload_bytes: UploadBytes,
    /// Largest file that is packed with others into one document; 0 = never.
    bundle_limit: AtomicU64,
    /// See [`Volume::set_bundle_wait`].
    bundle_wait_ms: AtomicU64,
    /// Longest a bundle goes on reading more files before what it has is sent.
    bundle_gather_ms: AtomicU64,
    /// What Windows is copying in right now, for "Cancel all".
    arrivals: Mutex<Arrivals>,
    /// Woken when a file is paused: a bundle on its way holding it is stopped.
    paused: tokio::sync::Notify,
    /// One bundle is gathered or settled at a time.
    bundling: tokio::sync::Mutex<()>,
    /// One permit for each bundle being gathered or sent, which bounds their memory; all of
    /// them are taken by what must see no bundle on its way.
    bundle_slots: Semaphore,
    /// Bundles on their way: their journal rows are not for settling yet.
    live_bundles: Mutex<HashSet<UploadId>>,
    /// Serializes complete sync-log passes across clones of this volume.
    sync_lock: tokio::sync::Mutex<()>,
    /// Shared documents whose bytes did not match on download: left alone until restart.
    damaged_documents: Mutex<HashSet<String>>,
    /// Remote parts held for reuse or deletion (see `reuse.rs`).
    claims: Arc<Mutex<reuse::Claims>>,
    /// What the remote said about the messages of copies; held while it is asked.
    copy_checks: tokio::sync::Mutex<bundle::CopyChecks>,
    copy_queue: bundle::CopyQueue,
    /// Files the gatherer found to be new content while grouping was off.
    not_copies: Mutex<HashSet<NodeId>>,
    /// Maximum part writers this backend's chunk window can feed at once.
    max_upload_parts: usize,
    /// See [`Volume::set_write_blocked`].
    write_blocked: AtomicBool,
    /// Part streams currently inside the remote backend call.
    active_upload_parts: AtomicU64,
    /// Bytes every upload moved to or from the remote, see [`stall`].
    moved: AtomicU64,
    verify_uploads: AtomicBool,
    /// See [`Volume::set_upload_check_off_file`].
    check_off_file: OnceLock<std::path::PathBuf>,
    /// See [`Volume::set_trash_hidden_file`].
    trash_hidden_file: OnceLock<std::path::PathBuf>,
    /// Files deleted since the agent last asked, for one summary log line.
    deleted_files: AtomicU64,
    /// Microseconds spent deleting those files, and cleanups that had something to flush.
    delete_micros: AtomicU64,
    cleanup_flushes: AtomicU64,
    /// The last few downloaded runs of verified plain bytes, so small sequential reads of a file
    /// the cache cannot hold (it is bigger than the cache limit) do not download the same block
    /// again for every read.
    previews: preview::Previews,
    recent_runs: Mutex<Vec<RecentRun>>,
    /// Last journal row looked at by `reconcile_pending_attempts`; the next batch starts
    /// after it, so rows whose lookup keeps failing cannot starve the ones behind them.
    reconcile_cursor: AtomicI64,
    /// Highest journal row when the current sweep began; a sweep ends once it passes this,
    /// so rows added meanwhile cannot postpone revisiting the oldest ones.
    reconcile_sweep_end: AtomicI64,
    /// Cancelled by [`Volume::quiesce`] and never reset.
    quiesce: CancellationToken,
    /// Test-only callback run at named points (see [`Volume::hook`]).
    #[cfg(test)]
    hook: Mutex<Option<Hook>>,
}

impl<S> Drop for Inner<S> {
    fn drop(&mut self) {
        let _ = self.cache.flush_counters();
    }
}

/// Count of puts in flight per publication (see [`Inner::live`]).
type Live = Arc<Mutex<HashMap<UploadId, u32>>>;

/// Marks a file as half written while this lives: an upload may send its parts, but does not
/// publish them. Dropping it makes a publication put off meanwhile due at once.
struct PartialWrite<S> {
    vol: Volume<S>,
    id: NodeId,
    guard: Arc<Mutex<NodeState>>,
    /// Released after `drop` cleared the mark, so it is never another writer's.
    _writer: tokio::sync::OwnedMutexGuard<()>,
}

impl<S> Drop for PartialWrite<S> {
    fn drop(&mut self) {
        let mut st = lock(&self.guard);
        st.partial_write = false;
        if std::mem::take(&mut st.publish_deferred)
            && let Err(e) = self.vol.inner.queue.run_now(self.id)
        {
            // the job is still queued and runs when its delay ends
            tracing::warn!("could not hurry a deferred upload: {e}");
        }
    }
}

/// Hashes what is read through it.
struct Hashed<R> {
    inner: R,
    hash: Box<blake3::Hasher>,
}

impl<R: tokio::io::AsyncRead + Unpin> Hashed<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            hash: Box::default(),
        }
    }

    /// Read to the end, so the hash covers everything and the source finished its own.
    async fn drain(&mut self) -> std::result::Result<(), StorageError> {
        tokio::io::copy(self, &mut tokio::io::sink())
            .await
            .map_err(|e| StorageError::transient(e.to_string()))?;
        Ok(())
    }
}

impl<R: tokio::io::AsyncRead + Unpin> tokio::io::AsyncRead for Hashed<R> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let poll = std::pin::Pin::new(&mut self.inner).poll_read(cx, buf);
        if let std::task::Poll::Ready(Ok(())) = poll {
            self.hash.update(&buf.filled()[before..]);
        }
        poll
    }
}

struct ActiveUploadPart<'a>(&'a AtomicU64);

impl ActiveUploadPart<'_> {
    fn new(counter: &AtomicU64) -> ActiveUploadPart<'_> {
        counter.fetch_add(1, Ordering::Relaxed);
        ActiveUploadPart(counter)
    }
}

impl Drop for ActiveUploadPart<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Keeps a publication live while one of its puts is in flight. Dropping it, also when the
/// future that holds it is cancelled, releases the publication again.
struct SendingPart {
    node: NodeId,
    len: u64,
    remote_len: u64,
    hashes: Arc<Mutex<PartHashes>>,
}

struct SendingGuard<'a> {
    sending: &'a Mutex<HashMap<UploadId, SendingPart>>,
    id: UploadId,
}

impl Drop for SendingGuard<'_> {
    fn drop(&mut self) {
        lock(self.sending).remove(&self.id);
    }
}

struct FinishingPart<'a> {
    parts: &'a Mutex<HashMap<NodeId, usize>>,
    id: NodeId,
}

impl Drop for FinishingPart<'_> {
    fn drop(&mut self) {
        let mut parts = lock(self.parts);
        if let Some(count) = parts.get_mut(&self.id) {
            *count -= 1;
            if *count == 0 {
                parts.remove(&self.id);
            }
        }
    }
}

struct LiveHold {
    live: Live,
    id: UploadId,
}

impl LiveHold {
    fn new(live: &Live, id: UploadId) -> Self {
        *lock(live).entry(id).or_default() += 1;
        Self {
            live: live.clone(),
            id,
        }
    }
}

impl Drop for LiveHold {
    fn drop(&mut self) {
        let mut live = lock(&self.live);
        if let Some(n) = live.get_mut(&self.id) {
            *n -= 1;
            if *n == 0 {
                live.remove(&self.id);
            }
        }
    }
}

/// Return the root-level directory identity and current name for a node, if it lives below one.
/// Storage adapters can route a subtree by stable identity while retaining a name fallback for
/// routing records written before identity-based routes were introduced.
fn upload_namespace(catalog: &Catalog, node: &Node) -> Result<Option<String>> {
    let mut current = node.clone();
    loop {
        let Some(parent_id) = current.parent else {
            return Ok(None);
        };
        if parent_id == ROOT_ID {
            return Ok(Some(format!("node:{}|{}", current.id, current.name)));
        }
        current = catalog.get(parent_id)?;
    }
}

#[cfg(test)]
type Hook = Arc<dyn Fn(&'static str) + Send + Sync>;

pub struct Volume<S> {
    inner: Arc<Inner<S>>,
}

impl<S> Clone for Volume<S> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Bytes of the parts on the network at once.
pub(super) struct UploadBytes {
    permits: Semaphore,
    capacity: AtomicU32,
}

impl UploadBytes {
    fn new(capacity: usize) -> Self {
        // 32-bit targets allow fewer permits than a u32 counts.
        let capacity = capacity.min(Semaphore::MAX_PERMITS);
        let capacity = u32::try_from(capacity).unwrap_or(u32::MAX).max(1);
        Self {
            permits: Semaphore::new(capacity as usize),
            capacity: AtomicU32::new(capacity),
        }
    }

    /// Makes room for larger parts; it never shrinks, parts in flight keep their permits.
    fn grow(&self, capacity: usize) {
        let capacity = u32::try_from(capacity).unwrap_or(u32::MAX);
        let old = self.capacity.fetch_max(capacity, Ordering::SeqCst);
        self.permits
            .add_permits(capacity.saturating_sub(old) as usize);
    }

    /// A part larger than the whole budget takes all of it and so goes alone: a dispatched part
    /// keeps its journaled size, whatever part size the volume was reopened with.
    fn weight(&self, remote_len: u64) -> u32 {
        remote_len.clamp(1, u64::from(self.capacity.load(Ordering::SeqCst))) as u32
    }
}

/// Queued files large enough to fill a part's chunk window that upload at the same time.
const LARGE_UPLOAD_JOBS: usize = 2;
/// How often a running upload pass looks for newly queued files while it has free slots.
const QUEUE_POLL: Duration = Duration::from_millis(100);

async fn upload_permits<'a>(
    slots: &'a Semaphore,
    bytes: &'a UploadBytes,
    remote_len: u64,
    cancel: &CancellationToken,
) -> Result<Option<(SemaphorePermit<'a>, SemaphorePermit<'a>)>> {
    let slot = tokio::select! {
        biased;
        () = cancel.cancelled() => return Ok(None),
        permit = slots.acquire() => permit.map_err(|_| CoreError::Cancelled)?,
    };
    let byte_permit = tokio::select! {
        biased;
        () = cancel.cancelled() => return Ok(None),
        permit = bytes.permits.acquire_many(bytes.weight(remote_len)) => {
            permit.map_err(|_| CoreError::Cancelled)?
        }
    };
    Ok(Some((slot, byte_permit)))
}

fn ensure_running(stop: &CancellationToken) -> Result<()> {
    if stop.is_cancelled() {
        Err(CoreError::Cancelled)
    } else {
        Ok(())
    }
}

/// Run `operation`, which watches `stop`, and cancel `stop` once `token` is. The operation is not
/// dropped: it unwinds by itself, so no claim or reservation is left behind.
fn stoppable<T>(
    token: &CancellationToken,
    stop: &CancellationToken,
    operation: impl Future<Output = Result<T>>,
) -> impl Future<Output = Result<T>> {
    // boxed before the async block: an `async fn` would hold it twice, as argument and as local
    let mut operation = Box::pin(operation);
    async move {
        tokio::select! {
            biased;
            () = token.cancelled() => {
                stop.cancel();
                operation.await
            }
            result = &mut operation => result,
        }
    }
}

impl<S: RemoteStorage> Volume<S> {
    /// Open (or create) a volume in `root`, recovering interrupted uploads.
    pub fn open(root: &Path, storage: Arc<S>, cfg: VolumeConfig) -> Result<Self> {
        Self::open_with(root, storage, cfg, None)
    }

    /// Like [`Volume::open`], encrypting every uploaded block with `key` (XChaCha20-Poly1305).
    /// Parts uploaded earlier in plaintext stay readable; encrypted ones need this key.
    /// Without a key, reading an encrypted part fails with `KeyUnavailable`.
    pub fn open_encrypted(
        root: &Path,
        storage: Arc<S>,
        cfg: VolumeConfig,
        key: &MasterKey,
    ) -> Result<Self> {
        Self::open_with(root, storage, cfg, Some(Arc::new(BlockCipher::new(key))))
    }

    fn open_with(
        root: &Path,
        storage: Arc<S>,
        mut cfg: VolumeConfig,
        cipher: Option<Arc<BlockCipher>>,
    ) -> Result<Self> {
        cfg.part_size = cfg.part_size.max(1);
        cfg.block_size = cfg.block_size.max(1);
        if cfg.memory_staging {
            cfg.staging_limit = Some(
                cfg.staging_limit
                    .unwrap_or(DEFAULT_MEMORY_STAGING_BYTES)
                    .min(MAX_MEMORY_STAGING_BYTES),
            );
        }
        std::fs::create_dir_all(root)?;
        let db = Db::open(&root.join("catalog.db"))?;
        let write_buffer_stats = Arc::new(WriteBufferStats::default());
        let cache_dir = cfg.cache_dir.clone().unwrap_or_else(|| root.join("cache"));
        let previews = preview::Previews::open(
            cache_dir.join(PREVIEW_DIR),
            cfg.preview_limit,
            cfg.free_space
                .clone()
                .filter(|_| cfg.disk_free_reserve_percent > 0)
                .map(|space| (cfg.disk_free_reserve_percent, space)),
        )?;
        let mut cache = Cache::open(db.clone(), cache_dir, cfg.cache_limit)?
            .with_read_cache(cfg.read_cache && !cfg.direct_mode);
        if let Some(limit) = cfg.staging_limit {
            cache = cache.with_staging_limit(limit);
        }
        if let Some(space) = &cfg.free_space {
            cache = cache.with_disk_reserve(cfg.disk_free_reserve_percent, space.clone());
        }
        cache = if cfg.memory_staging {
            cache.with_memory_staging(write_buffer_stats.clone(), cfg.ram_budget.clone())
        } else {
            cache.with_direct_staging(write_buffer_stats.clone())
        };
        if let Some(sparse) = &cfg.sparse {
            cache = cache.with_sparse_files(sparse.clone());
        }
        cache.upgrade_legacy_dirty(cfg.block_size)?;
        // first: a direct copy left half way goes whole, it is not a file that lost its bytes
        direct::recover(&db)?;
        cache.recover_volatile_entries()?;
        let queue = Queue::new(db.clone(), cfg.queue);
        // Every dirty cache entry must have a job (a crash may have hit between the two steps).
        db.tx(|c| {
            let now = now_ms();
            c.execute(
                "INSERT OR IGNORE INTO upload_jobs(node, state, updated_at, upload_id, paused)
                 SELECT node, 'staged', ?1, randomblob(16),
                     COALESCE((SELECT value FROM meta WHERE key = 'uploads_paused'), 0)
                 FROM cache_entries WHERE dirty = 1",
                [now],
            )?;
            c.execute(
                "UPDATE upload_jobs SET state = 'staged', attempts = 0, next_attempt_at = 0, updated_at = ?1,
                     pack = NULL
                 WHERE state = 'remote_confirmed' AND node IN (SELECT node FROM cache_entries WHERE dirty = 1)",
                [now],
            )?;
            Ok(())
        })?;
        let boot = cfg.boot_id.clone();
        let rebooted = db.tx(|c| {
            let prev: Option<String> = c
                .query_row(
                    "SELECT value FROM meta_text WHERE key = 'boot_id'",
                    [],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(now) = &boot {
                c.execute(
                    "INSERT INTO meta_text(key, value) VALUES ('boot_id', ?1)
                     ON CONFLICT(key) DO UPDATE SET value = ?1",
                    [now],
                )?;
            }
            Ok(matches!((&prev, &boot), (Some(p), Some(n)) if !crate::boot::same_boot(p, n)))
        })?;
        queue.recover(rebooted)?;
        // parts staged for a publication nobody is working on any more (an import that was
        // interrupted) are garbage
        db.tx(|c| {
            let at = next_retention_timestamp_tx(c)?;
            c.execute(
                "UPDATE parts SET state = 'obsolete', obsolete_at = ?1 WHERE state = 'staged'
                   AND node NOT IN (SELECT node FROM cache_entries WHERE dirty = 1)",
                [at],
            )?;
            Ok(())
        })?;
        let max_remote_concurrency = cfg.max_remote_concurrency.max(1);
        let max_upload_parts = max_remote_concurrency.min(
            storage
                .max_upload_chunk_window()
                .max(1)
                .div_ceil(storage.upload_chunks_per_part().max(1)),
        );
        let (overhead, storage_block_size) = if cipher.is_some() {
            (
                BLOCK_OVERHEAD,
                cfg.block_size.saturating_sub(BLOCK_OVERHEAD).max(1),
            )
        } else {
            (0, cfg.block_size)
        };
        let max_remote_part = storage.max_part_size();
        let fit = match max_remote_part / (storage_block_size + overhead) {
            0 => max_remote_part.saturating_sub(overhead).max(1),
            blocks if overhead > 0 => blocks * storage_block_size,
            _ => max_remote_part,
        };
        let max_plain_part = cfg.part_size.min(fit).max(1);
        let max_upload_part_bytes = max_plain_part.saturating_add(
            max_plain_part
                .div_ceil(storage_block_size)
                .saturating_mul(overhead),
        );
        let max_upload_bytes = max_upload_part_bytes
            .saturating_mul(max_upload_parts as u64)
            .clamp(1, u64::from(u32::MAX)) as usize;
        let staging_wanted = AtomicU64::new(cache.staging_limit());
        let volume = Self {
            inner: Arc::new(Inner {
                pinned_parts: Mutex::default(),
                staging_wanted,
                catalog: Catalog::new(db.clone()),
                db,
                cache,
                write_buffer_stats,
                queue,
                storage,
                remote: Semaphore::new(max_remote_concurrency),
                upload_slots: Semaphore::new(max_remote_concurrency),
                upload_bytes: UploadBytes::new(max_upload_bytes),
                part_size: AtomicU64::new(cfg.part_size),
                memory_part_cap: AtomicU64::new(spill::MEMORY_STAGING_PART_CAP),
                bundle_limit: AtomicU64::new(0),
                bundle_wait_ms: AtomicU64::new(0),
                bundle_gather_ms: AtomicU64::new(5000),
                arrivals: Mutex::default(),
                paused: tokio::sync::Notify::new(),
                bundling: tokio::sync::Mutex::default(),
                bundle_slots: Semaphore::new(max_upload_parts),
                live_bundles: Mutex::default(),
                sync_lock: tokio::sync::Mutex::default(),
                damaged_documents: Mutex::default(),
                offline_retry: Mutex::default(),
                offline_full: Mutex::default(),
                claims: Arc::default(),
                copy_checks: Default::default(),
                copy_queue: Default::default(),
                not_copies: Mutex::default(),
                max_upload_parts,
                write_blocked: AtomicBool::new(false),
                active_upload_parts: AtomicU64::new(0),
                moved: AtomicU64::new(0),
                verify_uploads: AtomicBool::new(false),
                check_off_file: OnceLock::new(),
                trash_hidden_file: OnceLock::new(),
                deleted_files: AtomicU64::new(0),
                delete_micros: AtomicU64::new(0),
                cleanup_flushes: AtomicU64::new(0),
                previews,
                recent_runs: Mutex::default(),
                cfg,
                cipher,
                handles: Mutex::default(),
                next_handle: AtomicU64::new(1),
                guards: Mutex::default(),
                write_locks: Mutex::default(),
                upload_locks: Mutex::default(),
                direct: Default::default(),
                spill_windows: Mutex::default(),
                spill_tasks: Mutex::default(),
                node_cancels: Mutex::default(),
                node_pauses: Mutex::default(),
                finishing_parts: Mutex::default(),
                sending: Mutex::default(),
                reconcile_cursor: AtomicI64::new(0),
                reconcile_sweep_end: AtomicI64::new(0),
                quiesce: CancellationToken::new(),
                live: Arc::default(),
                #[cfg(test)]
                hook: Mutex::default(),
            }),
        };
        volume.drop_dead_imports()?;
        Ok(volume)
    }

    /// Test-only: run `f` every time the volume passes a named point.
    #[cfg(test)]
    fn set_hook(&self, f: impl Fn(&'static str) + Send + Sync + 'static) {
        *lock(&self.inner.hook) = Some(Arc::new(f));
    }

    /// A named point where unit tests can pause the volume or simulate a crash (a panic).
    /// Compiled to nothing outside tests.
    fn hook(&self, _point: &'static str) {
        #[cfg(test)]
        {
            // released before the call: other threads may pass hook points meanwhile
            let f = lock(&self.inner.hook).clone();
            if let Some(f) = f {
                f(_point);
            }
        }
    }

    // ----- namespace -----

    /// Read every part back before it counts as uploaded. Costs a download of everything sent.
    pub fn set_verify_uploads(&self, on: bool) {
        self.inner.verify_uploads.store(on, Ordering::SeqCst);
    }

    /// While a file exists at `path`, uploads are not read back. Looked at before every check,
    /// so switching applies to a volume already in use. Only the first path given counts.
    pub fn set_upload_check_off_file(&self, path: std::path::PathBuf) {
        let _ = self.inner.check_off_file.set(path);
    }

    fn verifying(&self) -> bool {
        self.inner.verify_uploads.load(Ordering::SeqCst)
            && !self.inner.check_off_file.get().is_some_and(|p| p.is_file())
    }

    /// Refuse (or accept again) every change to files and folders. Reads and uploads of what is
    /// already queued are not affected.
    pub fn set_write_blocked(&self, blocked: bool) {
        self.inner.write_blocked.store(blocked, Ordering::SeqCst);
    }

    /// `Err(ReadOnly)` while changes are refused ([`Volume::set_write_blocked`]).
    pub fn require_writable(&self) -> Result<()> {
        if self.inner.write_blocked.load(Ordering::SeqCst) {
            return Err(CoreError::ReadOnly);
        }
        Ok(())
    }

    pub fn mkdir(&self, path: &str) -> Result<Node> {
        self.require_writable()?;
        let (parent, name) = self.inner.catalog.resolve_parent(&VPath::parse(path)?)?;
        self.mkdir_under(&parent, &name)
    }

    /// [`Volume::mkdir`] for callers that keep node ids instead of paths.
    pub fn mkdir_in(&self, parent: NodeId, name: &str) -> Result<Node> {
        self.require_writable()?;
        self.mkdir_under(&self.dir_id(parent)?, name)
    }

    fn mkdir_under(&self, parent: &Node, name: &str) -> Result<Node> {
        if self.inner.catalog.in_remote_view(parent)? {
            return Err(CoreError::InvalidMove(
                "cannot create a child in a read-only directory",
            ));
        }
        self.inner.catalog.mkdir(parent.id, name)
    }

    fn dir_id(&self, id: NodeId) -> Result<Node> {
        let node = self.inner.catalog.get(id)?;
        if node.kind != NodeKind::Dir {
            return Err(CoreError::NotADirectory);
        }
        Ok(node)
    }

    /// [`Volume::mkdir`] for a folder that every PC sharing the drive makes on its own: the same
    /// `uid` makes sync see one folder. `None` if the uid was already used, even by a folder
    /// since deleted.
    pub fn mkdir_with_uid(&self, path: &str, uid: &str) -> Result<Option<Node>> {
        self.require_writable()?;
        let (parent, name) = self.inner.catalog.resolve_parent(&VPath::parse(path)?)?;
        if self.inner.catalog.in_remote_view(&parent)? {
            return Err(CoreError::InvalidMove(
                "cannot create a child in a read-only directory",
            ));
        }
        self.inner.catalog.mkdir_with_uid(parent.id, &name, uid)
    }

    /// Reconcile a read-only tree whose files already exist in remote storage. This only updates
    /// catalog metadata; file contents are fetched through `RemoteStorage::get_range` when read.
    pub fn replace_readonly_remote_tree(
        &self,
        root: &str,
        directories: &[String],
        files: &[RemoteViewFile],
    ) -> Result<()> {
        self.inner
            .catalog
            .replace_readonly_remote_tree(root, directories, files)
    }

    /// See [`Catalog::replace_readonly_remote_view`].
    pub fn replace_readonly_remote_view(
        &self,
        folder: NodeId,
        child: &str,
        directories: &[String],
        files: &[RemoteViewFile],
    ) -> Result<String> {
        self.inner
            .catalog
            .replace_readonly_remote_view(folder, child, directories, files)
    }

    /// See [`Catalog::remote_view_refs`].
    pub fn remote_view_refs(&self) -> Result<Vec<RemoteRef>> {
        self.inner.catalog.remote_view_refs()
    }

    /// Remove a read-only remote tree from the catalog without deleting any remote documents.
    /// Is this node part of a read-only remote view (an imported chat)?
    pub fn is_remote_view(&self, node: &Node) -> Result<bool> {
        self.inner.catalog.in_remote_view(node)
    }

    pub fn remove_readonly_remote_tree(&self, root: &str) -> Result<()> {
        self.inner.catalog.remove_readonly_remote_tree(root)
    }

    pub fn remove_readonly_remote_child(&self, parent: NodeId, name: &str) -> Result<()> {
        self.inner
            .catalog
            .remove_readonly_remote_child(parent, name)
    }

    pub fn list(&self, path: &str) -> Result<Vec<Node>> {
        self.inner.catalog.list(self.resolve(path)?.id)
    }

    pub fn stat(&self, path: &str) -> Result<Node> {
        self.resolve(path)
    }

    /// See [`Catalog::uid`].
    pub fn uid(&self, id: NodeId) -> Result<String> {
        self.inner.catalog.uid(id)
    }

    pub fn by_uid(&self, uid: &str) -> Result<Node> {
        self.inner.catalog.by_uid(uid)
    }

    /// Whether `id` has no content to read yet: it is still being written or imported, or what
    /// it was to hold was lost before it was ever published.
    pub fn is_incomplete(&self, id: NodeId) -> Result<bool> {
        self.inner.catalog.is_incomplete(id)
    }

    /// Attributes by node id, for callers that keep ids instead of paths.
    pub fn stat_id(&self, id: NodeId) -> Result<Node> {
        self.inner.catalog.get(id)
    }

    /// Children of a directory by node id.
    pub fn list_id(&self, id: NodeId) -> Result<Vec<Node>> {
        self.inner.catalog.list(id)
    }

    /// The node id behind an open handle (file or directory).
    pub fn node_id(&self, h: Handle) -> Result<NodeId> {
        self.node_of(h)
    }

    /// Open a directory. The handle follows the directory when it is renamed or moved.
    pub fn open_dir(&self, path: &str) -> Result<Handle> {
        let node = self.resolve(path)?;
        if node.kind != NodeKind::Dir {
            return Err(CoreError::NotADirectory);
        }
        Ok(self.new_handle(node.id))
    }

    /// The child `name` of the directory behind `h`, without listing the others.
    pub fn lookup_handle(&self, h: Handle, name: &str) -> Result<Node> {
        self.inner.catalog.lookup(self.node_of(h)?, name)
    }

    /// Children of the directory behind `h`.
    pub fn list_handle(&self, h: Handle) -> Result<Vec<Node>> {
        self.inner.catalog.list(self.node_of(h)?)
    }

    /// Set the creation, modification and access times (ms since the Unix epoch) of the file
    /// or directory behind `h`; `None` leaves one alone. They are stored in the catalog and
    /// survive snapshots. Writing to the file later still bumps its modification time.
    pub fn set_times(
        &self,
        h: Handle,
        created: Option<i64>,
        modified: Option<i64>,
        accessed: Option<i64>,
    ) -> Result<()> {
        self.require_writable()?;
        let id = self.node_of(h)?;
        self.ensure_not_remote_view(&self.inner.catalog.get(id)?)?;
        self.inner
            .catalog
            .set_times(id, created, modified, accessed)
    }

    /// Store the read-only attribute (enforcement is up to the caller).
    pub fn set_readonly(&self, h: Handle, readonly: bool) -> Result<()> {
        self.require_writable()?;
        let id = self.node_of(h)?;
        if !readonly
            && self
                .inner
                .catalog
                .in_remote_view(&self.inner.catalog.get(id)?)?
        {
            return Err(CoreError::InvalidMove(
                "a remote view cannot be made writable",
            ));
        }
        self.inner.catalog.set_readonly(id, readonly)
    }

    pub fn fstat(&self, h: Handle) -> Result<Node> {
        self.inner.catalog.get(self.node_of(h)?)
    }

    /// Move/rename. A RAM-staged source is persisted before it replaces an existing file, so a
    /// local persistence failure leaves the old destination untouched.
    pub fn rename(&self, from: &str, to: &str, replace: bool) -> Result<Node> {
        self.require_writable()?;
        let node = self.resolve(from)?;
        let (parent, name) = self.inner.catalog.resolve_parent(&VPath::parse(to)?)?;
        self.move_node(node, &parent, &name, replace)
    }

    /// [`Volume::rename`] by node id: move `id` under the folder `new_parent` as `new_name`.
    pub fn rename_id(
        &self,
        id: NodeId,
        new_parent: NodeId,
        new_name: &str,
        replace: bool,
    ) -> Result<Node> {
        self.require_writable()?;
        let node = self.inner.catalog.get(id)?;
        self.move_node(node, &self.dir_id(new_parent)?, new_name, replace)
    }

    fn move_node(&self, node: Node, parent: &Node, name: &str, replace: bool) -> Result<Node> {
        if self.inner.catalog.in_remote_view(&node)? || self.inner.catalog.in_remote_view(parent)? {
            return Err(CoreError::InvalidMove(
                "a read-only remote view cannot be changed",
            ));
        }
        let replacing_file = if replace && node.kind == NodeKind::File {
            match self.inner.catalog.lookup(parent.id, name) {
                Ok(target) => {
                    target.id != node.id && target.kind == NodeKind::File && !target.readonly
                }
                Err(CoreError::NotFound) => false,
                Err(error) => return Err(error),
            }
        } else {
            false
        };
        // a copy still arriving under that name is cancelled: there is no file to replace yet
        let replacing_file = replacing_file
            && !self.direct_cancel_node(self.inner.catalog.lookup(parent.id, name)?.id);
        let (moved, replaced) = if replacing_file {
            // A RAM-only source cannot replace a published file: the catalog would then name bytes
            // that a crash discards, and nothing is staged on disk in RAM mode. The replacement
            // waits until the source has been uploaded. The check and the catalog change run under
            // the node lock, the one writers take, so no write can make the source RAM-only between.
            let guard = self.guard(node.id);
            let _lock = lock(&guard);
            let ram_only = self
                .inner
                .cache
                .entry(node.id)?
                .is_some_and(|entry| entry.dirty && entry.volatile);
            if ram_only {
                return Err(CoreError::AlreadyExists);
            }
            self.inner
                .catalog
                .rename_replacing(node.id, parent.id, name, replace)?
        } else {
            self.inner
                .catalog
                .rename_replacing(node.id, parent.id, name, replace)?
        };
        if let Some(old) = replaced {
            self.forget(old)?;
        }
        Ok(moved)
    }

    /// Delete a file or an empty directory (logical tombstone).
    pub fn delete(&self, path: &str) -> Result<()> {
        self.require_writable()?;
        let node = self.resolve(path)?;
        self.delete_node(node.id, node, None)
    }

    /// [`Volume::delete`] by node id.
    pub fn delete_id(&self, id: NodeId) -> Result<()> {
        self.require_writable()?;
        let node = self.inner.catalog.get(id)?;
        self.delete_node(id, node, None)
    }

    /// [`Volume::delete_id`] for a walk down the folder `top`: deletes `id` only while it is still
    /// in `parent` and inside `top`, and is `NotFound` once somebody moved it away.
    pub fn delete_within(&self, id: NodeId, parent: NodeId, top: NodeId) -> Result<()> {
        self.require_writable()?;
        let node = self.inner.catalog.get(id)?;
        self.delete_node(id, node, Some((parent, top)))
    }

    fn delete_node(&self, id: NodeId, node: Node, within: Option<(NodeId, NodeId)>) -> Result<()> {
        let started = Instant::now();
        self.ensure_not_remote_view(&node)?;
        // a copy under way is cancelled, not deleted: nothing of it goes to the trash
        if self.direct_cancel_node(node.id) {
            return Ok(());
        }
        let guard = self.guard(node.id);
        let mut st = lock(&guard);
        // one commit for the rows; the local copy goes only once it is in, or a failed commit
        // would keep the file listed with its content gone
        let trashed = self.inner.db.tx(|tx| {
            // moved to the trash: its rows and local copy stay
            if Catalog::trash_tx(tx, id, within)? {
                return Ok(true);
            }
            match within {
                Some((parent, top)) => crate::catalog::delete_within(tx, id, parent, top)?,
                None => crate::catalog::delete(tx, id)?,
            }
            Cache::forget_tx(tx, id)?;
            Ok(false)
        })?;
        // reported below: a local copy that cannot be removed does not bring the file back
        let removed = (!trashed).then(|| self.inner.cache.discard_file(id));
        if node.kind == NodeKind::File {
            self.inner.deleted_files.fetch_add(1, Ordering::Relaxed);
            let micros = started.elapsed().as_micros().max(1) as u64;
            self.inner
                .delete_micros
                .fetch_add(micros, Ordering::Relaxed);
        }
        let Some(removed) = removed else {
            return Ok(());
        };
        st.bump_all();
        self.cancel_node(node.id);
        removed
    }

    /// Files deleted since the previous call.
    pub fn take_deleted_files(&self) -> u64 {
        self.inner.deleted_files.swap(0, Ordering::Relaxed)
    }

    fn forget(&self, id: NodeId) -> Result<()> {
        let guard = self.guard(id);
        let mut st = lock(&guard);
        st.bump_all();
        let removed = self.inner.cache.remove(id);
        self.cancel_node(id);
        removed
    }

    /// The token cancelled when this node is deleted or replaced.
    fn node_cancel(&self, id: NodeId) -> Arc<CancellationToken> {
        let mut map = lock(&self.inner.node_cancels);
        if map.len() > 4096 {
            map.retain(|_, t| Arc::strong_count(t) > 1);
        }
        map.entry(id).or_default().clone()
    }

    /// Stop every upload of this node that is in flight (it was deleted or replaced).
    fn cancel_node(&self, id: NodeId) {
        self.unpin_part_size(id);
        if let Some(token) = lock(&self.inner.node_cancels).remove(&id) {
            token.cancel();
        }
    }

    fn pause_node(&self, id: NodeId) {
        if let Some(token) = lock(&self.inner.node_pauses).remove(&id) {
            token.cancel();
        }
    }

    /// Call right before sending a part of `len` bytes, then check that the upload is not paused.
    /// The token stops the send on a pause; a large part gets one nobody cancels and is counted
    /// while the guard lives.
    /// Call before the attempt is journalled, so progress never takes the part for sent whole.
    fn track_sending(&self, upload_id: UploadId, part: SendingPart) -> SendingGuard<'_> {
        lock(&self.inner.sending).insert(upload_id, part);
        SendingGuard {
            sending: &self.inner.sending,
            id: upload_id,
        }
    }

    /// Bytes of the node's parts on the wire that have not been handed to the upload yet.
    fn unsent_bytes(&self, node: NodeId) -> u64 {
        lock(&self.inner.sending)
            .values()
            .filter(|part| part.node == node)
            .map(|part| {
                let read = lock(&part.hashes).read.min(part.remote_len);
                let sent =
                    u128::from(part.len) * u128::from(read) / u128::from(part.remote_len.max(1));
                part.len - sent as u64
            })
            .sum()
    }

    fn pause_gate(
        &self,
        id: NodeId,
        len: u64,
    ) -> (Arc<CancellationToken>, Option<FinishingPart<'_>>) {
        if len <= PAUSE_CANCEL_LIMIT {
            let token = lock(&self.inner.node_pauses).entry(id).or_default().clone();
            return (token, None);
        }
        *lock(&self.inner.finishing_parts).entry(id).or_default() += 1;
        let guard = FinishingPart {
            parts: &self.inner.finishing_parts,
            id,
        };
        (Arc::default(), Some(guard))
    }

    // ----- handles -----

    /// Create a new empty file and open it.
    pub fn create(&self, path: &str) -> Result<Handle> {
        self.require_writable()?;
        let (parent, name) = self.inner.catalog.resolve_parent(&VPath::parse(path)?)?;
        self.create_under(&parent, &name)
    }

    /// [`Volume::create`] for callers that keep node ids instead of paths.
    pub fn create_in(&self, parent: NodeId, name: &str) -> Result<Handle> {
        self.require_writable()?;
        self.create_under(&self.inner.catalog.get(parent)?, name)
    }

    fn create_under(&self, parent: &Node, name: &str) -> Result<Handle> {
        if self.inner.catalog.in_remote_view(parent)? {
            return Err(CoreError::InvalidMove(
                "cannot create a child in a read-only directory",
            ));
        }
        let node = self.inner.catalog.create_incomplete(parent.id, name)?;
        let h = self.new_handle(node.id);
        if let Some(open) = lock(&self.inner.handles).get_mut(&h.0) {
            open.creating = true;
        }
        Ok(h)
    }

    pub fn open_file(&self, path: &str) -> Result<Handle> {
        self.open_node(self.resolve(path)?)
    }

    /// [`Volume::open_file`] by node id: the id still names the file after a rename or move.
    pub fn open_id(&self, id: NodeId) -> Result<Handle> {
        self.open_node(self.inner.catalog.get(id)?)
    }

    fn open_node(&self, node: Node) -> Result<Handle> {
        if node.kind == NodeKind::Dir {
            return Err(CoreError::IsADirectory);
        }
        Ok(self.new_handle(node.id))
    }

    /// Release the handle and queue the file's pending data for upload. Like `CloseHandle`
    /// this does NOT fsync (that is what [`Volume::flush`] is for), so it costs no disk flush:
    /// the uploader fsyncs the cache file before it reads it, and until then the data is
    /// marked unsynced, so recovery after a power loss never trusts it blindly.
    /// The handle is released even when queueing fails (the error is still returned).
    pub fn close(&self, h: Handle) -> Result<()> {
        self.direct_release(h, true);
        let finished = self.finish_writes(h);
        let id = lock(&self.inner.handles)
            .remove(&h.0)
            .ok_or(CoreError::BadHandle)?
            .node;
        finished.and(self.queue_closed(id))
    }

    /// Is a handle other than `but` in the middle of changing this file?
    fn being_written(&self, id: NodeId, but: Option<Handle>) -> bool {
        lock(&self.inner.handles)
            .iter()
            .any(|(&h, open)| open.node == id && open.wrote && but.is_none_or(|b| b.0 != h))
    }

    /// A queued job whose file a handle is now rewriting is not to be sent: it goes back to
    /// `staged`, and that writer's close or flush queues it again. Call with the node guard held.
    fn held_for_writer(&self, id: NodeId) -> Result<bool> {
        let mut busy = lock(&self.inner.handles)
            .values()
            .any(|open| open.node == id && open.wrote && !open.flushed);
        // a lost cache file is not held back: the upload has to report the damage
        if busy && self.inner.cache.entry(id)?.is_some_and(|e| !e.volatile) {
            let read = self.inner.cache.open_read(id);
            busy = !matches!(read, Err(CoreError::Integrity(_)));
        }
        if busy {
            self.inner.queue.unclaim(id)?;
        }
        Ok(busy)
    }

    fn queue_closed(&self, id: NodeId) -> Result<()> {
        // no write can begin between this check and the promotion
        let guard = self.guard(id);
        let _lock = lock(&guard);
        if self.direct_live(id).is_some() {
            return Ok(()); // its own task sends it, never the queue
        }
        if self.being_written(id, None) {
            return Ok(()); // its writer queues it when done
        }
        self.hook("close.checked");
        match self.inner.catalog.get(id) {
            Ok(n) if n.kind == NodeKind::File => match self.inner.cache.entry(id) {
                Ok(Some(entry)) if entry.dirty => self.inner.queue.promote(id),
                Ok(_) => Ok(()),
                Err(e) => Err(e),
            },
            Ok(_) | Err(CoreError::NotFound) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Release a handle the application never closed (a forced unmount). If it changed the file,
    /// the content may be half copied: it stays here as `unverified` until the user decides.
    pub fn abandon(&self, h: Handle) -> Result<()> {
        self.direct_release(h, false);
        let OpenHandle {
            node: id, wrote, ..
        } = lock(&self.inner.handles)
            .remove(&h.0)
            .ok_or(CoreError::BadHandle)?;
        if wrote {
            let guard = self.guard(id);
            let mut st = lock(&guard);
            if self.inner.cache.open_write(id)? {
                st.bump_all(); // an upload of it in flight must not publish
                return self.inner.queue.mark_unverified(id);
            }
        }
        self.queue_closed(id)
    }

    /// The application closed or flushed this handle: what it wrote so far is what it meant to.
    pub fn finish_writes(&self, h: Handle) -> Result<()> {
        let guard = self.guard(self.node_of(h)?);
        let st = lock(&guard);
        self.finish_writes_locked(h, &st)
    }

    /// The steps that change bytes mark their handle under the node guard, so none can start
    /// between the "is anyone writing?" check and the clear.
    fn finish_writes_locked(&self, h: Handle, _node: &NodeState) -> Result<()> {
        let (id, wrote, creating) = {
            let mut handles = lock(&self.inner.handles);
            let open = handles.get_mut(&h.0).ok_or(CoreError::BadHandle)?;
            let wrote = std::mem::take(&mut open.wrote);
            let creating = std::mem::take(&mut open.creating);
            (open.node, wrote, creating)
        };
        let finished = (|| {
            if creating {
                self.content_complete(id)?;
            }
            if wrote && !self.being_written(id, None) {
                self.hook("finish.open_write_checked");
                self.inner.cache.clear_open_write(id)?;
            }
            Ok(())
        })();
        // what could not be recorded is still owed: the next flush or close tries again
        if finished.is_err()
            && let Some(open) = lock(&self.inner.handles).get_mut(&h.0)
        {
            open.wrote |= wrote;
            open.creating |= creating;
        }
        finished
    }

    /// The content a new file was waiting for is all there.
    fn content_complete(&self, id: NodeId) -> Result<()> {
        self.inner.db.tx(|c| {
            c.execute(
                "UPDATE nodes SET content_lost = 0 WHERE id = ?1 AND content_lost IN (2, 3, 4)",
                [id as i64],
            )?;
            Ok(())
        })
    }

    fn mark_handle_wrote(&self, h: Handle) {
        if let Some(entry) = lock(&self.inner.handles).get_mut(&h.0) {
            entry.wrote = true;
            entry.flushed = false;
        }
    }

    /// Make the file's staged data durable locally (one cache fsync and one durable commit)
    /// and queue it for upload. Does not wait for the remote: see [`Volume::stats`].
    /// Make the file's content durable locally. RAM-only data cannot be made durable that way: it
    /// is queued for upload, and the call fails rather than report a durable flush (F01).
    pub fn flush(&self, h: Handle) -> Result<()> {
        let id = self.node_of(h)?;
        if self.inner.catalog.get(id)?.kind == NodeKind::Dir {
            return Ok(());
        }
        if let Some(entry) = self.inner.cache.entry(id)?.filter(|e| e.dirty) {
            let guard = self.guard(id);
            // another handle's unfinished changes must not go out with this flush: asked under
            // the guard at each promotion, as one may begin at any time before
            if entry.volatile {
                let _lock = lock(&guard);
                if !self.being_written(id, Some(h)) && self.direct_live(id).is_none() {
                    self.inner.queue.promote(id)?;
                }
                if let Some(open) = lock(&self.inner.handles).get_mut(&h.0) {
                    open.flushed = true;
                }
                return Err(std::io::Error::other(
                    "the data is only in RAM: it is not durable until it is uploaded",
                )
                .into());
            }
            let epoch = lock(&guard).epoch;
            self.inner.cache.fsync(id)?;
            self.hook("flush.fsynced");
            // data written while we were fsyncing is not covered: leave its flag alone
            let mut st = lock(&guard);
            let held = self.being_written(id, Some(h));
            if st.epoch == epoch {
                if held {
                    self.inner.cache.mark_synced(id)?;
                } else {
                    self.inner.queue.promote_synced(id)?;
                }
                st.unsynced = false;
                self.finish_writes_locked(h, &st)?;
            } else if !held {
                self.inner.queue.promote(id)?;
            }
        }
        Ok(())
    }

    /// The last user handle of a file is closing: make what it changed durable and complete.
    pub fn settle_writes(&self, h: Handle) -> Result<()> {
        if self.direct_release(h, true) {
            return Ok(()); // the copy did not make it: nothing of it is left
        }
        let owes = lock(&self.inner.handles)
            .get(&h.0)
            .map(|open| open.wrote || open.creating)
            .ok_or(CoreError::BadHandle)?;
        // a handle that only read has nothing to make durable: its close still queues the file
        if !owes {
            return Ok(());
        }
        self.inner.cleanup_flushes.fetch_add(1, Ordering::Relaxed);
        let flushed = self.flush(h);
        // RAM-only data cannot be flushed, but the application is done with it all the same
        self.finish_writes(h).and(flushed)
    }

    /// Time spent deleting files and cleanups that flushed, since the previous call.
    pub fn take_delete_costs(&self) -> (Duration, u64) {
        (
            Duration::from_micros(self.inner.delete_micros.swap(0, Ordering::Relaxed)),
            self.inner.cleanup_flushes.swap(0, Ordering::Relaxed),
        )
    }

    /// How many disk flushes the volume has issued (for latency guards and diagnostics).
    pub fn sync_counters(&self) -> SyncCounters {
        SyncCounters {
            durable_commits: self.inner.db.durable_commits(),
            file_fsyncs: self.inner.cache.fsync_count(),
        }
    }

    /// Current and peak bytes held in the bounded RAM write queue.
    pub fn memory_staging_stats(&self) -> (u64, u64) {
        self.inner.cache.memory_staging_stats()
    }

    /// Update the RAM staging cap of a mounted memory-staging volume. Existing dirty data remains
    /// in place when the new cap is lower; writers honor the new cap for later reservations.
    pub fn set_staging_limit(&self, limit: u64) {
        if self.inner.cfg.memory_staging {
            self.inner
                .staging_wanted
                .store(limit.min(MAX_MEMORY_STAGING_BYTES), Ordering::Relaxed);
            self.apply_staging_limit(&lock(&self.inner.pinned_parts));
        }
    }

    /// Catalog transactions committed since the volume was opened.
    pub fn catalog_commits(&self) -> u64 {
        self.inner.db.commits()
    }

    /// Current and peak app-managed write buffers (RAM staging plus active upload blocks).
    pub fn write_buffer_stats(&self) -> (u64, u64) {
        self.inner.write_buffer_stats.snapshot()
    }

    /// Snapshot and clear the upload preparation and backpressure timers.
    pub fn take_upload_work_timings(&self) -> UploadWorkTimings {
        let (
            source_read,
            source_wait,
            buffer_wait,
            hash_encrypt,
            permit_wait_total,
            permit_wait_count,
            permit_wait_max,
        ) = self.inner.write_buffer_stats.take_work_timing_nanos();
        UploadWorkTimings {
            source_read: Duration::from_nanos(source_read),
            source_wait: Duration::from_nanos(source_wait),
            buffer_wait: Duration::from_nanos(buffer_wait),
            hash_encrypt: Duration::from_nanos(hash_encrypt),
            permit_wait_total: Duration::from_nanos(permit_wait_total),
            permit_wait_count,
            permit_wait_max: Duration::from_nanos(permit_wait_max),
        }
    }

    /// Persist pending writes before a normal unmount or shutdown. RAM-only writes are copied
    /// to disk; disk-backed writes since their last fsync are synced in place. Each file is
    /// persisted under its node guard: a write still running cannot change it halfway.
    pub fn persist_pending_writes_to_disk(&self) -> Result<u64> {
        let cache = &self.inner.cache;
        let mut spilled = 0;
        for id in cache.volatile_dirty_nodes()? {
            let guard = self.guard(id);
            let _st = lock(&guard);
            spilled += cache.spill_volatile_entry_to_disk(id)?;
        }
        for id in cache.unsynced_dirty_nodes()? {
            let guard = self.guard(id);
            let _st = lock(&guard);
            cache.sync_unsynced_dirty_file(id)?;
        }
        Ok(spilled)
    }

    /// Quiesce the volume before it is unmounted. From now on reads, writes and truncates fail
    /// with [`CoreError::Cancelled`], and a reader or writer waiting for the remote or for room
    /// stops waiting and fails the same way. Nothing is dropped: data not yet uploaded stays
    /// queued, and [`Volume::flush`], [`Volume::close`] and [`Volume::persist_pending_writes_to_disk`]
    /// keep working, so the caller can persist RAM before it cancels the shared storage. Uploads
    /// already on the network are not stopped here (see [`Volume::stop_part_uploads`]). Calling
    /// it again has no further effect.
    pub fn quiesce(&self) {
        self.interrupt_direct_copies();
        self.inner.quiesce.cancel();
    }

    /// Before dirty bytes are written: durably record that the file now has data newer than
    /// its last fsync (once per flush cycle, so the cost is one commit per flush).
    fn note_unsynced(&self, id: NodeId, st: &mut NodeState) -> Result<()> {
        // Shutdown persistence may clear the durable marker without touching this in-memory hint.
        self.inner.cache.mark_unsynced(id)?;
        st.unsynced = true;
        Ok(())
    }

    /// Read `len` bytes at `offset`. Once the volume is quiesced this fails with `Cancelled`, also
    /// while the read waits for the remote (see [`Volume::quiesce`]).
    pub async fn read(&self, h: Handle, offset: u64, len: usize) -> Result<Vec<u8>> {
        tokio::select! {
            biased;
            () = self.inner.quiesce.cancelled() => Err(CoreError::Cancelled),
            r = self.read_at(h, offset, len) => r,
        }
    }

    async fn read_at(&self, h: Handle, offset: u64, len: usize) -> Result<Vec<u8>> {
        let id = self.node_of(h)?;
        let (node, len, remote_view) = {
            let guard = self.guard(id);
            let _st = lock(&guard);
            let node = self.file(id)?;
            if offset >= node.size || len == 0 {
                return Ok(Vec::new());
            }
            let len = len.min((node.size - offset).min(usize::MAX as u64) as usize);
            // Only read-only nodes can be remote views: writable files skip the lookup.
            let remote_view = match node.readonly {
                true => self.inner.catalog.remote_view_file(id)?,
                false => None,
            };
            if remote_view.is_none() && self.inner.cache.entry(id)?.is_some_and(|e| e.dirty) {
                drop(_st);
                return self.read_dirty(id, offset, len).await;
            }
            (node, len, remote_view)
        };
        if let Some(remote) = remote_view {
            return self.read_remote_view(&node, &remote, offset, len).await;
        }
        self.read_published(id, &node, offset, len).await
    }

    /// A file that lives in another chat, read in blocks through the read cache like the
    /// drive's own files (a disabled cache stores nothing).
    async fn read_remote_view(
        &self,
        node: &Node,
        remote: &RemoteRef,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>> {
        let (id, version, grain) = (node.id, node.version, self.inner.cfg.block_size);
        let end = offset + len as u64;
        let block_end = |k: u64| node.size.min((k + 1) * grain);
        let mut out = Vec::with_capacity(len);
        let mut k = offset / grain;
        let last = (end - 1) / grain;
        while k <= last {
            let start = k * grain;
            let (from, to) = (offset.max(start), end.min(block_end(k)));
            if let Some(d) = self.read_cached(id, version, (start, block_end(k)), from, to)? {
                out.extend_from_slice(&d);
                k += 1;
                continue;
            }
            // what a disabled or full cache did not keep is still in the last runs fetched
            if let Some(d) = self.recent_run_bytes(id, version, from, to) {
                out.extend_from_slice(&d);
                k += 1;
                continue;
            }
            let mut k1 = k;
            while k1 < last
                && k1 - k + 1 < MAX_RUN_BLOCKS
                && !self.inner.cache.has_block(id, version, (k1 + 1) * grain)?
            {
                k1 += 1;
            }
            let want = block_end(k1) - start;
            let data = {
                let _permit = self
                    .inner
                    .remote
                    .acquire()
                    .await
                    .map_err(|_| CoreError::Cancelled)?;
                Box::pin(self.inner.storage.get_range(remote, start, want)).await?
            };
            if data.len() as u64 != want {
                return Err(CoreError::Integrity(format!(
                    "short read from remote view file {}",
                    node.name
                )));
            }
            self.remember_run(id, version, start, &data);
            let to = end.min(block_end(k1));
            out.extend_from_slice(&data[(from - start) as usize..(to - start) as usize]);
            for (j, block) in (k..).zip(data.chunks(grain as usize)) {
                let guard = self.guard(id);
                let _st = lock(&guard);
                if matches!(self.inner.catalog.get(id), Ok(n) if n.version == version) {
                    self.inner
                        .cache
                        .put_clean_block(id, version, j * grain, block)?;
                }
            }
            k = k1 + 1;
        }
        Ok(out)
    }

    /// Like [`Volume::read`]; cancelling `token` abandons the download with `Cancelled`.
    pub async fn read_cancellable(
        &self,
        h: Handle,
        offset: u64,
        len: usize,
        token: &CancellationToken,
    ) -> Result<Vec<u8>> {
        tokio::select! {
            biased;
            () = token.cancelled() => Err(CoreError::Cancelled),
            r = self.read(h, offset, len) => r,
        }
    }

    /// Whether what a read of `h` downloads stays in the cache: not so for a dirty file or a
    /// remote view, where fetching ahead would only download the same bytes twice.
    pub fn read_fills_cache(&self, h: Handle) -> Result<bool> {
        let id = self.node_of(h)?;
        let guard = self.guard(id);
        let _st = lock(&guard);
        let node = self.file(id)?;
        if node.readonly && self.inner.catalog.remote_view_file(id)?.is_some() {
            return Ok(false);
        }
        Ok(!self.inner.cache.entry(id)?.is_some_and(|e| e.dirty))
    }

    pub async fn write(&self, h: Handle, offset: u64, data: &[u8]) -> Result<()> {
        let stop = &self.inner.quiesce;
        let mut partial = None;
        let result = self
            .write_until(h, offset, data, stop, &mut 0, &mut partial)
            .await;
        self.hook("write.ended");
        result
    }

    /// Like [`Volume::write`]; cancelling `token` ends this write with `Cancelled`, leaving other
    /// operations alone. A write already applied in part (a RAM-backed one waiting for room) is
    /// not published as it stands: the file is held as `unverified`, with the accepted bytes
    /// kept, until [`Volume::resolve_unverified`] decides.
    pub async fn write_cancellable(
        &self,
        h: Handle,
        offset: u64,
        data: &[u8],
        token: &CancellationToken,
    ) -> Result<()> {
        let stop = self.inner.quiesce.child_token();
        // resolved first: the handle may be closed while the write waits
        let id = self.node_of(h);
        let mut applied = 0;
        // outlives the write itself, so nothing is published before the file is held
        let mut partial = None;
        let write = self.write_until(h, offset, data, &stop, &mut applied, &mut partial);
        let result = stoppable(token, &stop, write).await;
        if token.is_cancelled() && result.is_err() {
            // a direct copy given up is gone whole
            if self.direct_cancel_node(*id.as_ref().map_err(|_| CoreError::Cancelled)?) {
                return Err(CoreError::Cancelled);
            }
            if applied > 0 {
                self.hold_partial_write(id?)?;
            }
            return Err(CoreError::Cancelled);
        }
        result
    }

    /// Keep a half applied write from being published once it is no longer under way. The new
    /// epoch stops an upload that is already running before it publishes. With nothing dirty,
    /// there is nothing to hold.
    fn hold_partial_write(&self, id: NodeId) -> Result<()> {
        let guard = self.guard(id);
        let mut st = lock(&guard);
        if !self.inner.cache.entry(id)?.is_some_and(|e| e.dirty) {
            return Ok(());
        }
        st.bump_all();
        self.inner.cache.mark_write_pending(id)?;
        self.inner.queue.mark_unverified(id)
    }

    /// [`Volume::write`] until `stop`; `applied` counts the bytes the file has taken. A write
    /// split in chunks leaves its mark in `partial`, which the caller drops once it is done.
    async fn write_until(
        &self,
        h: Handle,
        offset: u64,
        data: &[u8],
        stop: &CancellationToken,
        applied: &mut usize,
        partial: &mut Option<PartialWrite<S>>,
    ) -> Result<()> {
        self.require_writable()?;
        ensure_running(stop)?;
        let id = self.node_of(h)?;
        offset
            .checked_add(data.len() as u64)
            .filter(|end| *end <= MAX_FILE_SIZE)
            .ok_or(CoreError::TooLarge)?;
        if data.is_empty() {
            self.ensure_not_remote_view(&self.file(id)?)?;
            return Ok(()); // nothing to change: no download, no dirty data
        }
        let direct = self.direct_write(id, offset, data.len() as u64)?;
        let result = self
            .write_chunks(h, id, offset, data, stop, applied, partial, direct.clone())
            .await;
        match (result, direct) {
            (Err(error), Some(copy)) => Err(self.direct_write_failed(&copy, error)),
            (result, _) => result,
        }
    }

    /// The rest of [`Volume::write_until`], for the direct copy `direct` when it is one.
    #[allow(clippy::too_many_arguments)]
    async fn write_chunks(
        &self,
        h: Handle,
        id: NodeId,
        offset: u64,
        data: &[u8],
        stop: &CancellationToken,
        applied: &mut usize,
        partial: &mut Option<PartialWrite<S>>,
        mut direct: Option<Arc<direct::DirectCopy>>,
    ) -> Result<()> {
        // a direct copy lives in RAM on any drive; its writes are not serialised, as one waiting
        // for a part slot must not hold up the write that completes an earlier part
        let ram = self.inner.cfg.memory_staging;
        // a split write hands this to `partial`, which outlives this call
        let mut writer = if ram && direct.is_none() {
            Some(self.lock_writer(id, stop).await?)
        } else {
            None
        };
        let mut wait = Backoff::new(self.inner.cfg.stall_timeout, stop.clone());
        let mut waiting_logged = false;
        let part_size = self.file_geometry(id).2.max(1);
        while *applied < data.len() {
            let written = *applied;
            ensure_running(stop)?;
            wait.reset();
            let write_offset = offset + written as u64;
            let chunk_len = if ram || direct.is_some() {
                let in_part = write_offset % part_size;
                ((part_size - in_part).min((data.len() - written) as u64)) as usize
            } else {
                data.len() - written
            };
            let chunk_end = write_offset + chunk_len as u64;
            // only RAM staging splits a write, and only the first chunk still has the lock
            if written + chunk_len < data.len()
                && let Some(_writer) = writer.take()
            {
                let guard = self.guard(id);
                lock(&guard).partial_write = true;
                *partial = Some(PartialWrite {
                    vol: self.clone(),
                    id,
                    guard,
                    _writer,
                });
            }
            let chunk = &data[written..written + chunk_len];
            if let Some(copy) = &direct
                && !self
                    .direct_slot(copy, write_offset / part_size, stop)
                    .await?
            {
                direct = None;
            }
            loop {
                ensure_running(stop)?;
                self.hook("write.step");
                match self.write_step(h, id, write_offset, chunk_end, chunk)? {
                    Step::Done => break,
                    Step::Fetch {
                        blocks,
                        epoch,
                        keep,
                    } => match self.fetch_blocks_until(id, &blocks, epoch, stop).await? {
                        Fetched::Done => {}
                        Fetched::Stale => tokio::task::yield_now().await,
                        Fetched::NoRoom { refusal } => {
                            if self.inner.cfg.memory_staging && !waiting_logged {
                                tracing::info!("writer waiting for RAM buffer room");
                                waiting_logged = true;
                            }
                            let started = Instant::now();
                            let result = self
                                .make_write_room(id, &mut wait, &keep, refusal, stop, &direct)
                                .await;
                            self.inner
                                .write_buffer_stats
                                .add_buffer_wait(started.elapsed());
                            result?;
                        }
                    },
                    Step::NeedSpace { keep, refusal } => {
                        if self.inner.cfg.memory_staging && !waiting_logged {
                            tracing::info!("writer waiting for RAM buffer room");
                            waiting_logged = true;
                        }
                        let started = Instant::now();
                        let result = self
                            .make_write_room(id, &mut wait, &keep, refusal, stop, &direct)
                            .await;
                        self.inner
                            .write_buffer_stats
                            .add_buffer_wait(started.elapsed());
                        result?;
                    }
                }
            }
            if let Some(copy) = &direct {
                copy.applied(write_offset, chunk_end);
            }
            *applied += chunk_len;
        }
        Ok(())
    }

    /// [`Volume::make_room`], which a direct copy also stops waiting in once it has ended.
    async fn make_write_room(
        &self,
        id: NodeId,
        wait: &mut Backoff,
        keep: &[u64],
        refusal: dirty::Refusal,
        stop: &CancellationToken,
        direct: &Option<Arc<direct::DirectCopy>>,
    ) -> Result<()> {
        // pinned where it is: moved into the `select!` it would be held twice
        let room = std::pin::pin!(self.make_room(id, wait, keep, refusal, stop));
        let Some(copy) = direct else {
            return room.await;
        };
        if !copy.live() {
            copy.check()?;
            return room.await; // an ordinary file from here on
        }
        copy.waiting(true); // what others free counts as progress meanwhile
        let result = tokio::select! {
            biased;
            () = copy.stopped() => copy.check(),
            r = room => r,
        };
        copy.waiting(false);
        result
    }

    /// [`Volume::fetch_blocks`], which a writer stops waiting for once it is stopped: the
    /// remote read it waits for may never answer. Dropping it is safe, since each block becomes
    /// resident only after its bytes have arrived.
    async fn fetch_blocks_until(
        &self,
        id: NodeId,
        blocks: &[u64],
        epoch: u64,
        stop: &CancellationToken,
    ) -> Result<Fetched> {
        tokio::select! {
            biased;
            () = stop.cancelled() => Err(CoreError::Cancelled),
            fetched = self.fetch_blocks(id, blocks, epoch) => fetched,
        }
    }

    /// Set the file length (extending with zeros or discarding the tail).
    pub async fn truncate(&self, h: Handle, len: u64) -> Result<()> {
        self.require_writable()?;
        let id = self.node_of(h)?;
        // the step that changes the length marks the handle: a refused truncate must not
        self.truncate_node(id, len, false, &self.inner.quiesce, Some(h))
            .await
    }

    /// Like [`Volume::truncate`]; cancelling `token` ends it with `Cancelled` before the length
    /// changes, leaving other operations alone.
    pub async fn truncate_cancellable(
        &self,
        h: Handle,
        len: u64,
        token: &CancellationToken,
    ) -> Result<()> {
        self.require_writable()?;
        let id = self.node_of(h)?;
        if token.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        let stop = self.inner.quiesce.child_token();
        let truncate = self.truncate_node(id, len, false, &stop, Some(h));
        match stoppable(token, &stop, truncate).await {
            Err(_) if token.is_cancelled() => Err(CoreError::Cancelled),
            result => result,
        }
    }

    /// `by_import` is set only by the import that replaces the file, which may cut it while
    /// writers are refused (F15).
    async fn truncate_node(
        &self,
        id: NodeId,
        len: u64,
        by_import: bool,
        stop: &CancellationToken,
        h: Option<Handle>,
    ) -> Result<()> {
        ensure_running(stop)?;
        if len > MAX_FILE_SIZE {
            return Err(CoreError::TooLarge);
        }
        // a size other than the declared one: not written from start to end after all
        if !by_import && self.direct_live(id).is_some_and(|copy| !copy.declared(len)) {
            self.direct_leave(id, true)?;
        }
        let _writer = if !by_import && self.inner.cfg.memory_staging {
            Some(self.lock_writer(id, stop).await?)
        } else {
            None
        };
        let mut wait = Backoff::new(self.inner.cfg.stall_timeout, stop.clone());
        loop {
            ensure_running(stop)?;
            match self.truncate_step(id, len, by_import, h)? {
                // still under the writer lock
                Step::Done => return Ok(()),
                Step::Fetch {
                    blocks,
                    epoch,
                    keep,
                } => {
                    if let Fetched::NoRoom { refusal } =
                        self.fetch_blocks_until(id, &blocks, epoch, stop).await?
                    {
                        self.make_room(id, &mut wait, &keep, refusal, stop).await?;
                    }
                }
                Step::NeedSpace { keep, refusal } => {
                    self.make_room(id, &mut wait, &keep, refusal, stop).await?;
                }
            }
        }
    }

    /// Saving over a file whose content was lost, even as an empty file, is a new content, which
    /// closing `h` says is complete. Claimed in the transaction that sets the length (`None`: it
    /// already is that long): a truncate that fails or is cancelled never touches the marker, and
    /// an applied one is never reported as failed.
    /// Every handle that saves over it owes that completion (marker 3), so one that goes away
    /// takes nothing from the others; a file still being created (2) stays its creator's.
    /// `also` makes the other catalog changes of the new length in that same transaction.
    pub(super) fn commit_truncate(
        &self,
        id: NodeId,
        len: Option<u64>,
        h: Option<Handle>,
        also: impl FnOnce(&rusqlite::Connection) -> Result<()>,
    ) -> Result<()> {
        let claimed = self.inner.db.tx(|c| {
            also(c)?;
            if let Some(len) = len {
                crate::catalog::set_size_tx(c, id, len)?;
            }
            Ok(h.is_some()
                && c.execute(
                    "UPDATE nodes SET content_lost = 3 WHERE id = ?1 AND content_lost IN (1, 3)",
                    [id as i64],
                )? > 0)
        })?;
        if claimed
            && let Some(h) = h
            && let Some(open) = lock(&self.inner.handles).get_mut(&h.0)
        {
            open.creating = true;
        }
        Ok(())
    }

    // ----- internals: lookup helpers -----

    fn resolve(&self, path: &str) -> Result<Node> {
        self.inner.catalog.resolve(&VPath::parse(path)?)
    }

    fn new_handle(&self, id: NodeId) -> Handle {
        let h = self.inner.next_handle.fetch_add(1, Ordering::Relaxed);
        let open = OpenHandle {
            node: id,
            wrote: false,
            flushed: false,
            creating: false,
        };
        lock(&self.inner.handles).insert(h, open);
        Handle(h)
    }

    fn node_of(&self, h: Handle) -> Result<NodeId> {
        lock(&self.inner.handles)
            .get(&h.0)
            .map(|open| open.node)
            .ok_or(CoreError::BadHandle)
    }

    fn ensure_not_remote_view(&self, node: &Node) -> Result<()> {
        if self.inner.catalog.in_remote_view(node)? {
            return Err(CoreError::InvalidMove(
                "a read-only remote view cannot be changed",
            ));
        }
        Ok(())
    }

    fn file(&self, id: NodeId) -> Result<Node> {
        let node = self.inner.catalog.get(id)?;
        if node.kind == NodeKind::Dir {
            Err(CoreError::IsADirectory)
        } else {
            Ok(node)
        }
    }

    fn upload_lock(&self, id: NodeId) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = lock(&self.inner.upload_locks);
        if map.len() > 4096 {
            map.retain(|_, l| Arc::strong_count(l) > 1);
        }
        map.entry(id).or_default().clone()
    }

    fn write_lock(&self, id: NodeId) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = lock(&self.inner.write_locks);
        if map.len() > 4096 {
            map.retain(|_, l| Arc::strong_count(l) > 1);
        }
        map.entry(id).or_default().clone()
    }

    async fn lock_writer(
        &self,
        id: NodeId,
        stop: &CancellationToken,
    ) -> Result<tokio::sync::OwnedMutexGuard<()>> {
        let lock = self.write_lock(id);
        tokio::select! {
            biased;
            () = stop.cancelled() => Err(CoreError::Cancelled),
            guard = lock.lock_owned() => Ok(guard),
        }
    }

    fn guard(&self, id: NodeId) -> Arc<Mutex<NodeState>> {
        let mut map = lock(&self.inner.guards);
        if map.len() > 4096 {
            map.retain(|_, g| Arc::strong_count(g) > 1);
        }
        let grain = self.inner.cfg.block_size;
        map.entry(id)
            .or_insert_with(|| Arc::new(Mutex::new(NodeState::with_grain(grain))))
            .clone()
    }

    /// Last block of the run of uncached blocks starting at `k` (block `k` itself is uncached),
    /// bounded by `last` and `MAX_RUN_BLOCKS`.
    fn missing_run(&self, id: NodeId, version: u64, p: &PartRec, k: u64, last: u64) -> Result<u64> {
        let mut k1 = k;
        while k1 < last
            && k1 - k + 1 < MAX_RUN_BLOCKS
            && !self
                .inner
                .cache
                .has_block(id, version, p.offset + (k1 + 1) * p.block_size)?
            && !self.preview_has(p, k1 + 1)
        {
            k1 += 1;
        }
        Ok(k1)
    }

    /// Download blocks `k0..=k1` of a part in one request and verify each block's hash.
    async fn fetch_run(&self, p: &PartRec, k0: u64, k1: u64) -> Result<Vec<u8>> {
        if p.block_hashes.len() as u64 != p.nblocks() * 32 {
            return Err(CoreError::Integrity(format!(
                "part {} has no block hashes",
                p.idx
            )));
        }
        let sbs = p.stored_block_size();
        let start = k0 * sbs;
        let end = p.remote_len().min((k1 + 1) * sbs);
        let data = {
            let _permit = self
                .inner
                .remote
                .acquire()
                .await
                .map_err(|_| CoreError::Cancelled)?;
            // The backend's get and put futures are boxed: their size is the backend's own, and
            // every layer above would otherwise carry it.
            Box::pin(
                self.inner
                    .storage
                    .get_range(&p.remote, p.ref_offset + start, end - start),
            )
            .await?
        };
        if data.len() as u64 != end - start {
            return Err(CoreError::Integrity(format!(
                "short read from remote {:?}",
                p.remote
            )));
        }
        let mut plain = Vec::with_capacity((k1 - k0 + 1) as usize * p.block_size as usize);
        for k in k0..=k1 {
            let off = ((k - k0) * sbs) as usize;
            let blk = &data[off..][..(p.block_len(k) + p.overhead) as usize];
            // the hash covers the stored bytes, so tampering is caught before any decryption
            if blake3::hash(blk).as_bytes() != &p.block_hashes[k as usize * 32..][..32] {
                return Err(CoreError::Integrity(format!(
                    "block {k} of part {} (remote {:?}) failed verification",
                    p.idx, p.remote
                )));
            }
            if p.overhead == 0 {
                plain.extend_from_slice(blk);
            } else {
                let cipher = self
                    .inner
                    .cipher
                    .as_ref()
                    .ok_or(CoreError::KeyUnavailable)?;
                let meta = BlockMeta {
                    node: p.node,
                    version: p.seal,
                    part: p.idx,
                    block: k,
                };
                plain.extend_from_slice(&cipher.open(meta, blk)?);
            }
        }
        Ok(plain)
    }

    /// Cache a verified block unless the file changed meanwhile. `false` = not cached.
    fn cache_block(
        &self,
        id: NodeId,
        version: u64,
        p: &PartRec,
        k: u64,
        data: &[u8],
    ) -> Result<bool> {
        self.cache_block_at(id, version, p.offset + k * p.block_size, data)
    }

    /// Cache the block at `off`, unless the file has moved on from `version`.
    fn cache_block_at(&self, id: NodeId, version: u64, off: u64, data: &[u8]) -> Result<bool> {
        let guard = self.guard(id);
        let _st = lock(&guard);
        match self.inner.catalog.get(id) {
            Ok(n) if n.version == version => {
                self.inner.cache.put_clean_block(id, version, off, data)
            }
            _ => Ok(false),
        }
    }

    /// Bytes `[from, to)` of the cached block `[block.0, block.1)` of the published `version`,
    /// or `None` when that block is not (or no longer) cached. Checked and read under the node
    /// guard, so no write, truncate or refill of this node can replace the block in between;
    /// an eviction by another node cannot either (see [`Cache::open_clean_block`]).
    fn read_cached(
        &self,
        id: NodeId,
        version: u64,
        block: (u64, u64),
        from: u64,
        to: u64,
    ) -> Result<Option<Vec<u8>>> {
        let guard = self.guard(id);
        let _st = lock(&guard);
        let Some(file) = self
            .inner
            .cache
            .open_clean_block(id, version, block.0, block.1)?
        else {
            return Ok(None);
        };
        self.hook("read.cache_hit");
        let mut buf = vec![0; (to - from) as usize];
        crate::fsio::read_into_zero_filled(&file, &mut buf, from)?;
        Ok(Some(buf))
    }

    /// Bytes `[from, to)` of `version` if a recently downloaded run covers them.
    fn recent_run_bytes(&self, node: NodeId, version: u64, from: u64, to: u64) -> Option<Vec<u8>> {
        let runs = lock(&self.inner.recent_runs);
        runs.iter()
            .find(|r| {
                r.node == node
                    && r.version == version
                    && r.start <= from
                    && to <= r.start + r.data.len() as u64
            })
            .map(|r| r.data[(from - r.start) as usize..(to - r.start) as usize].to_vec())
    }

    fn remember_run(&self, node: NodeId, version: u64, start: u64, data: &[u8]) {
        let mut runs = lock(&self.inner.recent_runs);
        runs.retain(|r| !(r.node == node && r.version == version && r.start == start));
        if runs.len() >= RECENT_RUNS {
            runs.remove(0);
        }
        runs.push(RecentRun {
            node,
            version,
            start,
            data: data.to_vec(),
        });
    }

    /// Read from the published version, from cache when possible, else verified from remote.
    async fn read_published(
        &self,
        id: NodeId,
        node: &Node,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>> {
        let end = offset + len as u64;
        let parts = self
            .inner
            .db
            .with(|c| parts_in(c, id, node.version, "live", offset, end))?;
        let mut out = Vec::with_capacity(len);
        for p in parts {
            let (from, to) = (offset.max(p.offset), end.min(p.offset + p.len));
            let (b0, b1) = (
                (from - p.offset) / p.block_size,
                (to - 1 - p.offset) / p.block_size,
            );
            let mut k = b0;
            while k <= b1 {
                let bstart = p.offset + k * p.block_size;
                let (f, t) = (from.max(bstart), to.min(bstart + p.block_len(k)));
                let bend = bstart + p.block_len(k);
                if let Some(d) = self.read_cached(id, node.version, (bstart, bend), f, t)? {
                    out.extend_from_slice(&d);
                    k += 1;
                    continue;
                }
                if let Some(d) = self.recent_run_bytes(id, node.version, f, t) {
                    out.extend_from_slice(&d);
                    k += 1;
                    continue;
                }
                if let Some(d) = self.preview_hit(&p, k) {
                    out.extend_from_slice(&d[(f - bstart) as usize..(t - bstart) as usize]);
                    k += 1;
                    continue;
                }
                let k1 = self.missing_run(id, node.version, &p, k, b1)?;
                let data = self.fetch_run(&p, k, k1).await?;
                self.remember_run(id, node.version, p.offset + k * p.block_size, &data);
                for j in k..=k1 {
                    let blk = &data[((j - k) * p.block_size) as usize..][..p.block_len(j) as usize];
                    let jstart = p.offset + j * p.block_size;
                    let (f, t) = (from.max(jstart), to.min(jstart + blk.len() as u64));
                    out.extend_from_slice(&blk[(f - jstart) as usize..(t - jstart) as usize]);
                    self.cache_block(id, node.version, &p, j, blk)?;
                }
                k = k1 + 1;
            }
        }
        if out.len() != len {
            return Err(CoreError::Integrity(
                "published parts do not cover the file".into(),
            ));
        }
        Ok(out)
    }

    // ----- uploader -----

    /// Upload the next due job. `None` when nothing is due.
    pub async fn process_next(&self) -> Result<Option<UploadReport>> {
        self.process_next_cancellable(&CancellationToken::new())
            .await
    }

    /// Like [`Volume::process_next`], but stops between remote parts when `token` is cancelled.
    /// A started `put_part` is allowed to finish so its remote reference can be recorded before
    /// the job is requeued.
    pub async fn process_next_cancellable(
        &self,
        token: &CancellationToken,
    ) -> Result<Option<UploadReport>> {
        if token.is_cancelled() {
            return Ok(None);
        }
        let Some(node) = self.inner.queue.claim_next()? else {
            return Ok(None);
        };
        self.upload_claimed(node, token).await.map(Some)
    }

    /// Run the attempt of a job this caller has claimed, and record how it ended.
    async fn upload_claimed(
        &self,
        node: NodeId,
        token: &CancellationToken,
    ) -> Result<UploadReport> {
        let result = match self.unless_stalled(self.upload(node, token)).await {
            Some(result) => result,
            // cut: the journal entry of the part in flight stays, and the job is rescheduled
            None => Err(CoreError::Storage(StorageError::transient(
                "upload attempt exceeded its time budget without progress",
            ))),
        };
        match result {
            // A stopping drive cuts its own waits: that is not a failed try of the job.
            Err(CoreError::Storage(e)) if e.transient && token.is_cancelled() => {
                self.inner.queue.requeue(node)?;
                Ok(UploadReport {
                    node,
                    outcome: UploadOutcome::Cancelled,
                })
            }
            result => self.finish_attempt(node, result),
        }
    }

    /// Record how the attempt of a claimed job ended.
    fn finish_attempt(&self, node: NodeId, result: Result<UploadOutcome>) -> Result<UploadReport> {
        let outcome = match result {
            Ok(o) => o,
            Err(e) => {
                let failure = match e {
                    CoreError::Storage(s) => s,
                    // damaged or impossible local state does not heal by retrying
                    e @ (CoreError::Integrity(_) | CoreError::TooLarge) => {
                        StorageError::permanent(e.to_string())
                    }
                    other => StorageError::transient(other.to_string()),
                };
                match self.inner.queue.fail_attempt(node, &failure)? {
                    crate::queue::JobState::Queued => UploadOutcome::Retry,
                    _ => {
                        lock(&self.guard(node)).staged = false; // a later write must re-stage it
                        UploadOutcome::Failed
                    }
                }
            }
        };
        let _ = self.inner.cache.flush_counters();
        Ok(UploadReport { node, outcome })
    }

    /// Drain all due jobs with up to `workers` concurrent uploads.
    pub async fn run_uploads(&self, workers: usize) -> Result<Vec<UploadReport>> {
        self.run_uploads_cancellable(workers, &CancellationToken::new())
            .await
    }

    /// Like [`Volume::run_uploads`]; cancelling `token` stops claiming and requeues active jobs
    /// between remote parts after recording any part already in flight.
    pub async fn run_uploads_cancellable(
        &self,
        workers: usize,
        token: &CancellationToken,
    ) -> Result<Vec<UploadReport>> {
        let window_filling = self.window_filling();
        let mut set = JoinSet::new();
        let mut large = 0_usize;
        // Only one worker gathers small files: more would each claim one and wait for the lock.
        // It frees the permit before it sends, so the next document is gathered meanwhile.
        let gathering = Arc::new(Semaphore::new(1));
        let mut all = Vec::new();
        loop {
            // one waiting for a copy check sends nothing: it does not take a job's place
            let waiting = self.inner.copy_queue.waiting.load(Ordering::SeqCst);
            let jobs = workers.max(1) + waiting.min(bundle::MAX_COPY_WAITERS);
            while set.len() < jobs && !token.is_cancelled() {
                // nor does a large one waiting for its check keep other large files back
                // shortcut: originals refused all at once are then sent side by side, held
                // only by the upload slots; re-queue them if that shows up as flood waits.
                let checking = self.inner.copy_queue.large.load(Ordering::SeqCst);
                let max_size = if large.saturating_sub(checking) < LARGE_UPLOAD_JOBS {
                    u64::MAX
                } else {
                    window_filling
                };
                let above = if gathering.available_permits() == 0 {
                    Some(self.gather_limit())
                } else {
                    None
                };
                let Some((node, size)) = self.inner.queue.claim_next_between(above, max_size)?
                else {
                    break;
                };
                let is_large = size > window_filling;
                large += usize::from(is_large);
                // before any read that can fail, or the job stays claimed with no worker
                let claim = Claim {
                    vol: self.clone(),
                    node,
                    settled: false,
                };
                let is_bundle = self.bundles(node)?;
                let turn = is_bundle
                    .then(|| gathering.clone().try_acquire_owned().ok())
                    .flatten();
                let token = token.clone();
                set.spawn(async move {
                    // the whole guard: capturing only its fields would copy `settled`
                    let mut claim = claim;
                    let reports = if is_bundle {
                        // the grouper guards the job from here, on every exit
                        claim.settled = true;
                        claim.vol.upload_bundle(node, &token, turn).await
                    } else {
                        let report = claim.vol.upload_claimed(node, &token).await;
                        claim.settled = report.is_ok();
                        report.map(|r| vec![r])
                    };
                    (is_large, reports)
                });
            }
            if set.is_empty() {
                return Ok(all);
            }
            // Also wake without a finished job: files queued meanwhile take the free slots.
            tokio::select! {
                Some(done) = set.join_next() => {
                    let (was_large, reports) = done.map_err(|_| CoreError::Cancelled)?;
                    large -= usize::from(was_large);
                    all.extend(reports?);
                }
                _ = gathering.acquire(), if gathering.available_permits() == 0 => {}
                () = self.inner.copy_queue.started.notified() => {}
                () = tokio::time::sleep(QUEUE_POLL) => {}
            }
        }
    }

    /// A file larger than this fills the chunk window of a whole part: only a few go at once.
    /// A smaller one takes as many chunk slots as it has chunks, so many go side by side.
    fn window_filling(&self) -> u64 {
        match self.inner.storage.upload_chunks_per_part() {
            0 | 1 => u64::MAX,
            per_part => self
                .inner
                .storage
                .upload_chunk_size()
                .saturating_mul(per_part as u64 - 1),
        }
    }

    /// Send one part under its identity, or adopt the copy the remote already holds. A put that
    /// was dispatched before may have been accepted with its answer lost, so the remote is asked
    /// for the identity first and the bytes are sent again only if it holds nothing (M1). Either
    /// way the local stream is read to its end, so the hashes of the part are known afterwards.
    pub(super) async fn put_part_once<R: tokio::io::AsyncRead + Send + Unpin>(
        &self,
        namespace: Option<String>,
        upload_id: UploadId,
        remote_len: u64,
        reader: R,
        dispatched_before: bool,
    ) -> std::result::Result<RemoteRef, StorageError> {
        // the lookup is on the wire as much as the send: hung, it is cut while others move
        let _wire = self.on_wire();
        if dispatched_before {
            match Box::pin(self.inner.storage.settle_part_upload(upload_id)).await {
                Ok(Some(remote)) => {
                    let mut sent = Hashed::new(reader);
                    sent.drain().await?;
                    if self.verifying() {
                        let hash = sent.hash.finalize();
                        self.confirm_part(&remote, 0, remote_len, hash.as_bytes())
                            .await?;
                    }
                    return Ok(remote);
                }
                Ok(None) => {}
                // A backend that cannot look parts up keeps the send-again behaviour.
                Err(e) if !e.transient => {}
                // No answer yet: the attempt stays dispatched for a later pass.
                Err(e) => return Err(e),
            }
        }
        let _active = ActiveUploadPart::new(&self.inner.active_upload_parts);
        self.send_part(namespace, upload_id, remote_len, reader)
            .await
    }

    /// Every part leaves through here. With upload checking on it is read back and compared
    /// before anyone is told it arrived.
    pub(super) async fn send_part<R: tokio::io::AsyncRead + Send + Unpin>(
        &self,
        namespace: Option<String>,
        upload_id: UploadId,
        len: u64,
        reader: R,
    ) -> std::result::Result<RemoteRef, StorageError> {
        let storage = &self.inner.storage;
        let wire = self.on_wire();
        let reader = stall::Metered {
            data: reader,
            wire: &wire,
        };
        if !self.verifying() {
            return Box::pin(storage.put_part_with_id_to(namespace, upload_id, len, reader)).await;
        }
        let mut sent = Hashed::new(reader);
        let remote =
            Box::pin(storage.put_part_with_id_to(namespace, upload_id, len, &mut sent)).await?;
        // a backend that already held the part may not have read it
        sent.drain().await?;
        let hash = sent.hash.finalize();
        self.confirm_part(&remote, 0, len, hash.as_bytes()).await?;
        Ok(remote)
    }

    /// Compare `len` bytes of `remote` from `offset` with their hash. A copy that differs is
    /// removed, so the next attempt sends the bytes again.
    pub(super) async fn confirm_part(
        &self,
        remote: &RemoteRef,
        offset: u64,
        len: u64,
        expected: &[u8],
    ) -> std::result::Result<(), StorageError> {
        const STEP: u64 = 4 << 20;
        let mut hash = Box::<blake3::Hasher>::default();
        let mut at = 0;
        while at < len {
            let want = STEP.min(len - at);
            let data = {
                let _permit = self
                    .inner
                    .remote
                    .acquire()
                    .await
                    .map_err(|e| StorageError::transient(e.to_string()))?;
                Box::pin(self.inner.storage.get_range(remote, offset + at, want))
                    .await
                    // not knowing is no reason to give the file up: it is asked again
                    .map_err(|e| StorageError::transient(e.to_string()))?
            };
            if data.len() as u64 != want {
                return Err(StorageError::transient(
                    "short read while checking an upload",
                ));
            }
            hash.update(&data);
            at += want;
            self.on_wire().moved(want);
        }
        if hash.finalize().as_bytes() != expected {
            self.inner.storage.delete(remote).await?;
            return Err(StorageError::transient(
                "the uploaded copy differs from what was sent",
            ));
        }
        Ok(())
    }

    async fn upload(&self, id: NodeId, token: &CancellationToken) -> Result<UploadOutcome> {
        // Parts a writer left on the network hold the upload lock: join them (and send the
        // other complete parts with them) instead of waiting idle for them to end.
        while !token.is_cancelled() && self.writer_parts_in_flight(id) {
            match self.spill_some(id, &[]).await {
                Ok(spill::Spilled::Uploaded) => {}
                Ok(spill::Spilled::Superseded) => return self.superseded(id),
                Ok(spill::Spilled::Nothing) => break,
                Err(e) => return Err(e),
            }
        }
        // one uploader per node: a writer spilling a part of this file waits for it
        let upload_lock = self.upload_lock(id);
        let _uploading = upload_lock.lock().await;
        if token.is_cancelled() {
            self.requeue(id)?;
            return Ok(UploadOutcome::Cancelled);
        }
        let node_cancel = self.node_cancel(id);
        if self.inner.queue.is_paused(id)? {
            return self.superseded(id);
        }
        let guard = self.guard(id);
        let snapshot = {
            let st = lock(&guard);
            if self.inner.cache.write_pending(id)? {
                self.inner.queue.mark_unverified(id)?;
                return Ok(UploadOutcome::Cancelled);
            }
            // mid split write the upload still runs, as the writer may need its RAM; it publishes
            // nothing while `partial_write` is set
            // a direct copy is sent while its writer waits for it
            if !st.partial_write && self.direct_live(id).is_none() && self.held_for_writer(id)? {
                return Ok(UploadOutcome::Cancelled);
            }
            match self.inner.catalog.get(id) {
                Ok(n) if self.inner.cache.entry(id)?.is_some_and(|e| e.dirty) => {
                    Some((n, st.epoch))
                }
                Ok(_) | Err(CoreError::NotFound) => None,
                Err(e) => return Err(e),
            }
        };
        let Some((node, epoch0)) = snapshot else {
            return self.drop_job(id);
        };
        self.sync_before_upload(id, epoch0)?;
        // Staged parts of another geometry come back to disk first, so no index is planned twice.
        let (overhead, bs, ps) = {
            let _st = lock(&guard);
            let geometry = self.file_geometry(id);
            self.pin_part_size(id, geometry.2);
            geometry
        };
        if !self
            .regularize_staged(id, &node, epoch0, (ps, bs, overhead))
            .await?
        {
            return self.superseded(id);
        }
        // Complete resident parts go out several at a time; the loop below then only has the
        // tail and whatever was already uploaded to settle.
        while !token.is_cancelled() {
            match self
                .spill_some_locked(id, &[], node_cancel.clone(), token)
                .await
            {
                Ok(spill::Spilled::Uploaded) => {}
                Ok(spill::Spilled::Superseded) => return self.superseded(id),
                Ok(spill::Spilled::Nothing) => break,
                Err(e) => return Err(e),
            }
        }
        let publication_id = self.inner.queue.upload_id(id)?;
        let Some(ent) = self.inner.cache.entry(id)?.filter(|e| e.dirty) else {
            return self.superseded(id);
        };
        let rv = self.remote_view(&node, ent.base_len)?;
        let r = ent.res_block.max(1);

        let size = node.size;
        let nparts = size.div_ceil(ps);
        if nparts > u64::from(u32::MAX) {
            return Err(CoreError::TooLarge); // part indexes are 32-bit
        }
        let target = node.version + 1;
        let pending: Vec<PendingUploadAttempt> = self.inner.db.with(|c| {
            let mut st = c.prepare(
                "SELECT upload_id, publication_id, version, idx, offset, len, block_size, overhead, dispatched
                 FROM upload_attempts WHERE node = ?1 ORDER BY version, idx",
            )?;
            let rows = st.query_map([id as i64], |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, Vec<u8>>(1)?,
                    r.get::<_, i64>(2)? as u64,
                    r.get::<_, u32>(3)?,
                    r.get::<_, i64>(4)? as u64,
                    r.get::<_, i64>(5)? as u64,
                    r.get::<_, i64>(6)? as u64,
                    r.get::<_, i64>(7)? as u64,
                    r.get::<_, i64>(8)? != 0,
                ))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
                .into_iter()
                .map(
                    |(
                        upload_id,
                        publication_id,
                        version,
                        idx,
                        offset,
                        len,
                        block_size,
                        overhead,
                        dispatched,
                    )| {
                        Ok(PendingUploadAttempt {
                            upload_id: UploadId::from_bytes(&upload_id).ok_or_else(|| {
                                CoreError::Integrity("invalid pending upload identity".into())
                            })?,
                            publication_id: UploadId::from_bytes(&publication_id).ok_or_else(
                                || {
                                    CoreError::Integrity(
                                        "invalid pending publication identity".into(),
                                    )
                                },
                            )?,
                            version,
                            idx,
                            offset,
                            len,
                            block_size,
                            overhead,
                            dispatched,
                        })
                    },
                )
                .collect::<Result<Vec<_>>>()
        })?;
        let mut retry_attempts = HashMap::new();
        for attempt in pending {
            if attempt.publication_id != publication_id || attempt.version != target {
                self.reconcile_stale_attempt(id, &attempt).await?;
                continue;
            }
            if attempt.upload_id
                != publication_id.for_part(
                    attempt.idx,
                    attempt.offset,
                    attempt.len,
                    attempt.block_size,
                    attempt.overhead,
                    target,
                )
            {
                return Err(CoreError::Integrity(
                    "pending upload attempt belongs to a different publication".into(),
                ));
            }
            let same_geometry = attempt.idx < nparts as u32
                && (
                    attempt.offset,
                    attempt.len,
                    attempt.block_size,
                    attempt.overhead,
                ) == (
                    u64::from(attempt.idx) * ps,
                    ps.min(size - u64::from(attempt.idx) * ps),
                    bs,
                    overhead,
                );
            if same_geometry {
                retry_attempts.insert(attempt.idx, attempt);
                continue;
            }

            if !attempt.dispatched {
                self.inner.db.tx_durable(|c| {
                    c.execute(
                        "DELETE FROM upload_attempts WHERE upload_id = ?1",
                        [attempt.upload_id.as_bytes().as_slice()],
                    )?;
                    Ok(())
                })?;
                continue;
            }

            if token.is_cancelled() {
                self.requeue(id)?;
                return Ok(UploadOutcome::Cancelled);
            }
            let reader = || {
                self.part_reader(
                    id,
                    &node,
                    &ent,
                    &rv,
                    &guard,
                    epoch0,
                    (attempt.offset, attempt.len, attempt.block_size),
                    self.inner.cipher.as_ref().map(|cipher| CryptCtx {
                        cipher: cipher.clone(),
                        node: id,
                        version: target,
                        part: attempt.idx,
                        upload_id: attempt.upload_id,
                    }),
                )
            };
            let (reader, hashes) = match reader() {
                Ok(r) => r,
                Err(_) if lock(&guard).epoch != epoch0 => return self.superseded(id),
                Err(e) => return Err(e),
            };
            let remote_len =
                attempt.len + attempt.len.div_ceil(attempt.block_size) * attempt.overhead;
            let remote = {
                let permit_started = Instant::now();
                let permit = match upload_permits(
                    &self.inner.upload_slots,
                    &self.inner.upload_bytes,
                    remote_len,
                    token,
                )
                .await?
                {
                    Some(permit) => permit,
                    None => {
                        self.requeue(id)?;
                        return Ok(UploadOutcome::Cancelled);
                    }
                };
                self.inner
                    .write_buffer_stats
                    .add_permit_wait(permit_started.elapsed());
                if token.is_cancelled() {
                    drop(permit);
                    self.requeue(id)?;
                    return Ok(UploadOutcome::Cancelled);
                }
                let (paused_now, _finishing) = self.pause_gate(id, attempt.len);
                if self.inner.queue.is_paused(id)? {
                    drop(permit);
                    return self.superseded(id);
                }
                // Routed like the file's other puts, and resolved first: the remote may hold this
                // dispatched part already (F05, M1).
                let put = self.put_part_once(
                    upload_namespace(&self.inner.catalog, &node)?,
                    attempt.upload_id,
                    remote_len,
                    reader,
                    true,
                );
                tokio::select! {
                    biased;
                    () = node_cancel.cancelled() => {
                        drop(permit);
                        return self.superseded(id);
                    }
                    () = paused_now.cancelled() => {
                        drop(permit);
                        return self.superseded(id);
                    }
                    put = put => put?,
                }
            };
            let h = hashes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if h.read != remote_len {
                return Err(CoreError::Integrity(
                    "the reconciled part stream ended early".into(),
                ));
            }
            self.inner.db.tx(|c| {
                let matching: Option<i64> = c
                    .query_row(
                        "SELECT id FROM parts WHERE node = ?1 AND version = ?2 AND idx = ?3
                         AND state = 'staged' AND remote_ref = ?4",
                        (id as i64, target as i64, attempt.idx, &remote.0),
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(row) = matching {
                    c.execute(
                        "UPDATE parts SET state = 'obsolete', obsolete_at = ?2 WHERE id = ?1",
                        (row, now_ms()),
                    )?;
                } else {
                    c.execute(
                        "UPDATE parts SET state = 'obsolete', obsolete_at = ?4
                         WHERE node = ?1 AND version = ?2 AND idx = ?3 AND state = 'staged'",
                        (id as i64, target as i64, attempt.idx, now_ms()),
                    )?;
                    c.execute(
                        "INSERT INTO parts(node, version, idx, offset, len, hash, remote_ref, state, block_size, block_hashes, overhead, obsolete_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'obsolete', ?8, ?9, ?10, ?11)",
                        (
                            id as i64,
                            target as i64,
                            attempt.idx,
                            attempt.offset as i64,
                            attempt.len as i64,
                            h.whole.as_slice(),
                            remote.0,
                            attempt.block_size as i64,
                            h.block_bytes(),
                            attempt.overhead as i64,
                            now_ms(),
                        ),
                    )?;
                }
                c.execute(
                    "DELETE FROM upload_attempts WHERE upload_id = ?1",
                    [attempt.upload_id.as_bytes().as_slice()],
                )?;
                Ok(())
            })?;
        }
        let staged: HashMap<u32, PartRec> = self
            .inner
            .db
            .with(|c| parts_in(c, id, target, "staged", 0, u64::MAX))?
            .into_iter()
            .map(|p| (p.idx, p))
            .collect();
        for idx in 0..nparts {
            if token.is_cancelled() {
                self.requeue(id)?;
                return Ok(UploadOutcome::Cancelled);
            }
            if node_cancel.is_cancelled() {
                return self.superseded(id);
            }
            let (offset, len) = (idx * ps, ps.min(size - idx * ps));
            let idx = idx as u32;
            let same_geometry = |p: &PartRec| {
                (p.offset, p.len, p.block_size, p.overhead) == (offset, len, bs, overhead)
            };
            if self
                .inner
                .cache
                .resident_in(id, offset / r, (offset + len - 1) / r)?
                .is_empty()
            {
                // nothing of this part changed locally
                if staged.get(&idx).is_some_and(same_geometry) {
                    continue; // already uploaded (and released) for this publication
                }
                // Only a published part no staged part touches is still right: a staged part of
                // another geometry may hold bytes the base part lacks (F09).
                let touched = rv
                    .staged
                    .iter()
                    .any(|p| p.offset < offset + len && offset < p.offset + p.len);
                if offset + len <= ent.base_len
                    && !touched
                    && let Some(b) = rv.base.iter().find(|b| same_geometry(b))
                {
                    self.reuse_base_part(id, target, b)?;
                    continue; // the published part is still exactly right
                }
            }
            let upload_id = retry_attempts.get(&idx).map_or_else(
                || publication_id.for_part(idx, offset, len, bs, overhead, target),
                |attempt| attempt.upload_id,
            );
            let reader = || {
                self.part_reader(
                    id,
                    &node,
                    &ent,
                    &rv,
                    &guard,
                    epoch0,
                    (offset, len, bs),
                    self.inner.cipher.as_ref().map(|cipher| CryptCtx {
                        cipher: cipher.clone(),
                        node: id,
                        version: target,
                        part: idx,
                        upload_id,
                    }),
                )
            };
            // Re-send encrypted staged parts so the remote adapter confirms the message under
            // this geometry-bound publication identity before the catalog reuses its reference.
            if let Some(p) = staged.get(&idx)
                && overhead == 0
                && (p.offset, p.len, p.block_size, p.overhead) == (offset, len, bs, 0)
                && self
                    .inner
                    .cache
                    .resident_in(id, offset / r, (offset + len - 1) / r)?
                    .len() as u64
                    == (offset + len - 1) / r - offset / r + 1
            {
                // confirmed by an earlier attempt: reuse it if the local bytes still match
                let (r, _) = match reader() {
                    Ok(r) => r,
                    Err(_) if lock(&guard).epoch != epoch0 => return self.superseded(id),
                    Err(e) => return Err(e),
                };
                match r.drain() {
                    Ok(h) if h.whole == p.hash && h.block_bytes() == p.block_hashes => continue,
                    Ok(_) => {}
                    Err(_) if lock(&guard).epoch != epoch0 => return self.superseded(id),
                    Err(e) => return Err(e.into()),
                }
            }
            let was_pending = retry_attempts.contains_key(&idx);
            let was_dispatched = retry_attempts.get(&idx).is_some_and(|a| a.dispatched);
            let remote_len = len + len.div_ceil(bs) * overhead;
            // A copy of a file already on the drive: point at its part instead of sending it.
            let resident = !was_pending
                && self
                    .inner
                    .cache
                    .resident_in(id, offset / r, (offset + len - 1) / r)?
                    .len() as u64
                    == (offset + len - 1) / r - offset / r + 1;
            let reused =
                if resident && self.has_reuse_candidate(idx, offset, len, bs, overhead, false)? {
                    match reader().and_then(|(r, _)| Ok(r.drain()?)) {
                        Ok(h) => {
                            self.identical_part(idx, offset, len, bs, overhead, h.content, false)?
                        }
                        Err(_) if lock(&guard).epoch != epoch0 => return self.superseded(id),
                        Err(e) => return Err(e),
                    }
                } else {
                    None
                };
            let checking = (reused.is_some() && node.size > self.window_filling())
                .then(|| bundle::Waiting::on(&self.inner.copy_queue.large));
            let (reused, is_copy) = self.placed_part(&node, upload_id, reused).await?;
            drop(checking);
            let (remote, h, place) = if let Some(source) = reused {
                self.direct_resumed(id, len);
                (source.remote, source.hashes, source.place)
            } else {
                let (reader, hashes) = match reader() {
                    Ok(r) => r,
                    // the file was deleted or changed meanwhile: its cache entry is gone
                    Err(_) if lock(&guard).epoch != epoch0 => return self.superseded(id),
                    Err(e) => return Err(e),
                };
                let permit = match upload_permits(
                    &self.inner.upload_slots,
                    &self.inner.upload_bytes,
                    remote_len,
                    token,
                )
                .await?
                {
                    Some(permit) => permit,
                    None => {
                        self.requeue(id)?;
                        return Ok(UploadOutcome::Cancelled);
                    }
                };
                if token.is_cancelled() {
                    drop(permit);
                    self.requeue(id)?;
                    return Ok(UploadOutcome::Cancelled);
                }
                // held until the part is recorded, so the file shows "pausing" until then
                let (paused_now, _finishing) = self.pause_gate(id, len);
                if self.inner.queue.is_paused(id)? {
                    drop(permit);
                    return self.superseded(id);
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
                let known = match self.direct_live(id) {
                    Some(_) => match self.part_hashes(
                        id,
                        &node,
                        &ent,
                        &rv,
                        &guard,
                        epoch0,
                        (offset, len, bs),
                        upload_id,
                        idx,
                    ) {
                        Ok(hashes) => Some(hashes),
                        Err(_) if lock(&guard).epoch != epoch0 => return self.superseded(id),
                        Err(e) => return Err(e),
                    },
                    None => None,
                };
                // Record the attempt as possibly dispatched in one durable commit before the
                // call. If we crash in the gap before sending, recovery first settles this
                // identity and safely sends it when the remote has no copy.
                self.inner.db.tx_durable(|c| {
                    c.execute(
                        "INSERT INTO upload_attempts(upload_id, publication_id, node, version, idx, offset, len, block_size, overhead, dispatched)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1)
                         ON CONFLICT(upload_id) DO UPDATE SET publication_id = excluded.publication_id,
                             node = excluded.node, version = excluded.version, idx = excluded.idx,
                             offset = excluded.offset, len = excluded.len, block_size = excluded.block_size,
                             overhead = excluded.overhead, dispatched = 1",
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
                        spill::note_hashes_tx(c, upload_id, known)?;
                    }
                    Ok(())
                })?;
                // Only a deleted or replaced node cancels this future once started: the journal
                // row (dispatched) stays, so a part the remote committed anyway is settled as
                // obsolete by the reconciliation pass.
                let put = self.put_part_once(
                    upload_namespace(&self.inner.catalog, &node)?,
                    upload_id,
                    remote_len,
                    reader,
                    was_dispatched,
                );
                let put = tokio::select! {
                    biased;
                    () = node_cancel.cancelled() => {
                        drop(permit);
                        return self.superseded(id);
                    }
                    () = paused_now.cancelled() => {
                        drop(permit);
                        return self.superseded(id);
                    }
                    put = put => put,
                };
                let remote = match put {
                    Ok(r) => r,
                    Err(e) if !e.transient && !was_pending => {
                        self.inner.db.tx_durable(|c| {
                            c.execute(
                                "DELETE FROM upload_attempts WHERE upload_id = ?1",
                                [upload_id.as_bytes().as_slice()],
                            )?;
                            Ok(())
                        })?;
                        return Err(e.into());
                    }
                    Err(_) if lock(&guard).epoch != epoch0 => return self.superseded(id),
                    Err(e) => return Err(e.into()),
                };
                let h = hashes
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                if h.read != remote_len {
                    return Err(CoreError::Integrity("the part stream ended early".into()));
                }
                (remote, h, reuse::OWN_PLACE)
            };
            // A write that reached these bytes while the put was in flight made the copy stale:
            // it is recorded as garbage, never staged, so no later upload can take it (F14).
            let state = lock(&guard);
            let mut stale = state.changed(epoch0, offset, offset + len);
            self.hook("upload.checked");
            self.inner.db.tx(|c| {
                // the original of a copied part may have gone since it was matched
                stale = stale || (is_copy && !reuse::still_live(c, &remote)?);
                let replaced = c.execute(
                    "UPDATE parts SET state = 'obsolete' WHERE node = ?1 AND version = ?2 AND idx = ?3 AND state = 'staged'",
                    (id as i64, target as i64, idx),
                )?;
                if !stale && replaced == 0 {
                    Queue::progressed_tx(c, id)?;
                }
                let state = if stale { "obsolete" } else { "staged" };
                let at = if stale { next_retention_timestamp_tx(c)? } else { 0 };
                c.execute(
                    "INSERT INTO parts(node, version, idx, offset, len, hash, remote_ref, state, block_size, block_hashes, overhead, obsolete_at, content_hash, seal_node, seal_version, ref_offset)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                    (
                        id as i64,
                        target as i64,
                        idx,
                        offset as i64,
                        len as i64,
                        h.whole.as_slice(),
                        remote.0,
                        state,
                        bs as i64,
                        h.block_bytes(),
                        overhead as i64,
                        at,
                        h.content.as_slice(),
                        place.0,
                        place.1,
                        place.2,
                    ),
                )?;
                c.execute(
                    "DELETE FROM upload_attempts WHERE upload_id = ?1",
                    [upload_id.as_bytes().as_slice()],
                )?;
                Ok(())
            })?;
            drop(state);
            if stale {
                return self.superseded(id);
            }
        }

        if token.is_cancelled() {
            self.requeue(id)?;
            return Ok(UploadOutcome::Cancelled);
        }

        let mut st = lock(&guard);
        if st.epoch != epoch0 {
            drop(st);
            return self.superseded(id);
        }
        // Half of a write is never published. Waiting here could deadlock, as the writer may need
        // the upload to free RAM: the parts stay staged, which lets it release their blocks,
        // and the job is tried again.
        if st.partial_write {
            st.publish_deferred = true;
            self.inner.queue.defer(id, PARTIAL_WRITE_RETRY)?;
            drop(st);
            self.release_confirmed(id, &[])?;
            return Ok(UploadOutcome::Superseded);
        }
        // The cache copy is dropped right after the publish when no clean copy is kept, so the
        // publish must be on disk first (F10). Otherwise a lost publish leaves the bytes cached
        // and queued, and a plain commit is enough.
        // a direct copy is durable once this returns, and keeps no copy here
        let direct = self.direct_live(id).is_some();
        let discards_cache = direct
            || !self.inner.cache.read_cache_enabled()
            || self.inner.cache.memory_staging_enabled();
        self.hook("upload.publish");
        self.inner.db.tx_as(discards_cache, |c| {
            // shorter than a previous attempt: parts past the end are garbage
            c.execute(
                "UPDATE parts SET state = 'obsolete' WHERE node = ?1 AND version = ?2 AND state = 'staged' AND idx >= ?3",
                (id as i64, target as i64, nparts as i64),
            )?;
            publish(c, id, node.version, size, nparts as u32)?;
            if direct {
                // the file is there: nothing left to complete, clean up or keep cached
                Cache::forget_tx(c, id)?;
                c.execute("DELETE FROM direct_copies WHERE node = ?1", [id as i64])?;
                c.execute(
                    "UPDATE nodes SET content_lost = 0 WHERE id = ?1",
                    [id as i64],
                )?;
            }
            Ok(())
        })?;
        self.hook("upload.published");
        self.unpin_part_size(id);
        st.staged = false;
        st.unsynced = false;
        if discards_cache {
            self.inner.cache.remove(id)?; // no clean data is kept; the guard blocks writers meanwhile
        }
        if direct {
            self.direct_done(id);
        }
        Ok(UploadOutcome::Confirmed)
    }

    /// Off the write path: fsync the cache file once before it is read for upload, and clear
    /// the unsynced flag if nothing was written meanwhile.
    fn sync_before_upload(&self, id: NodeId, epoch0: u64) -> Result<()> {
        if self.inner.cache.entry(id)?.is_some_and(|e| e.unsynced) {
            self.inner.cache.fsync(id)?;
            let guard = self.guard(id);
            let mut st = lock(&guard);
            if st.epoch == epoch0 {
                self.inner.cache.mark_synced(id)?;
                st.unsynced = false;
            }
        }
        Ok(())
    }

    /// Nothing (more) to upload for `id`: deleted, or no dirty data. Unpublished parts become garbage.
    fn drop_job(&self, id: NodeId) -> Result<UploadOutcome> {
        lock(&self.guard(id)).staged = false;
        self.unpin_part_size(id);
        self.inner.db.tx(|c| {
            c.execute(
                "UPDATE parts SET state = 'obsolete' WHERE node = ?1 AND state = 'staged'",
                [id as i64],
            )?;
            Queue::confirm_tx(c, id, 0)
        })?;
        Ok(UploadOutcome::Dropped)
    }

    /// Put a job back in the queue; a direct copy never was in it.
    fn requeue(&self, id: NodeId) -> Result<()> {
        if self.direct_live(id).is_some() {
            return Ok(());
        }
        self.inner.queue.requeue(id)
    }

    fn superseded(&self, id: NodeId) -> Result<UploadOutcome> {
        match self.inner.catalog.get(id) {
            Err(CoreError::NotFound) => self.drop_job(id),
            Err(e) => Err(e),
            Ok(_) => {
                let guard = self.guard(id);
                let _st = lock(&guard);
                // A write cancelled part way (see `hold_partial_write`) left its mark: queued,
                // the job would stay blocked and unseen until a restart.
                if self.inner.cache.write_pending(id)? {
                    self.inner.queue.mark_unverified(id)?;
                } else {
                    self.requeue(id)?;
                }
                Ok(UploadOutcome::Superseded)
            }
        }
    }

    /// Settle an attempt that belongs to an older publication: record the part the remote
    /// accepted (if any) as obsolete and drop the journal row. A lookup that fails keeps the
    /// row for a later pass, so it never blocks the caller.
    async fn reconcile_stale_attempt(
        &self,
        id: NodeId,
        attempt: &PendingUploadAttempt,
    ) -> Result<()> {
        // A put in flight is not an orphan (F13): the put settles its own row when it ends.
        if lock(&self.inner.live).contains_key(&attempt.publication_id) {
            return Ok(());
        }
        let remote = if attempt.dispatched {
            match self
                .inner
                .storage
                .resolve_part_upload(attempt.upload_id)
                .await
            {
                Ok(remote) => remote,
                Err(_) => return self.defer_reconcile(attempt.upload_id),
            }
        } else {
            None
        };
        self.inner.db.tx_durable(|c| {
            if let Some(remote) = remote {
                let exists: bool = c.query_row(
                    "SELECT EXISTS (SELECT 1 FROM parts WHERE remote_ref = ?1)",
                    [&remote.0],
                    |r| r.get(0),
                )?;
                if !exists {
                    // the attempt of a direct copy says how long it is kept, and what it holds
                    c.execute(
                        "INSERT INTO parts(node, version, idx, offset, len, hash, remote_ref, state,
                                           block_size, block_hashes, overhead, obsolete_at,
                                           content_hash, keep_until)
                         SELECT ?1, ?2, ?3, ?4, ?5, COALESCE(a.hash, zeroblob(32)), ?6, 'obsolete',
                                ?7, COALESCE(a.block_hashes, X''), ?8,
                                CASE WHEN a.keep_until > 0 THEN 0 ELSE ?9 END,
                                a.content_hash, a.keep_until
                         FROM upload_attempts a WHERE a.upload_id = ?10",
                        (
                            id as i64,
                            attempt.version as i64,
                            attempt.idx,
                            attempt.offset as i64,
                            attempt.len as i64,
                            remote.0,
                            attempt.block_size as i64,
                            attempt.overhead as i64,
                            now_ms(),
                            attempt.upload_id.as_bytes().as_slice(),
                        ),
                    )?;
                }
            }
            c.execute(
                "DELETE FROM upload_attempts WHERE upload_id = ?1",
                [attempt.upload_id.as_bytes().as_slice()],
            )?;
            Ok(())
        })
    }

    /// The remote could not give a marker for this row: the row stays journaled. A first miss is
    /// retried at the next pass, as any transient failure is; a repeated miss waits out a backoff
    /// that doubles up to a cap, so unmarked rows cost a bounded number of lookups (F06, M4).
    fn defer_reconcile(&self, upload_id: UploadId) -> Result<()> {
        const BACKOFF_MS: i64 = 60_000;
        const BACKOFF_CAP_MS: i64 = 6 * 60 * 60 * 1000;
        self.inner.db.tx(|c| {
            c.execute(
                "UPDATE upload_attempts
                 SET reconcile_at = CASE WHEN reconcile_misses = 0 THEN 0
                                         ELSE ?2 + MIN(?3 << MIN(reconcile_misses - 1, 20), ?4) END,
                     reconcile_misses = reconcile_misses + 1
                 WHERE upload_id = ?1",
                (
                    upload_id.as_bytes().as_slice(),
                    now_ms(),
                    BACKOFF_MS,
                    BACKOFF_CAP_MS,
                ),
            )?;
            Ok(())
        })
    }

    /// Reconcile journal rows left by publications that are no longer current, without
    /// waiting for another upload of the same file.
    async fn reconcile_pending_attempts(&self, limit: usize) -> Result<()> {
        let mut after = self.inner.reconcile_cursor.load(Ordering::Relaxed);
        if after == 0 {
            let end = self.inner.db.with(|c| {
                Ok(c.query_row(
                    "SELECT COALESCE(MAX(rowid), 0) FROM upload_attempts",
                    [],
                    |r| r.get::<_, i64>(0),
                )?)
            })?;
            self.inner.reconcile_sweep_end.store(end, Ordering::Relaxed);
        }
        let sweep_end = self.inner.reconcile_sweep_end.load(Ordering::Relaxed);
        after = after.max(0);
        let stale: Vec<(i64, NodeId, PendingUploadAttempt)> = self.inner.db.with(|c| {
            let mut st = c.prepare(
                "SELECT upload_id, publication_id, node, version, idx, offset, len, block_size, overhead, dispatched, a.rowid
                 FROM upload_attempts a
                 WHERE a.rowid > ?2 AND a.rowid <= ?3 AND a.reconcile_at <= ?4
                   AND NOT EXISTS (SELECT 1 FROM upload_jobs j
                                   WHERE j.node = a.node AND j.upload_id = a.publication_id)
                 ORDER BY a.rowid LIMIT ?1",
            )?;
            let rows = st.query_map([limit as i64, after, sweep_end, now_ms()], |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, Vec<u8>>(1)?,
                    r.get::<_, i64>(2)? as NodeId,
                    r.get::<_, i64>(3)? as u64,
                    r.get::<_, u32>(4)?,
                    r.get::<_, i64>(5)? as u64,
                    r.get::<_, i64>(6)? as u64,
                    r.get::<_, i64>(7)? as u64,
                    r.get::<_, i64>(8)? as u64,
                    r.get::<_, i64>(9)? != 0,
                    r.get::<_, i64>(10)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in rows {
                let (u, p, node, version, idx, offset, len, block_size, overhead, dispatched, rowid) =
                    row?;
                let (Some(upload_id), Some(publication_id)) =
                    (UploadId::from_bytes(&u), UploadId::from_bytes(&p))
                else {
                    return Err(CoreError::Integrity(
                        "invalid pending upload identity".into(),
                    ));
                };
                out.push((
                    rowid,
                    node,
                    PendingUploadAttempt {
                        upload_id,
                        publication_id,
                        version,
                        idx,
                        offset,
                        len,
                        block_size,
                        overhead,
                        dispatched,
                    },
                ));
            }
            Ok(out)
        })?;
        // A full batch short of the sweep end continues after itself next time. Reaching the
        // end of the sweep (or a short batch) wraps to the oldest row for a new sweep.
        let next = match stale.last() {
            Some((rowid, _, _)) if stale.len() >= limit && *rowid < sweep_end => *rowid,
            _ => 0,
        };
        self.inner.reconcile_cursor.store(next, Ordering::Relaxed);
        for (_, node, attempt) in stale {
            self.reconcile_stale_attempt(node, &attempt).await?;
        }
        Ok(())
    }

    /// Delete up to `limit` obsolete remote parts. Returns how many were deleted; failures
    /// stay queued (ten failed attempts park a part).
    pub async fn process_deletions(&self, limit: usize) -> Result<usize> {
        self.reconcile_pending_attempts(limit.max(1)).await?;
        // a bundle nobody will send again still has to be found, to collect its document
        if let Ok(_alone) = self.inner.bundling.try_lock() {
            match tokio::time::timeout(ATTEMPT_BUDGET, self.settle_bundles()).await {
                // no answer in time: a later pass asks again
                Err(_) => {}
                Ok(Err(CoreError::Storage(e))) if e.transient => {}
                Ok(other) => other?,
            }
        }
        let todo: Vec<RemoteRef> = self.inner.db.with(|c| {
            let mut st = c.prepare(
                "SELECT remote_ref FROM parts WHERE state = 'obsolete' AND attempts < 10
                   AND obsolete_at < COALESCE((SELECT MIN(value) FROM meta WHERE key IN ('snapshot_floor_ms', 'sync_floor_ms')), 9223372036854775807)
                   AND remote_ref NOT IN (SELECT remote_ref FROM parts WHERE keep_until > ?2)
                 GROUP BY remote_ref ORDER BY MIN(id) LIMIT ?1",
            )?;
            let rows = st.query_map([limit as i64, now_ms()], |r| Ok(RemoteRef(r.get(0)?)))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })?;
        let mut deleted = 0;
        for remote in todo {
            let inspect_references = || {
                self.inner.db.tx(|c| {
                    let shared = c.query_row(
                        "SELECT EXISTS (SELECT 1 FROM parts WHERE remote_ref = ?1 AND state <> 'obsolete')",
                        [&remote.0],
                        |r| r.get::<_, bool>(0),
                    )?;
                    let snapshot_protected = c.query_row(
                        "SELECT EXISTS (
                             SELECT 1 FROM parts WHERE remote_ref = ?1 AND state = 'obsolete'
                               AND obsolete_at >= COALESCE((SELECT MIN(value) FROM meta WHERE key IN ('snapshot_floor_ms', 'sync_floor_ms')), 9223372036854775807)
                         )",
                        [&remote.0],
                        |r| r.get::<_, bool>(0),
                    )?;
                    if shared {
                        c.execute(
                            "DELETE FROM parts WHERE remote_ref = ?1 AND state = 'obsolete'",
                            [&remote.0],
                        )?;
                    }
                    Ok((shared, snapshot_protected))
                })
            };
            let (shared, snapshot_protected) = inspect_references()?;
            if shared {
                continue;
            }
            if snapshot_protected {
                continue;
            }
            // held until the rows are gone, so no import picks the part meanwhile
            let Some(_claim) = self.claim_delete(&remote) else {
                continue;
            };
            let result = {
                let _permit = self
                    .inner
                    .remote
                    .acquire()
                    .await
                    .map_err(|_| CoreError::Cancelled)?;
                // The floor or references may have changed while waiting for remote capacity.
                let (shared, snapshot_protected) = inspect_references()?;
                if shared {
                    continue;
                }
                if snapshot_protected {
                    continue;
                }
                self.inner.storage.delete(&remote).await
            };
            self.inner.db.tx(|c| {
                match &result {
                    Ok(()) => c.execute(
                        "DELETE FROM parts WHERE remote_ref = ?1 AND state = 'obsolete'
                           AND obsolete_at < COALESCE((SELECT MIN(value) FROM meta WHERE key IN ('snapshot_floor_ms', 'sync_floor_ms')), 9223372036854775807)",
                        [&remote.0],
                    )?,
                    // what a direct copy sent is never given up on (`keep_until` marks it)
                    Err(_) => c.execute(
                        "UPDATE parts SET attempts = attempts + 1 WHERE remote_ref = ?1
                           AND state = 'obsolete' AND attempts < 10 AND keep_until = 0
                           AND obsolete_at < COALESCE((SELECT MIN(value) FROM meta WHERE key IN ('snapshot_floor_ms', 'sync_floor_ms')), 9223372036854775807)",
                        [&remote.0],
                    )?,
                };
                Ok(())
            })?;
            deleted += usize::from(result.is_ok());
            if result.is_ok() {
                self.inner.db.tx(|c| {
                    c.execute(
                        "DELETE FROM bundle_documents WHERE remote_ref = ?1",
                        [&remote.0],
                    )?;
                    Ok(())
                })?;
            }
        }
        self.compact_when_idle().await?;
        Ok(deleted)
    }

    /// Release the remote parts of files deleted or replaced more than `purge_grace` ago by
    /// marking them obsolete (see [`Volume::process_deletions`]). A part that another live
    /// or recently deleted file still references is kept. Returns the parts released.
    pub fn purge_tombstones(&self) -> Result<u64> {
        if self.require_writable().is_ok() {
            self.expire_trash(now_ms())?;
        }
        let cutoff = now_ms()
            - self
                .inner
                .cfg
                .purge_grace
                .as_millis()
                .min(i64::MAX as u128 / 2) as i64;
        self.inner.db.tx(|c| {
            let obsolete_at = next_retention_timestamp_tx(c)?;
            let n = c.execute(
                "UPDATE parts SET state = 'obsolete', obsolete_at = ?2
                 WHERE state = 'live'
                   AND node IN (SELECT id FROM nodes WHERE deleted = 1 AND deleted_at <= ?1)
                   AND NOT EXISTS (
                       SELECT 1 FROM parts q JOIN nodes n ON n.id = q.node
                       WHERE q.remote_ref = parts.remote_ref AND q.id <> parts.id AND q.state <> 'obsolete'
                         AND NOT (n.deleted = 1 AND n.deleted_at <= ?1))",
                (cutoff, obsolete_at),
            )?;
            Ok(n as u64)
        })
    }

    /// Files whose unflushed data may be damaged after an interrupted write or reboot. It was
    /// kept on disk but is not uploaded over the remote version until the user decides.
    pub fn unverified(&self) -> Result<Vec<Node>> {
        let ids = self.inner.queue.unverified_nodes()?;
        Ok(ids
            .into_iter()
            .filter_map(|id| self.inner.catalog.get(id).ok())
            .collect())
    }

    /// Decide about recovered unverified data: `keep` queues it for upload; otherwise it is
    /// discarded and the file goes back to its published content (empty if never published).
    pub fn resolve_unverified(&self, path: &str, keep: bool) -> Result<()> {
        self.require_writable()?;
        let node = self.resolve(path)?;
        let guard = self.guard(node.id);
        let mut st = lock(&guard);
        if keep {
            self.inner.cache.fsync(node.id)?;
            self.inner.cache.mark_synced(node.id)?;
            st.unsynced = false;
            return if self.inner.queue.keep_unverified(node.id)? {
                Ok(())
            } else {
                Err(CoreError::NotFound)
            };
        }
        // One durable transaction drops the job (the only recovery marker), the cache entry
        // and the edited size together; the file goes only after the commit. A crash at any
        // point leaves either the unverified edit or the published file, never a mix.
        let removed = self.inner.db.tx_durable(|c| {
            if c.execute(
                "DELETE FROM upload_jobs WHERE node = ?1 AND state = 'unverified'",
                [node.id as i64],
            )? == 0
            {
                return Ok(false);
            }
            let published: i64 = c.query_row(
                "SELECT COALESCE(SUM(len), 0) FROM parts WHERE node = ?1 AND version = ?2 AND state = 'live'",
                (node.id as i64, node.version as i64),
                |r| r.get(0),
            )?;
            let obsolete_at = next_retention_timestamp_tx(c)?;
            c.execute(
                "UPDATE parts SET state = 'obsolete', obsolete_at = ?1
                 WHERE node = ?2 AND version = ?3 AND state = 'staged'",
                (
                    obsolete_at,
                    node.id as i64,
                    node.version.saturating_add(1) as i64,
                ),
            )?;
            Cache::forget_tx(c, node.id)?;
            // never published: what is left is an empty node, not an empty file
            c.execute(
                "UPDATE nodes SET content_lost = 1 WHERE id = ?1 AND version = 0",
                [node.id as i64],
            )?;
            crate::catalog::set_size_tx(c, node.id, published as u64)?;
            Ok(true)
        })?;
        if !removed {
            return Err(CoreError::NotFound);
        }
        st.bump_all();
        st.staged = false;
        st.unsynced = false;
        self.hook("discard.index_updated");
        self.inner.cache.discard_file(node.id)
    }

    /// Write a consistent copy of the published catalog state (namespace and remote part
    /// records, without local cache/queue state or pending changes) to `dest`, which must not
    /// exist. Returns when the copy was taken (ms); see [`Volume::set_snapshot_floor`].
    pub fn export_catalog(&self, dest: &Path) -> Result<i64> {
        self.inner.db.export_to(dest)
    }

    /// Export the published catalog and return a stable identity for its visible namespace and
    /// live remote content. The identity deliberately excludes retention-clock changes.
    pub fn export_catalog_with_fingerprint(&self, dest: &Path) -> Result<(i64, [u8; 32])> {
        self.inner.db.export_to_with_fingerprint(dest)
    }

    /// [`Volume::export_catalog_with_fingerprint`] plus the saved-content identity, which
    /// ignores access times (see [`catalog_identity`]).
    pub fn export_catalog_with_identities(&self, dest: &Path) -> Result<(i64, [u8; 32], [u8; 32])> {
        self.inner.db.export_to_with_identities(dest)
    }

    /// Tell the volume when the oldest remote catalog snapshot that is still retained was
    /// taken (the value `export_catalog` returned for it), or `None` if there is none. A part
    /// that became obsolete at or after that time may still be referenced by a snapshot, so it
    /// is not deleted remotely until the floor moves past it.
    pub fn set_snapshot_floor(&self, floor_ms: Option<i64>) -> Result<()> {
        self.inner.db.tx(|c| {
            match floor_ms {
                Some(v) => c.execute(
                    "INSERT INTO meta(key, value) VALUES ('snapshot_floor_ms', ?1)
                     ON CONFLICT(key) DO UPDATE SET value = ?1",
                    [v],
                )?,
                None => c.execute("DELETE FROM meta WHERE key = 'snapshot_floor_ms'", [])?,
            };
            Ok(())
        })
    }

    pub fn retry_failed(&self) -> Result<u64> {
        self.inner.queue.retry_failed()
    }

    /// When the next [`Volume::run_uploads`] has something to take (unix milliseconds; a time
    /// already past means now). `None`: nothing is waiting to be sent.
    pub fn next_upload_due(&self) -> Result<Option<i64>> {
        self.inner.queue.next_due()
    }

    pub fn upload_state(&self, path: &str) -> Result<Option<JobInfo>> {
        self.inner.queue.job(self.resolve(path)?.id)
    }

    /// Total size of the files stored on the drive; cheap enough for every free-space query.
    pub fn used_bytes(&self) -> Result<u64> {
        self.inner.catalog.used_bytes()
    }

    pub fn stats(&self) -> Result<VolumeStats> {
        let queue = self.inner.queue.stats()?;
        let cache = self.inner.cache.stats()?;
        let (in_flight, staged_remote) = self.inner.db.with(|c| {
            let sum = |sql: &str| -> Result<u64> {
                Ok(c.query_row(sql, [], |r| r.get::<_, i64>(0))? as u64)
            };
            Ok((
                sum("SELECT COALESCE(SUM(len), 0) FROM upload_attempts WHERE dispatched = 1")?,
                sum("SELECT COALESCE(SUM(len), 0) FROM parts WHERE state = 'staged'")?,
            ))
        })?;
        let (wrote_cache, wrote_staging) = self.inner.cache.written_bytes()?;
        Ok(VolumeStats {
            storage: StorageDiagnostics {
                read_cache_bytes: cache.clean_bytes,
                upload_queue_bytes: cache.dirty_bytes,
                pending_confirmation_bytes: in_flight,
                staged_remote_bytes: staged_remote,
                confirmed_bytes: queue.confirmed_bytes,
                local_write_read_cache_bytes: wrote_cache,
                local_write_staging_bytes: wrote_staging,
            },
            queue,
            cache,
            ram_only_files: self.inner.queue.ram_only()?.0,
            direct_copies: self.direct_copies(),
        })
    }

    /// Free the local read cache and return the bytes freed. Only clean blocks (already
    /// confirmed on the remote) are dropped; dirty, RAM-staged and queued data stays, and
    /// dropped files are downloaded again on the next read.
    pub fn clear_read_cache(&self) -> Result<u64> {
        self.inner.cache.clear_clean()
    }

    /// Keep at most `bytes` of published files cached, from now on and at once; returns the
    /// bytes freed.
    pub fn set_read_cache_limit(&self, bytes: u64) -> Result<u64> {
        self.inner.cache.set_clean_limit(bytes)
    }

    /// Bring the read cache back within its limit, which confirmed uploads may pass.
    pub fn trim_read_cache(&self) -> Result<u64> {
        self.inner.cache.trim_clean()
    }

    /// Drop cached files not opened within `cache_retention`; returns the bytes freed.
    pub fn expire_read_cache(&self) -> Result<u64> {
        self.expire_read_cache_at(now_ms())
    }

    /// [`Volume::expire_read_cache`] with the caller's clock (ms since the Unix epoch).
    pub fn expire_read_cache_at(&self, now_ms: i64) -> Result<u64> {
        let Some(retention) = self.inner.cfg.cache_retention else {
            return Ok(0);
        };
        let age = i64::try_from(retention.as_millis()).unwrap_or(i64::MAX);
        self.inner.cache.expire_clean(now_ms.saturating_sub(age))
    }

    /// Persist the local-write counters now (they are also saved when the volume is dropped
    /// and whenever an upload finishes).
    pub fn flush_counters(&self) -> Result<()> {
        self.inner.cache.flush_counters()
    }
}

/// Is there a catalog in `root`? An empty file is what a power loss can leave behind: it holds no
/// drive, so it counts as absent. Ask this before [`Db::open`], which would make it a valid one.
/// A failed lookup is an error, not "no": callers replace or remove what they do not find.
pub fn try_holds_a_catalog(root: &Path) -> std::io::Result<bool> {
    match std::fs::metadata(root.join("catalog.db")) {
        Ok(file) => Ok(file.is_file() && file.len() > 0),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// The name this PC syncs as, from the catalog stored in `root`, while the volume is not open.
/// `None` without one, and for a catalog from a backup that has not joined sync yet: the name
/// in it is the PC's that saved it.
pub fn sync_owner(root: &Path) -> Result<Option<String>> {
    if !try_holds_a_catalog(root)? {
        return Ok(None);
    }
    Db::open(&root.join("catalog.db"))?.with(|c| {
        Ok(c.query_row(
            "SELECT value FROM meta_text WHERE key = 'sync_device'
             AND NOT EXISTS (SELECT 1 FROM meta WHERE key = 'sync_join_node_floor')",
            [],
            |r| r.get(0),
        )
        .optional()?)
    })
}

/// Does the volume stored in `root` still hold data that is not confirmed remotely: an upload
/// job that has not finished (queued, failed or unverified) or dirty cache data? Reads the
/// catalog only, so it works while the volume is not open. No catalog means nothing pending.
pub fn has_unconfirmed_local_data(root: &Path) -> Result<bool> {
    let db_path = root.join("catalog.db");
    if !try_holds_a_catalog(root)? {
        return Ok(false);
    }
    let db = Db::open(&db_path)?;
    db.with(|c| {
        let pending: i64 = c.query_row(
            "SELECT (SELECT COUNT(*) FROM upload_jobs WHERE state <> 'remote_confirmed')
                  + (SELECT COUNT(*) FROM cache_entries WHERE dirty = 1)",
            [],
            |r| r.get(0),
        )?;
        Ok(pending > 0)
    })
}

/// Does the volume stored in `root` show any file with content, remote or still waiting to
/// upload? Works while the volume is not open. Without a catalog nothing is known, so `true`.
pub fn has_stored_data(root: &Path) -> Result<bool> {
    if !try_holds_a_catalog(root)? || has_unconfirmed_local_data(root)? {
        return Ok(true);
    }
    Db::open(&root.join("catalog.db"))?.with(|c| {
        Ok(c.query_row(
            "SELECT EXISTS(SELECT 1 FROM parts p JOIN nodes n ON n.id = p.node
              WHERE n.deleted = 0 AND p.state IN ('live', 'staged'))",
            [],
            |r| r.get(0),
        )?)
    })
}

/// `(node, stored bytes)` of each file with parts that only the drive's key can read.
pub fn encrypted_files(root: &Path) -> Result<Vec<(NodeId, u64)>> {
    Db::open(&root.join("catalog.db"))?.with(|c| {
        let mut statement = c.prepare(
            "SELECT n.id, SUM(p.len) FROM parts p JOIN nodes n ON n.id = p.node
             WHERE n.deleted = 0 AND p.state IN ('live', 'staged') AND p.overhead > 0
             GROUP BY n.id",
        )?;
        let rows = statement.query_map([], |r| {
            Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    })
}

/// Delete the [`encrypted_files`] of a drive that is not open.
pub fn delete_encrypted_files(root: &Path) -> Result<()> {
    let files = encrypted_files(root)?;
    let catalog = Catalog::new(Db::open(&root.join("catalog.db"))?);
    for (node, _) in files {
        catalog.delete(node)?;
    }
    Ok(())
}

/// Identity of the catalog stored in `root`, as a snapshot of it would carry (see
/// [`Volume::export_catalog_with_identities`]), computed while the volume is not open. Access
/// times are left out: reading files is not a change worth saving.
/// `None` when there is nothing to save: no catalog, or no file or folder was ever created.
pub fn catalog_identity(root: &Path) -> Result<Option<[u8; 32]>> {
    let db_path = root.join("catalog.db");
    if !try_holds_a_catalog(root)? {
        return Ok(None);
    }
    let db = Db::open(&db_path)?;
    let nodes: i64 = db
        .with(|c| Ok(c.query_row("SELECT COUNT(*) FROM nodes WHERE id <> 1", [], |r| r.get(0))?))?;
    if nodes == 0 {
        return Ok(None);
    }
    let copy = root.join("identity-check.db");
    let _ = std::fs::remove_file(&copy);
    let out = db.export_to_with_identities(&copy);
    let _ = std::fs::remove_file(&copy);
    Ok(Some(out?.2))
}

/// One transaction: staged parts become the live version, old live parts become obsolete
/// (remote deletion happens later), the cache entry turns clean, the job is confirmed.
fn publish(c: &Connection, id: NodeId, base: u64, size: u64, nparts: u32) -> Result<()> {
    let new = base + 1;
    let obsolete_at = next_retention_timestamp_tx(c)?;
    c.execute(
        "UPDATE parts SET state = 'obsolete', obsolete_at = ?2 WHERE node = ?1 AND state = 'live'",
        (id as i64, obsolete_at),
    )?;
    let live = c.execute(
        "UPDATE parts SET state = 'live' WHERE node = ?1 AND version = ?2 AND state = 'staged'",
        (id as i64, new as i64),
    )?;
    if live != nparts as usize {
        return Err(CoreError::Integrity(format!(
            "expected {nparts} staged parts, found {live}"
        )));
    }
    c.execute(
        "UPDATE nodes SET version = ?1 WHERE id = ?2",
        (new as i64, id as i64),
    )?;
    let blocks = clean_blocks(c, id, new, size)?;
    Cache::mark_clean_tx(c, id, new, &blocks)?;
    Queue::confirm_tx(c, id, size)
}

/// `(file offset, length)` of the blocks of the live parts of `version` that the local file
/// holds in full: every residency block they touch is resident (or past the end of the file).
fn clean_blocks(c: &Connection, id: NodeId, version: u64, size: u64) -> Result<Vec<(u64, u64)>> {
    let res_block: i64 = c
        .query_row(
            "SELECT res_block FROM cache_entries WHERE node = ?1",
            [id as i64],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0);
    if res_block <= 0 {
        return Ok(Vec::new());
    }
    let r = res_block as u64;
    let resident: std::collections::HashSet<u64> = c
        .prepare("SELECT blk FROM dirty_blocks WHERE node = ?1")?
        .query_map([id as i64], |row| row.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|b| b as u64)
        .collect();
    let mut out = Vec::new();
    for p in parts_in(c, id, version, "live", 0, u64::MAX)? {
        for k in 0..p.nblocks() {
            let (off, len) = (p.offset + k * p.block_size, p.block_len(k));
            let held =
                (off / r..=(off + len - 1) / r).all(|b| resident.contains(&b) || b * r >= size);
            if held {
                out.push((off, len));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
