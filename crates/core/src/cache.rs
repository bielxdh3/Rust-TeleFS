//! Persistent staging cache: one sparse file per node, accounting in SQLite.
//!
//! Dirty data (not yet confirmed remotely) is never evicted; only clean data is dropped,
//! least recently used first. When dirty data alone would exceed the limit the write fails
//! with [`CoreError::NoSpace`].
//!
//! Callers serialize operations on the same node (see `volume`); the cache itself only
//! guarantees that accounting and eviction across nodes are consistent.

use crate::catalog::NodeId;
use crate::db::{Db, next_retention_timestamp_tx, now_ms};
use crate::error::{CoreError, Result};
use crate::fsio::{read_zero_filled, write_all_at};
use crate::stream::WriteBufferStats;
use rusqlite::{Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

mod budget;
pub use budget::{RamBudget, RamBudgetReservation};

/// Platform help for sparse cache files, supplied by the application (the core calls no OS
/// API). Without it files are plain: gaps cost disk space on some file systems and released
/// blocks keep their bytes on disk until the file goes away.
pub trait SparseFiles: Send + Sync + std::fmt::Debug {
    /// Make a new file sparse, so that gaps reserve nothing.
    fn mark_sparse(&self, file: &File) -> std::io::Result<()>;
    /// Give the disk space of `[off, off + len)` back; the range reads as zeros afterwards.
    /// `false` when that is not possible.
    fn punch_hole(&self, file: &File, off: u64, len: u64) -> std::io::Result<bool>;
    /// Disk space the file really occupies (diagnostics and tests).
    fn allocated_size(&self, file: &File) -> std::io::Result<Option<u64>>;
    /// Turn the file system's own transparent compression on or off: the file reads and writes
    /// as before. Does nothing where there is none.
    fn set_compressed(&self, _file: &File, _on: bool) -> std::io::Result<()> {
        Ok(())
    }
}

/// The portable fallback: nothing is marked and nothing is released.
#[derive(Debug, Clone, Copy, Default)]
pub struct PlainFiles;

impl SparseFiles for PlainFiles {
    fn mark_sparse(&self, _file: &File) -> std::io::Result<()> {
        Ok(())
    }
    fn punch_hole(&self, _file: &File, _off: u64, _len: u64) -> std::io::Result<bool> {
        Ok(false)
    }
    fn allocated_size(&self, _file: &File) -> std::io::Result<Option<u64>> {
        Ok(None)
    }
}

const QUARANTINE: &str = "quarantine";
const QUARANTINE_DAYS: u64 = 7;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheEntry {
    /// Written since the last fsync (see `Cache::mark_unsynced`).
    pub unsynced: bool,
    pub dirty: bool,
    /// Dirty bytes are held only in the process RAM staging buffer.
    pub volatile: bool,
    /// Resident bytes when dirty (see [`Cache::mark_resident`]), sum of cached block lengths
    /// when clean.
    pub bytes: u64,
    pub version: u64,
    /// Dirty only: the published content stays visible below this length until it is
    /// overwritten (a truncate lowers it, so cut-off data never reappears).
    pub base_len: u64,
    /// Dirty only: modification time of the last published version.
    pub base_mtime: i64,
    /// Dirty only: residency block size (0 = the whole file is resident, older builds).
    pub res_block: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheStats {
    pub limit: u64,
    pub used: u64,
    pub dirty_bytes: u64,
    /// Bytes of clean (read cache) blocks.
    pub clean_bytes: u64,
}

/// Grows `block` to `len` zero bytes with bulk copies. `Vec::resize` writes one checked byte at a
/// time in a debug build, which made every staged write crawl there.
fn zero_extend(block: &mut Vec<u8>, len: usize) {
    static ZEROS: [u8; 4096] = [0; 4096];
    while block.len() < len {
        block.extend_from_slice(&ZEROS[..ZEROS.len().min(len - block.len())]);
    }
}

struct MemoryStaging {
    blocks: HashMap<(NodeId, u64), Vec<u8>>,
    bytes: u64,
    limit: u64,
    /// The RAM shared with the other volumes, charged with `bytes` as well as `limit`.
    budget: Option<Arc<RamBudget>>,
    stats: Arc<WriteBufferStats>,
}

#[cfg(test)]
type CacheTestHook = Arc<dyn Fn(&'static str) + Send + Sync>;

impl MemoryStaging {
    fn new(stats: Arc<WriteBufferStats>, limit: u64, budget: Option<Arc<RamBudget>>) -> Self {
        Self {
            blocks: HashMap::new(),
            bytes: 0,
            limit,
            budget,
            stats,
        }
    }

    fn set_block(
        &mut self,
        key: (NodeId, u64),
        len: usize,
        initial: Option<Vec<u8>>,
    ) -> Result<()> {
        if let Some(block) = self.blocks.get_mut(&key) {
            let old_capacity = block.capacity() as u64;
            let projected = self.bytes - old_capacity + old_capacity.max(len as u64);
            if projected > self.limit {
                return Err(CoreError::NoSpace);
            }
            if len < block.len() {
                block.truncate(len);
                block.shrink_to_fit();
            } else if len > block.len() {
                let old_len = block.len();
                block
                    .try_reserve_exact(len - old_len)
                    .map_err(|_| CoreError::NoSpace)?;
                zero_extend(block, len);
            }
            self.bytes = self.bytes - old_capacity + block.capacity() as u64;
            self.stats.set_staging_bytes(self.bytes);
            return Ok(());
        }

        if self.bytes.saturating_add(len as u64) > self.limit {
            return Err(CoreError::NoSpace);
        }
        let mut block = Vec::new();
        block
            .try_reserve_exact(len)
            .map_err(|_| CoreError::NoSpace)?;
        zero_extend(&mut block, len);
        if self.bytes.saturating_add(block.capacity() as u64) > self.limit {
            return Err(CoreError::NoSpace);
        }
        if let Some(initial) = initial {
            let n = len.min(initial.len());
            block[..n].copy_from_slice(&initial[..n]);
        }
        self.bytes += block.capacity() as u64;
        self.blocks.insert(key, block);
        self.stats.set_staging_bytes(self.bytes);
        Ok(())
    }

    fn remove_node(&mut self, node: NodeId) {
        let keys: Vec<_> = self
            .blocks
            .keys()
            .filter(|(id, _)| *id == node)
            .copied()
            .collect();
        for key in keys {
            self.remove_block(key);
        }
    }

    /// The RAM that keeping `blocks` in memory takes beyond what they hold, with the file at
    /// `size`: the amount the shared budget is asked for before any of them moves.
    fn growth(&self, node: NodeId, block_size: u64, size: u64, blocks: &[u64]) -> u64 {
        blocks.iter().fold(0, |grown, &block| {
            let start = block * block_size;
            let len = block_size.min(size.saturating_sub(start));
            let held = self
                .blocks
                .get(&(node, block))
                .map_or(0, |bytes| bytes.capacity() as u64);
            grown + len.saturating_sub(held)
        })
    }

    /// Give `bytes` of this volume's blocks back: to its own count and to the shared budget.
    fn release_bytes(&mut self, bytes: u64) {
        self.bytes -= bytes;
        if let Some(budget) = &self.budget {
            budget.release_staging(bytes);
        }
        self.stats.set_staging_bytes(self.bytes);
    }

    fn remove_block(&mut self, key: (NodeId, u64)) {
        if let Some(block) = self.blocks.remove(&key) {
            self.release_bytes(block.capacity() as u64);
        }
    }

    /// Give back an explicit set of blocks and notify shared-budget waiters after all of them
    /// have left RAM.
    fn remove_blocks(&mut self, node: NodeId, blocks: &[u64]) {
        let released = blocks
            .iter()
            .filter_map(|block| self.blocks.remove(&(node, *block)))
            .map(|block| block.capacity() as u64)
            .sum::<u64>();
        if released > 0 {
            self.bytes -= released;
            if let Some(budget) = &self.budget {
                budget.release_staging(released);
            }
            self.stats.set_staging_bytes(self.bytes);
        }
    }
}

impl Drop for MemoryStaging {
    /// The blocks go with the volume: their RAM is no longer held against the shared budget.
    fn drop(&mut self) {
        if let Some(budget) = &self.budget {
            budget.release_staging(self.bytes);
        }
    }
}

/// Read a dirty block from RAM when present, or from the cache file when it was written there.
/// A block that was never written is a gap in the file and reads as zeros (F11).
#[derive(Clone)]
pub(crate) struct MemoryReader {
    node: NodeId,
    block_size: u64,
    path: PathBuf,
    staging: Arc<Mutex<MemoryStaging>>,
    /// The written blocks. Only these may be missing from RAM and be read from the file: a block
    /// missing from both is lost data, not a gap.
    resident: HashSet<u64>,
}

impl MemoryReader {
    pub(crate) fn read_range(&self, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
        let mut out = vec![0; len];
        let end = offset + len as u64;
        let staging = self.staging.lock().unwrap_or_else(PoisonError::into_inner);
        let mut file = None;
        let mut pos = offset;
        while pos < end {
            let block = pos / self.block_size;
            let block_start = block * self.block_size;
            let stop = end.min(block_start + self.block_size);
            let within = (pos - block_start) as usize;
            let n = (stop - pos) as usize;
            if let Some(bytes) = staging.blocks.get(&(self.node, block)) {
                if within + n > bytes.len() {
                    return Err(std::io::Error::new(
                        ErrorKind::UnexpectedEof,
                        "RAM staging block is shorter than the requested range",
                    ));
                }
                out[(pos - offset) as usize..(stop - offset) as usize]
                    .copy_from_slice(&bytes[within..within + n]);
            } else if self.resident.contains(&block) {
                // Written, but not in RAM: its bytes went to the cache file. A missing file fails
                // the read rather than reading as zeros.
                if file.is_none() {
                    file = Some(OpenOptions::new().read(true).open(&self.path)?);
                }
                let bytes = read_zero_filled(file.as_ref().expect("opened above"), pos, n)?;
                out[(pos - offset) as usize..(stop - offset) as usize].copy_from_slice(&bytes);
            }
            // Otherwise the block was never written: `out` already holds its zeros.
            pos = stop;
        }
        Ok(out)
    }
}

/// Free and total bytes of the disk holding the cache folder, read live.
#[derive(Clone)]
pub struct FreeSpace(Arc<dyn Fn() -> Option<(u64, u64)> + Send + Sync>);

impl FreeSpace {
    pub fn new(f: impl Fn() -> Option<(u64, u64)> + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }

    /// `(free, total)` in bytes, or `None` when the disk cannot be asked.
    pub fn get(&self) -> Option<(u64, u64)> {
        (self.0)()
    }
}

impl std::fmt::Debug for FreeSpace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FreeSpace")
    }
}

pub struct Cache {
    db: Db,
    dir: PathBuf,
    limit: u64,
    /// Cap on resident dirty bytes (the write queue), apart from the shared `limit`.
    staging_limit: AtomicU64,
    /// See [`Cache::set_clean_limit`].
    clean_limit: AtomicU64,
    /// Share (percent) of the cache disk that dirty data must leave free, and how to ask the disk.
    disk_reserve: Option<(u8, FreeSpace)>,
    /// The last dirty reservation was refused because it would cut into the disk reserve.
    reserve_blocked: AtomicBool,
    /// Clean blocks are only stored while the read cache is enabled.
    read_cache: bool,
    sparse: std::sync::Arc<dyn SparseFiles>,
    fsyncs: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Bytes written locally since the last [`Cache::flush_counters`].
    wrote_read_cache: std::sync::atomic::AtomicU64,
    wrote_staging: std::sync::atomic::AtomicU64,
    memory_staging: Option<Arc<Mutex<MemoryStaging>>>,
    /// Dirty data is staged in RAM. Otherwise `memory_staging` holds only direct copies.
    ram_mode: bool,
    memory_peak_bytes: AtomicU64,
    #[cfg(test)]
    test_hook: Mutex<Option<CacheTestHook>>,
}

fn is_pinned(c: &Connection, node: NodeId) -> Result<bool> {
    // shortcut: walks every marked folder per call; index the pinned set if marks reach ~100k files
    Ok(c.query_row(
        "SELECT ?1 IN (SELECT id FROM pinned_nodes)",
        [node as i64],
        |r| r.get(0),
    )?)
}

fn entry(c: &Connection, node: NodeId) -> Result<Option<CacheEntry>> {
    Ok(c.query_row(
        "SELECT dirty, bytes, version, unsynced, base_len, res_block, volatile, base_mtime FROM cache_entries WHERE node = ?1",
        [node as i64],
        |r| {
            Ok(CacheEntry {
                dirty: r.get::<_, i64>(0)? != 0,
                volatile: r.get::<_, i64>(6)? != 0,
                bytes: r.get::<_, i64>(1)? as u64,
                version: r.get::<_, i64>(2)? as u64,
                unsynced: r.get::<_, i64>(3)? != 0,
                base_len: r.get::<_, i64>(4)? as u64,
                res_block: r.get::<_, i64>(5)? as u64,
                base_mtime: r.get(7)?,
            })
        },
    )
    .optional()?)
}

fn block_cached(c: &Connection, node: NodeId, version: u64, off: u64) -> Result<bool> {
    Ok(c.query_row(
        "SELECT 1 FROM cache_blocks p JOIN cache_entries e ON e.node = p.node
         WHERE p.node = ?1 AND p.off = ?2 AND e.version = ?3 AND e.dirty = 0",
        (node as i64, off as i64, version as i64),
        |_| Ok(()),
    )
    .optional()?
    .is_some())
}

/// The clean bytes of the marked files but `?1`, which the size limits do not count. The join
/// starts from the marks, so without any it reads no entry.
macro_rules! pinned_clean_bytes {
    () => {
        "(SELECT COALESCE(SUM(cache_entries.bytes), 0) FROM pinned_nodes CROSS JOIN cache_entries
          ON cache_entries.node = pinned_nodes.id
          WHERE cache_entries.dirty = 0 AND cache_entries.node <> ?1)"
    };
}

/// Read on every write of every file: the bytes of all the entries but `?1`'s.
const OTHERS_BYTES: &str = concat!(
    "SELECT bytes - COALESCE((SELECT bytes FROM cache_entries WHERE node = ?1), 0) - ",
    pinned_clean_bytes!(),
    " FROM cache_totals WHERE id = 1"
);
const OTHERS_DIRTY_BYTES: &str = "SELECT dirty - COALESCE(
    (SELECT bytes FROM cache_entries WHERE node = ?1 AND dirty = 1), 0)
    FROM cache_totals WHERE id = 1";
const OTHERS_CLEAN_BYTES: &str = concat!(
    "SELECT bytes - dirty - COALESCE(
        (SELECT bytes FROM cache_entries WHERE node = ?1 AND dirty = 0), 0) - ",
    pinned_clean_bytes!(),
    " FROM cache_totals WHERE id = 1"
);

impl Cache {
    /// Open the cache directory, dropping stray files and clean entries whose file is gone.
    pub fn open(db: Db, dir: PathBuf, limit: u64) -> Result<Self> {
        std::fs::create_dir_all(&dir)?;
        let cache = Self {
            db,
            dir,
            limit,
            staging_limit: AtomicU64::new(u64::MAX),
            clean_limit: AtomicU64::new(u64::MAX),
            disk_reserve: None,
            reserve_blocked: AtomicBool::new(false),
            read_cache: true,
            sparse: std::sync::Arc::new(PlainFiles),
            fsyncs: Default::default(),
            wrote_read_cache: Default::default(),
            wrote_staging: Default::default(),
            memory_staging: None,
            ram_mode: false,
            memory_peak_bytes: Default::default(),
            #[cfg(test)]
            test_hook: Mutex::new(None),
        };
        cache.purge_quarantine();
        let on_disk: HashSet<String> = std::fs::read_dir(&cache.dir)?
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .collect();
        cache.db.tx(|c| {
            let nodes: Vec<(i64, bool)> = c
                .prepare("SELECT node, dirty FROM cache_entries")?
                .query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0)))?
                .collect::<rusqlite::Result<_>>()?;
            let known: HashSet<String> = nodes
                .iter()
                .map(|(n, _)| cache.file_name(*n as u64))
                .collect();
            for stray in on_disk.difference(&known) {
                if stray != QUARANTINE && stray != crate::volume::PREVIEW_DIR {
                    let _ = cache.quarantine(stray); // best effort: retried at the next open
                }
            }
            for (n, dirty) in nodes {
                if !dirty && !on_disk.contains(&cache.file_name(n as u64)) {
                    cache.drop_entry(c, n as u64)?;
                }
            }
            Ok(())
        })?;
        Ok(cache)
    }

    /// Keep a file nobody claims instead of deleting it: after a power loss it may hold the
    /// only copy of data whose bookkeeping was not yet durable. Returns whether it moved.
    fn quarantine(&self, name: &str) -> bool {
        let dir = self.dir.join(QUARANTINE);
        std::fs::create_dir_all(&dir).is_ok()
            && std::fs::rename(
                self.dir.join(name),
                dir.join(format!("{name}.{}", now_ms())),
            )
            .is_ok()
    }

    /// Delete quarantined files older than [`QUARANTINE_DAYS`].
    fn purge_quarantine(&self) {
        let Ok(items) = std::fs::read_dir(self.dir.join(QUARANTINE)) else {
            return;
        };
        let limit = std::time::Duration::from_secs(QUARANTINE_DAYS * 24 * 3600);
        for item in items.flatten() {
            let old = item
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > limit));
            if old {
                let _ = std::fs::remove_file(item.path());
            }
        }
    }

    pub fn limit(&self) -> u64 {
        self.limit
    }

    /// Dirty data on disk may fill it only until `percent` of the disk is free; asked live, so
    /// writes wait at the reserve instead of failing.
    pub fn with_disk_reserve(mut self, percent: u8, space: FreeSpace) -> Self {
        self.disk_reserve = (percent > 0).then_some((percent, space));
        self
    }

    /// Whether the last dirty reservation was refused by the disk's free-space reserve: writers
    /// then wait for room to appear (an upload finishing, the user deleting something) instead
    /// of failing.
    pub fn at_disk_reserve(&self) -> bool {
        self.reserve_blocked.load(Ordering::Relaxed)
    }

    /// Cap the resident dirty bytes, independently of the shared limit.
    pub fn with_staging_limit(self, limit: u64) -> Self {
        self.staging_limit.store(limit, Ordering::Relaxed);
        self
    }

    /// Change the dirty staging cap of a mounted volume. Existing dirty bytes stay resident even
    /// if the new cap is lower; future reservations use the new value.
    pub fn set_staging_limit(&self, limit: u64) {
        if let Some(staging) = self.memory_staging.as_ref().filter(|_| self.ram_mode) {
            let mut staging = staging.lock().unwrap_or_else(PoisonError::into_inner);
            staging.limit = limit;
            self.staging_limit.store(limit, Ordering::Relaxed);
        } else {
            self.staging_limit.store(limit, Ordering::Relaxed);
        }
    }

    #[cfg(test)]
    pub(crate) fn set_test_hook(&self, hook: impl Fn(&'static str) + Send + Sync + 'static) {
        *self
            .test_hook
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(hook));
    }

    fn test_hook(&self, point: &'static str) {
        #[cfg(test)]
        let hook = self
            .test_hook
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        #[cfg(test)]
        if let Some(hook) = hook {
            hook(point);
        }
        #[cfg(not(test))]
        let _ = point;
    }

    /// Keep dirty write blocks in a bounded RAM store instead of the cache file.
    pub(crate) fn with_memory_staging(
        mut self,
        stats: Arc<WriteBufferStats>,
        budget: Option<Arc<RamBudget>>,
    ) -> Self {
        self.memory_staging = Some(Arc::new(Mutex::new(MemoryStaging::new(
            stats,
            self.staging_limit(),
            budget,
        ))));
        self.ram_mode = true;
        self
    }

    /// For a drive that stages on disk: RAM for the blocks of direct copies alone. Their part
    /// slots bound it, not the disk's staging limit nor the write buffer's budget.
    pub(crate) fn with_direct_staging(mut self, stats: Arc<WriteBufferStats>) -> Self {
        self.memory_staging = Some(Arc::new(Mutex::new(MemoryStaging::new(
            stats,
            u64::MAX,
            None,
        ))));
        self
    }

    /// Keep the blocks of the new dirty entry of `node` in RAM, on a drive that stages on disk.
    /// Only before its first block is written.
    pub(crate) fn hold_in_ram(&self, node: NodeId) -> Result<()> {
        self.db.tx(|c| {
            c.execute(
                "UPDATE cache_entries SET volatile = 1 WHERE node = ?1 AND dirty = 1",
                [node as i64],
            )?;
            Ok(())
        })?;
        match std::fs::remove_file(self.dir.join(self.file_name(node))) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    pub fn memory_staging_enabled(&self) -> bool {
        self.ram_mode
    }

    /// Whether other volumes hold RAM that keeps `need` more bytes of this volume out of the
    /// shared budget: a writer refused for room may then wait for their uploads, which free that
    /// RAM, instead of failing. Not when this volume is at its own staging limit, since no other
    /// volume's uploads free that.
    pub(crate) fn ram_held_elsewhere(&self, need: u64) -> bool {
        let Some(staging) = self.memory_staging.as_ref().filter(|_| self.ram_mode) else {
            return false;
        };
        let staging = staging.lock().unwrap_or_else(PoisonError::into_inner);
        let own_room = staging.bytes.saturating_add(need) <= staging.limit;
        staging.budget.as_ref().is_some_and(|budget| {
            let used = budget.staging_used();
            own_room && used > staging.bytes && used.saturating_add(need) > budget.staging_limit()
        })
    }

    /// Register for shared-budget releases before a refused write makes its final reservation
    /// retry. `watch` remembers a change until it is observed, closing the check/wait race.
    pub(crate) fn ram_release_listener(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        let staging = self.memory_staging.as_ref().filter(|_| self.ram_mode)?;
        staging
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .budget
            .as_ref()
            .map(|budget| budget.releases())
    }

    /// Probe the same all-or-nothing reservation as `sync_staging`, then return it immediately.
    /// The caller retries the write step if room exists; the real reservation still happens
    /// there, under the staging lock.
    pub(crate) fn ram_reservation_fits(&self, need: u64) -> bool {
        let Some(staging) = self.memory_staging.as_ref().filter(|_| self.ram_mode) else {
            return false;
        };
        let staging = staging.lock().unwrap_or_else(PoisonError::into_inner);
        if staging.bytes.saturating_add(need) > staging.limit {
            return false;
        }
        let Some(budget) = &staging.budget else {
            return true;
        };
        budget.probe_staging_reservation(need)
    }

    /// The RAM that making `added` blocks resident takes with the file at `size`: the amount the
    /// shared budget is asked for when they are made resident. Zero without RAM staging.
    pub(crate) fn ram_growth(&self, node: NodeId, size: u64, added: &[u64]) -> Result<u64> {
        let Some(staging) = &self.memory_staging else {
            return Ok(0);
        };
        let Some(entry) = self
            .entry(node)?
            .filter(|entry| entry.dirty && entry.volatile)
        else {
            return Ok(0);
        };
        let block_size = entry.res_block.max(1);
        let mut blocks = self.resident_all(node)?;
        blocks.extend_from_slice(added);
        blocks.sort_unstable();
        blocks.dedup();
        let staging = staging.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(staging.growth(node, block_size, size, &blocks))
    }

    /// Additional durable dirty bytes a failed residency operation would account for.
    pub(crate) fn dirty_growth(&self, node: NodeId, size: u64, added: &[u64]) -> Result<u64> {
        let Some(entry) = self.entry(node)?.filter(|entry| entry.dirty) else {
            return Ok(0);
        };
        let block_size = entry.res_block.max(1);
        let mut blocks = self.resident_all(node)?;
        blocks.extend_from_slice(added);
        blocks.sort_unstable();
        blocks.dedup();
        let projected = blocks.iter().fold(0u64, |bytes, &block| {
            bytes.saturating_add(
                block_size.min(size.saturating_sub(block.saturating_mul(block_size))),
            )
        });
        Ok(projected.saturating_sub(entry.bytes))
    }

    /// Whether a retry can be accounted without first freeing dirty or clean cache bytes.
    /// `dirty_growth` comes from the same resident block set that a refused write would add.
    pub(crate) fn dirty_reservation_fits(&self, node: NodeId, dirty_growth: u64) -> Result<bool> {
        let (dirty, used, clean_other) = self.db.with(|c| {
            let dirty: i64 = c.query_row(
                "SELECT COALESCE(SUM(bytes), 0) FROM cache_entries WHERE dirty = 1",
                [],
                |row| row.get(0),
            )?;
            let used: i64 = c.query_row(
                "SELECT COALESCE(SUM(bytes), 0) FROM cache_entries
                 WHERE dirty = 1 OR node NOT IN (SELECT id FROM pinned_nodes)",
                [],
                |row| row.get(0),
            )?;
            let clean_other: i64 = c.query_row(
                "SELECT COALESCE(SUM(bytes), 0) FROM cache_entries
                 WHERE dirty = 0 AND node <> ?1
                   AND node NOT IN (SELECT id FROM pinned_nodes)",
                [node as i64],
                |row| row.get(0),
            )?;
            Ok((dirty as u64, used as u64, clean_other as u64))
        })?;
        if dirty.saturating_add(dirty_growth) > self.staging_limit() {
            return Ok(false);
        }
        let projected = used.saturating_add(dirty_growth);
        Ok(projected <= self.limit || projected.saturating_sub(self.limit) <= clean_other)
    }

    pub fn memory_staging_stats(&self) -> (u64, u64) {
        let bytes = self.memory_staging.as_ref().map_or(0, |staging| {
            staging.lock().unwrap_or_else(PoisonError::into_inner).bytes
        });
        (bytes, self.memory_peak_bytes.load(Ordering::Relaxed))
    }

    /// A reader of the node's dirty RAM blocks. `resident` lists the written blocks of the range
    /// the reader will cover (see [`MemoryReader`]).
    pub(crate) fn memory_reader(
        &self,
        node: NodeId,
        resident: HashSet<u64>,
    ) -> Result<MemoryReader> {
        let staging = self.memory_staging.clone().ok_or_else(|| {
            CoreError::Integrity("RAM staging was not enabled for this volume".into())
        })?;
        let entry = self
            .entry(node)?
            .filter(|entry| entry.dirty && entry.volatile)
            .ok_or_else(|| {
                CoreError::Integrity(format!("node {node} has no volatile dirty entry"))
            })?;
        let block_size = entry.res_block.max(1);
        Ok(MemoryReader {
            node,
            block_size,
            path: self.dir.join(self.file_name(node)),
            staging,
            resident,
        })
    }

    /// With `false` no clean block is ever stored: every read goes to the remote.
    pub fn with_read_cache(mut self, enabled: bool) -> Self {
        self.read_cache = enabled;
        self
    }

    pub fn with_sparse_files(mut self, sparse: std::sync::Arc<dyn SparseFiles>) -> Self {
        self.sparse = sparse;
        self
    }

    pub fn staging_limit(&self) -> u64 {
        self.staging_limit.load(Ordering::Relaxed)
    }

    pub fn read_cache_enabled(&self) -> bool {
        self.read_cache
    }

    /// Persist the byte counters accumulated since the last call (cumulative, kept in `meta`).
    /// An application-side estimate: a crash loses at most what was written since.
    pub fn flush_counters(&self) -> Result<()> {
        use std::sync::atomic::Ordering::Relaxed;
        let rc = self.wrote_read_cache.swap(0, Relaxed);
        let st = self.wrote_staging.swap(0, Relaxed);
        if rc == 0 && st == 0 {
            return Ok(());
        }
        self.db.with(|c| {
            for (key, v) in [
                ("local_write_read_cache_bytes", rc),
                ("local_write_staging_bytes", st),
            ] {
                c.execute(
                    "INSERT INTO meta(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = value + ?2",
                    (key, v as i64),
                )?;
            }
            Ok(())
        })
    }

    /// Cumulative bytes written locally: `(read cache, upload staging)`, flushed counters plus
    /// the ones still in memory.
    pub fn written_bytes(&self) -> Result<(u64, u64)> {
        use std::sync::atomic::Ordering::Relaxed;
        let (rc, st) = self.db.with(|c| {
            let get = |k: &str| -> Result<u64> {
                Ok(
                    c.query_row("SELECT value FROM meta WHERE key = ?1", [k], |r| {
                        r.get::<_, i64>(0)
                    })
                    .optional()?
                    .unwrap_or(0) as u64,
                )
            };
            Ok((
                get("local_write_read_cache_bytes")?,
                get("local_write_staging_bytes")?,
            ))
        })?;
        Ok((
            rc + self.wrote_read_cache.load(Relaxed),
            st + self.wrote_staging.load(Relaxed),
        ))
    }

    /// Transparent compression of the node's cache file. Best effort: on a disk without it, or
    /// with no file there, the copy stays as it is.
    pub fn set_compressed(&self, node: NodeId, on: bool) {
        let done = self
            .open_file(node, false)
            .and_then(|f| self.sparse.set_compressed(&f, on));
        if let Err(e) = done {
            tracing::debug!("compression of {node}: {e}");
        }
    }

    fn file_name(&self, node: NodeId) -> String {
        format!("{node:016x}.dat")
    }

    fn open_file(&self, node: NodeId, create: bool) -> std::io::Result<File> {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(create)
            .truncate(false)
            .open(self.dir.join(self.file_name(node)))
    }

    /// Number of fsyncs of cache files so far.
    pub fn fsync_count(&self) -> u64 {
        self.fsyncs.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Open the node's cache file for positional reads.
    pub fn open_read(&self, node: NodeId) -> Result<File> {
        self.open_file(node, false).map_err(|e| match e.kind() {
            ErrorKind::NotFound => {
                CoreError::Integrity(format!("cache file of node {node} is missing"))
            }
            _ => e.into(),
        })
    }

    pub fn entry(&self, node: NodeId) -> Result<Option<CacheEntry>> {
        self.db.with(|c| entry(c, node))
    }

    pub fn stats(&self) -> Result<CacheStats> {
        self.db.with(|c| {
            let (used, dirty): (i64, i64) = c.query_row(
                "SELECT COALESCE(SUM(bytes), 0), COALESCE(SUM(CASE WHEN dirty THEN bytes END), 0) FROM cache_entries",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            Ok(CacheStats {
                limit: self.limit,
                used: used as u64,
                dirty_bytes: dirty as u64,
                clean_bytes: (used - dirty) as u64,
            })
        })
    }

    /// Drop every clean (read cache) entry and return the bytes freed. Dirty and RAM-staged
    /// entries are never touched. Runs under the database lock like an eviction, so a reader
    /// that already opened a block keeps its bytes.
    pub fn clear_clean(&self) -> Result<u64> {
        self.db.with(|c| {
            let mut st = c.prepare(
                "SELECT node, bytes FROM cache_entries
                 WHERE dirty = 0 AND node NOT IN (SELECT id FROM pinned_nodes)",
            )?;
            let victims = st
                .query_map([], |r| {
                    Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            drop(st);
            let mut freed = 0;
            for (node, bytes) in victims {
                self.drop_entry(c, node)?;
                freed += bytes;
            }
            Ok(freed)
        })
    }

    /// Cap what is kept of published files (the read cache), apart from the shared `limit`.
    /// What is over it goes now; dirty and pinned entries are not counted or touched.
    pub fn set_clean_limit(&self, limit: u64) -> Result<u64> {
        self.clean_limit.store(limit, Ordering::Relaxed);
        self.trim_clean()
    }

    /// Drop the clean entries least recently used until they fit the clean limit; returns the
    /// bytes freed. Publishing turns dirty entries clean, so this is run after uploads too.
    pub fn trim_clean(&self) -> Result<u64> {
        let limit = self.clean_limit.load(Ordering::Relaxed);
        self.db.with(|c| {
            let victims = c
                .prepare(
                    "SELECT node, bytes FROM cache_entries
                     WHERE dirty = 0 AND node NOT IN (SELECT id FROM pinned_nodes)
                     ORDER BY last_access DESC, node DESC",
                )?
                .query_map([], |r| {
                    Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let (mut kept, mut freed) = (0u64, 0u64);
            for (node, bytes) in victims {
                if kept.saturating_add(bytes) <= limit {
                    kept += bytes;
                } else {
                    self.drop_entry(c, node)?;
                    freed += bytes;
                }
            }
            Ok(freed)
        })
    }

    /// Drop clean entries last opened before `cutoff_ms` and return the bytes freed. Dirty data
    /// is never touched.
    pub fn expire_clean(&self, cutoff_ms: i64) -> Result<u64> {
        self.db.with(|c| {
            let victims = c
                .prepare(
                    "SELECT node, bytes FROM cache_entries
                     WHERE dirty = 0 AND last_access < ?1
                       AND node NOT IN (SELECT id FROM pinned_nodes)",
                )?
                .query_map([cutoff_ms], |r| {
                    Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let mut freed = 0;
            for (node, bytes) in victims {
                self.drop_entry(c, node)?;
                freed += bytes;
            }
            Ok(freed)
        })
    }

    fn touch(c: &Connection, node: NodeId) -> Result<()> {
        c.execute(
            "UPDATE cache_entries SET last_access = ?1 WHERE node = ?2",
            (now_ms(), node as i64),
        )?;
        Ok(())
    }

    /// The file goes at once, even inside a transaction that may still roll back and bring the
    /// rows of a clean entry back. A clean entry without its file is therefore obsolete as a
    /// whole, and its file must never be recreated around those rows (they would read as zeros).
    pub(crate) fn drop_entry(&self, c: &Connection, node: NodeId) -> Result<()> {
        c.execute("DELETE FROM cache_blocks WHERE node = ?1", [node as i64])?;
        c.execute("DELETE FROM dirty_blocks WHERE node = ?1", [node as i64])?;
        c.execute("DELETE FROM cache_entries WHERE node = ?1", [node as i64])?;
        if let Some(staging) = &self.memory_staging {
            self.test_hook("drop.database_locked");
            staging
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove_node(node);
        }
        match std::fs::remove_file(self.dir.join(self.file_name(node))) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Set the accounted size of `node`, evicting clean entries of *other* nodes (LRU) if
    /// needed. Fails with `NoSpace`, evicting nothing, when that is not enough.
    fn account(
        &self,
        c: &Connection,
        node: NodeId,
        version: u64,
        dirty: bool,
        bytes: u64,
    ) -> Result<()> {
        let pinned = is_pinned(c, node)?;
        let others: i64 = c.query_row(OTHERS_BYTES, [node as i64], |r| r.get(0))?;
        let existing_volatile = entry(c, node)?
            .filter(|entry| entry.dirty)
            .map(|entry| entry.volatile);
        let volatile = dirty && existing_volatile.unwrap_or(self.ram_mode);
        // a direct copy on a drive that stages on disk: its bytes are in RAM, bounded by its
        // part slots, and take no room of the disk's
        let direct = volatile && !self.ram_mode;
        let staging_limit = self.staging_limit();
        if dirty && !direct && staging_limit != u64::MAX {
            let others_dirty: i64 = c.query_row(OTHERS_DIRTY_BYTES, [node as i64], |r| r.get(0))?;
            if others_dirty as u64 + bytes > staging_limit {
                return Err(CoreError::NoSpace);
            }
        }
        // Dirty data on disk must leave the reserve free. With no size limit the reserve also
        // bounds clean data, and clean files make way for either before anyone has to wait.
        let unlimited = self.limit == u64::MAX;
        let on_disk = !dirty || (!self.ram_mode && !volatile);
        let mut short_of_reserve = 0;
        if on_disk
            && (dirty || unlimited || pinned)
            && let Some((percent, space)) = &self.disk_reserve
            && let Some((free, total_disk)) = space.get()
        {
            let current: i64 = c
                .query_row(
                    "SELECT COALESCE(SUM(bytes), 0) FROM cache_entries WHERE node = ?1",
                    [node as i64],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            let growth = bytes.saturating_sub(current.max(0) as u64);
            let reserve = total_disk / 100 * u64::from(*percent);
            short_of_reserve = reserve.saturating_add(growth).saturating_sub(free);
            if dirty {
                let reclaimable: i64 = if unlimited {
                    c.query_row(OTHERS_CLEAN_BYTES, [node as i64], |r| r.get(0))?
                } else {
                    0
                };
                let blocked = short_of_reserve > reclaimable as u64;
                self.reserve_blocked.store(blocked, Ordering::Relaxed);
                if blocked {
                    return Err(CoreError::NoSpace);
                }
            }
        }
        // a marked file may go past the size limit; only the disk bounds it
        let over_limit = if (pinned && !dirty) || direct {
            0
        } else {
            (others as u64 + bytes).saturating_sub(self.limit)
        };
        let clean_limit = self.clean_limit.load(Ordering::Relaxed);
        let over_clean = if dirty || pinned || clean_limit == u64::MAX {
            0
        } else {
            let clean: i64 = c.query_row(OTHERS_CLEAN_BYTES, [node as i64], |r| r.get(0))?;
            (clean as u64 + bytes).saturating_sub(clean_limit)
        };
        let mut need = over_limit.max(short_of_reserve).max(over_clean);
        if need > 0 {
            let mut victims = Vec::new();
            let mut st = c.prepare(
                "SELECT node, bytes FROM cache_entries WHERE dirty = 0 AND node <> ?1
                 AND node NOT IN (SELECT id FROM pinned_nodes) ORDER BY last_access, node",
            )?;
            let mut rows = st.query([node as i64])?;
            while need > 0 {
                let Some(r) = rows.next()? else { break };
                victims.push(r.get::<_, i64>(0)? as u64);
                need = need.saturating_sub(r.get::<_, i64>(1)? as u64);
            }
            if need > 0 {
                return Err(CoreError::NoSpace);
            }
            drop(rows);
            drop(st);
            for v in victims {
                self.drop_entry(c, v)?;
            }
        }
        c.execute(
            // New dirty data starts out unsynced (its bytes have not been fsynced yet).
            "INSERT INTO cache_entries(node, dirty, bytes, version, last_access, unsynced, volatile)
             VALUES (?1, ?2, ?3, ?4, ?5, ?2, ?6)
             ON CONFLICT(node) DO UPDATE SET dirty = ?2, bytes = ?3, version = ?4, last_access = ?5,
                 unsynced = CASE WHEN ?2 = 1 AND cache_entries.dirty = 0 THEN 1 ELSE cache_entries.unsynced END,
                 volatile = ?6",
            (node as i64, dirty, bytes as i64, version as i64, now_ms(), volatile),
        )?;
        Ok(())
    }

    /// Is the block starting at file offset `off` cached for the published `version`?
    pub fn has_block(&self, node: NodeId, version: u64, off: u64) -> Result<bool> {
        self.db.with(|c| {
            let hit = block_cached(c, node, version, off)?;
            if hit {
                Self::touch(c, node)?;
            }
            Ok(hit)
        })
    }

    /// [`Cache::has_block`] for background checks: it does not count as a use of the entry.
    pub fn holds_block(&self, node: NodeId, version: u64, off: u64) -> Result<bool> {
        self.db.with(|c| block_cached(c, node, version, off))
    }

    /// Open the cache file to read the block of the published `version` that covers
    /// `[off, end)`, if that block is cached in full. The check and the open happen under
    /// the database lock, which evictions also hold, so the file opened is the one that was
    /// checked; once open, the handle keeps those bytes even if the entry is evicted later.
    /// Callers hold the node guard, so nothing rewrites the block meanwhile. `None` means
    /// it is not (or no longer) cached: fetch it from the remote.
    pub fn open_clean_block(
        &self,
        node: NodeId,
        version: u64,
        off: u64,
        end: u64,
    ) -> Result<Option<File>> {
        self.db.with(|c| {
            let hit = c
                .query_row(
                    "SELECT 1 FROM cache_blocks p JOIN cache_entries e ON e.node = p.node
                     WHERE p.node = ?1 AND p.off = ?2 AND e.version = ?3 AND e.dirty = 0",
                    (node as i64, off as i64, version as i64),
                    |_| Ok(()),
                )
                .optional()?
                .is_some();
            if !hit {
                return Ok(None);
            }
            let file = match self.open_file(node, false) {
                Ok(f) => f,
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    self.drop_entry(c, node)?; // see `drop_entry`
                    return Ok(None);
                }
                Err(e) => return Err(e.into()),
            };
            // a file shorter than the block would be read as invented zeros
            if file.metadata()?.len() < end {
                self.forget_clean_block(c, node, off, end)?;
                return Ok(None);
            }
            Self::touch(c, node)?;
            Ok(Some(file))
        })
    }

    /// The cache file does not hold the clean block `[off, end)` that the index names (F29): forget
    /// its row and its accounted bytes. The next fetch then stores the block again, instead of
    /// reporting it as cached while its bytes are missing.
    fn forget_clean_block(&self, c: &Connection, node: NodeId, off: u64, end: u64) -> Result<()> {
        let removed = c.execute(
            "DELETE FROM cache_blocks WHERE node = ?1 AND off = ?2",
            (node as i64, off as i64),
        )?;
        if removed > 0 {
            c.execute(
                "UPDATE cache_entries SET bytes = MAX(bytes - ?1, 0) WHERE node = ?2 AND dirty = 0",
                ((end - off) as i64, node as i64),
            )?;
        }
        Ok(())
    }

    /// Number of blocks of the published `version` present in the cache.
    pub fn cached_block_count(&self, node: NodeId, version: u64) -> Result<u64> {
        self.db.with(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM cache_blocks p JOIN cache_entries e ON e.node = p.node
                 WHERE p.node = ?1 AND e.version = ?2 AND e.dirty = 0",
                (node as i64, version as i64),
                |r| r.get::<_, i64>(0),
            )? as u64)
        })
    }

    /// Read `len` bytes at `offset` (zero filled past the physical end). `None` when the
    /// node has no cache file. A dirty entry without its file is an integrity error.
    pub fn read(&self, node: NodeId, offset: u64, len: usize) -> Result<Option<Vec<u8>>> {
        let Some(e) = self.entry(node)? else {
            return Ok(None);
        };
        if e.dirty && e.volatile {
            let resident = if len == 0 {
                HashSet::new()
            } else {
                let r = e.res_block.max(1);
                self.resident_in(node, offset / r, (offset + len as u64 - 1) / r)?
            };
            return match self.memory_reader(node, resident)?.read_range(offset, len) {
                Ok(data) => Ok(Some(data)),
                Err(err) if err.kind() == ErrorKind::NotFound => Err(CoreError::Integrity(
                    format!("dirty cache data of node {node} is missing"),
                )),
                Err(err) => Err(err.into()),
            };
        }
        match self.open_file(node, false) {
            Ok(f) => {
                let data = read_zero_filled(&f, offset, len)?;
                self.db.with(|c| Self::touch(c, node))?;
                Ok(Some(data))
            }
            Err(err) if err.kind() == ErrorKind::NotFound && e.dirty => Err(CoreError::Integrity(
                format!("cache file of dirty node {node} is missing"),
            )),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    /// Cache a verified block of the published `version` at file offset `offset`. Returns
    /// `false` (without error) when it was not cached: the entry is dirty or no room is left.
    pub fn put_clean_block(
        &self,
        node: NodeId,
        version: u64,
        offset: u64,
        data: &[u8],
    ) -> Result<bool> {
        enum Plan {
            Done(bool),
            Write(File),
        }
        if !self.read_cache && !self.db.with(|c| is_pinned(c, node))? {
            return Ok(false);
        }
        // An entry of another version, or whose file is gone, is obsolete. Its removal is committed
        // durably on its own, before the file is created again: a failed COMMIT further down must
        // not bring the old rows back next to an empty file, which would read as zeros.
        let stale = |e: &CacheEntry| {
            !e.dirty && (e.version != version || !self.dir.join(self.file_name(node)).exists())
        };
        if self.entry(node)?.as_ref().is_some_and(stale) {
            self.db.tx_durable(|c| match entry(c, node)? {
                Some(e) if stale(&e) => self.drop_entry(c, node),
                _ => Ok(()),
            })?;
        }
        let plan = self.db.tx(|c| {
            let mut bytes = 0;
            match entry(c, node)? {
                Some(e) if e.dirty => return Ok(Plan::Done(false)),
                // gone stale since the check above: leave it to the next fetch
                Some(e) if stale(&e) => return Ok(Plan::Done(false)),
                Some(e) => {
                    let known = c
                        .query_row(
                            "SELECT 1 FROM cache_blocks WHERE node = ?1 AND off = ?2",
                            (node as i64, offset as i64),
                            |_| Ok(()),
                        )
                        .optional()?;
                    if known.is_some() {
                        return Ok(Plan::Done(true));
                    }
                    bytes = e.bytes;
                }
                None => {}
            }
            match self.account(c, node, version, false, bytes + data.len() as u64) {
                // opened under the database lock, so that nothing can delete the file between
                // this check and its creation: the write never creates it later
                Ok(()) => Ok(Plan::Write(self.open_file(node, true)?)),
                Err(CoreError::NoSpace) => Ok(Plan::Done(false)),
                Err(e) => Err(e),
            }
        })?;
        let file = match plan {
            Plan::Done(cached) => return Ok(cached),
            Plan::Write(file) => file,
        };
        self.test_hook("put.planned");
        if let Err(e) = write_all_at(&file, data, offset) {
            // give back the space reserved for a block that never made it to disk
            let len = data.len() as i64;
            self.db.with(|c| {
                c.execute(
                    "UPDATE cache_entries SET bytes = MAX(bytes - ?1, 0) WHERE node = ?2",
                    (len, node as i64),
                )?;
                Ok(())
            })?;
            return Err(e.into());
        }
        self.wrote_read_cache
            .fetch_add(data.len() as u64, std::sync::atomic::Ordering::Relaxed);
        // The block becomes visible only after its bytes are in the file.
        self.db.with(|c| {
            let n = c.execute(
                "INSERT OR IGNORE INTO cache_blocks(node, off) SELECT ?1, ?2
                 WHERE EXISTS (SELECT 1 FROM cache_entries WHERE node = ?1 AND version = ?3 AND dirty = 0)",
                (node as i64, offset as i64, version as i64),
            )?;
            Ok(n > 0)
        })
    }

    /// Start a dirty entry for `node`, replacing whatever the cache held for it (clean blocks
    /// of the published `version` are dropped: a write fetches only the blocks it needs).
    /// Nothing is resident yet; the published content stays visible below `base_len`.
    /// `res_block` is the residency block size.
    pub fn begin_dirty(
        &self,
        node: NodeId,
        version: u64,
        base_len: u64,
        res_block: u64,
    ) -> Result<()> {
        // Replacing a clean entry must be durable first: after a power loss the old index must
        // not describe the fresh file as holding the clean blocks it used to.
        let replaces = self.entry(node)?.is_some();
        let start = |c: &Connection| -> Result<()> {
            let base_mtime: i64 = c.query_row(
                "SELECT mtime FROM nodes WHERE id = ?1",
                [node as i64],
                |row| row.get(0),
            )?;
            if entry(c, node)?.is_some() {
                self.drop_entry(c, node)?;
            }
            self.account(c, node, version, true, 0)?;
            c.execute(
                "UPDATE cache_entries SET base_len = ?1, res_block = ?2, base_mtime = ?3 WHERE node = ?4",
                (base_len as i64, res_block.max(1) as i64, base_mtime, node as i64),
            )?;
            Ok(())
        };
        if replaces {
            self.db.tx_durable(start)?;
        } else {
            self.db.tx(start)?;
        }
        if self
            .entry(node)?
            .is_some_and(|entry| entry.dirty && entry.volatile)
        {
            return Ok(());
        }
        let f = self.open_file(node, true)?;
        self.sparse.mark_sparse(&f)?;
        Ok(())
    }

    /// Residency of the node's blocks `b0..=b1`: the resident ones.
    pub fn resident_in(&self, node: NodeId, b0: u64, b1: u64) -> Result<HashSet<u64>> {
        self.db.with(|c| {
            let mut st = c.prepare(
                "SELECT blk FROM dirty_blocks WHERE node = ?1 AND blk >= ?2 AND blk <= ?3",
            )?;
            let rows = st.query_map((node as i64, b0 as i64, b1 as i64), |r| r.get::<_, i64>(0))?;
            Ok(rows
                .collect::<rusqlite::Result<Vec<_>>>()?
                .into_iter()
                .map(|b| b as u64)
                .collect())
        })
    }

    /// All resident blocks of the node, ascending.
    pub fn resident_all(&self, node: NodeId) -> Result<Vec<u64>> {
        self.db.with(|c| {
            let mut st = c.prepare("SELECT blk FROM dirty_blocks WHERE node = ?1 ORDER BY blk")?;
            let rows = st.query_map([node as i64], |r| r.get::<_, i64>(0))?;
            Ok(rows
                .collect::<rusqlite::Result<Vec<_>>>()?
                .into_iter()
                .map(|b| b as u64)
                .collect())
        })
    }

    /// Resident bytes of a node whose logical length is `size`.
    fn resident_bytes(c: &Connection, node: NodeId, res_block: u64, size: u64) -> Result<u64> {
        let r = res_block.max(1) as i64;
        Ok(c.query_row(
            "SELECT COALESCE(SUM(MIN(?2, MAX(0, ?3 - blk * ?2))), 0) FROM dirty_blocks WHERE node = ?1",
            (node as i64, r, size.min(i64::MAX as u64) as i64),
            |row| row.get::<_, i64>(0),
        )? as u64)
    }

    /// Mark blocks resident once their bytes are in the file (or are known to be zero) and
    /// re-account the entry for a logical length of `size`. Fails with `NoSpace`, changing
    /// nothing, when the shared limit or the staging limit would be exceeded.
    pub fn mark_resident(&self, node: NodeId, blocks: &[u64], size: u64) -> Result<()> {
        let old_bytes = self
            .entry(node)?
            .filter(|entry| entry.dirty)
            .map(|e| e.bytes);
        let was_resident: HashSet<u64> = self.resident_all(node)?.into_iter().collect();
        let added: Vec<u64> = blocks
            .iter()
            .copied()
            .filter(|block| !was_resident.contains(block))
            .collect();
        self.db
            .tx(|c| {
                let e = entry(c, node)?.filter(|e| e.dirty).ok_or_else(|| {
                    CoreError::Integrity(format!("node {node} has no dirty entry"))
                })?;
                let mut st =
                    c.prepare("INSERT OR IGNORE INTO dirty_blocks(node, blk) VALUES (?1, ?2)")?;
                for b in blocks {
                    st.execute((node as i64, *b as i64))?;
                }
                drop(st);
                let bytes = Self::resident_bytes(c, node, e.res_block, size)?;
                self.account(c, node, e.version, true, bytes)
            })
            .and_then(|()| {
                if self
                    .entry(node)?
                    .is_none_or(|entry| !entry.dirty || !entry.volatile)
                {
                    return Ok(());
                }
                if let Err(error) =
                    self.sync_memory_blocks(node, size, &added.iter().copied().collect())
                {
                    self.db.tx(|c| {
                        let mut st =
                            c.prepare("DELETE FROM dirty_blocks WHERE node = ?1 AND blk = ?2")?;
                        for block in &added {
                            st.execute((node as i64, *block as i64))?;
                        }
                        drop(st);
                        if let Some(bytes) = old_bytes {
                            c.execute(
                                "UPDATE cache_entries SET bytes = ?1 WHERE node = ?2 AND dirty = 1",
                                (bytes as i64, node as i64),
                            )?;
                        }
                        Ok(())
                    })?;
                    if let Some(staging) = &self.memory_staging {
                        let mut staging = staging.lock().unwrap_or_else(PoisonError::into_inner);
                        for block in &added {
                            staging.remove_block((node, *block));
                        }
                    }
                    return Err(error);
                }
                Ok(())
            })
    }

    /// Re-account a dirty entry after its logical length changed.
    pub fn recount(&self, node: NodeId, size: u64) -> Result<()> {
        let mut old_bytes = None;
        self.db.tx(|c| {
            let Some(e) = entry(c, node)?.filter(|e| e.dirty) else {
                return Ok(());
            };
            old_bytes = Some(e.bytes);
            let bytes = Self::resident_bytes(c, node, e.res_block, size)?;
            self.account(c, node, e.version, true, bytes)
        })?;
        if self
            .entry(node)?
            .is_some_and(|entry| entry.dirty && entry.volatile)
            && let Err(error) = self.sync_memory_blocks(node, size, &HashSet::new())
        {
            if matches!(&error, CoreError::NoSpace)
                && let Some(bytes) = old_bytes
            {
                self.db.tx(|c| {
                    c.execute(
                        "UPDATE cache_entries SET bytes = ?1 WHERE node = ?2 AND dirty = 1",
                        (bytes as i64, node as i64),
                    )?;
                    Ok(())
                })?;
            }
            return Err(error);
        }
        Ok(())
    }

    /// The catalog refused a new length: take back what was accounted and held in RAM for it,
    /// leaving the entry as it is for `size`. Never fails for lack of space: it only gives back.
    pub(crate) fn uncount(&self, node: NodeId, size: u64) -> Result<()> {
        if self
            .entry(node)?
            .is_some_and(|entry| entry.dirty && entry.volatile)
        {
            self.shrink_file(node, size)?;
        }
        self.db.tx(|c| {
            let Some(e) = entry(c, node)?.filter(|e| e.dirty) else {
                return Ok(());
            };
            let bytes = Self::resident_bytes(c, node, e.res_block, size)?;
            c.execute(
                "UPDATE cache_entries SET bytes = ?1 WHERE node = ?2",
                (bytes as i64, node as i64),
            )?;
            Ok(())
        })
    }

    /// Match RAM blocks to the accounted residency set. Newly resident blocks start at zero;
    /// blocks that were previously staged on disk are copied into RAM before a partial rewrite.
    fn sync_memory_blocks(
        &self,
        node: NodeId,
        size: u64,
        newly_resident: &HashSet<u64>,
    ) -> Result<()> {
        let Some(staging) = &self.memory_staging else {
            return Ok(());
        };
        let Some(entry) = self
            .entry(node)?
            .filter(|entry| entry.dirty && entry.volatile)
        else {
            return Ok(());
        };
        let block_size = entry.res_block.max(1);
        let file = match OpenOptions::new()
            .read(true)
            .open(self.dir.join(self.file_name(node)))
        {
            Ok(file) => Some(file),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let residents = self.resident_all(node)?;
        let mut staging = staging.lock().unwrap_or_else(PoisonError::into_inner);
        self.test_hook("sync.staging_locked");
        let before = staging.bytes;
        // The shared budget takes the whole growth before any block moves, so a refusal leaves
        // nothing half applied. What the blocks end up taking is settled once they have moved.
        let reserved = staging.growth(node, block_size, size, &residents);
        if before.saturating_add(reserved) > staging.limit {
            return Err(CoreError::NoSpace);
        }
        if let Some(budget) = &staging.budget
            && !budget.reserve_staging(reserved)
        {
            return Err(CoreError::NoSpace);
        }
        let applied = (|| -> Result<()> {
            for block in residents {
                let start = block * block_size;
                let len = block_size.min(size.saturating_sub(start)) as usize;
                if len == 0 {
                    continue;
                }
                let key = (node, block);
                if staging.blocks.contains_key(&key) || newly_resident.contains(&block) {
                    staging.set_block(key, len, None)?;
                } else if let Some(file) = &file {
                    staging.set_block(key, len, Some(read_zero_filled(file, start, len)?))?;
                }
            }
            Ok(())
        })();
        if let Some(budget) = &staging.budget {
            budget.settle_staging(staging.bytes as i64 - before as i64 - reserved as i64);
        }
        applied?;
        self.memory_peak_bytes
            .fetch_max(staging.bytes, Ordering::Relaxed);
        Ok(())
    }

    /// Inside a caller's transaction: the blocks are no longer resident (their content is
    /// safe elsewhere). The local bytes go with [`Cache::punch`] once the transaction is durable.
    pub(crate) fn release_tx(
        &self,
        c: &Connection,
        node: NodeId,
        blocks: &[u64],
        size: u64,
    ) -> Result<()> {
        let Some(e) = entry(c, node)?.filter(|e| e.dirty) else {
            return Ok(());
        };
        let mut st = c.prepare("DELETE FROM dirty_blocks WHERE node = ?1 AND blk = ?2")?;
        for b in blocks {
            st.execute((node as i64, *b as i64))?;
        }
        drop(st);
        self.reaccount_released(c, node, &e, size)
    }

    /// Re-account a dirty entry that gave blocks or length back. Giving back never needs room, so
    /// neither the disk reserve nor a lowered limit can refuse it.
    fn reaccount_released(
        &self,
        c: &Connection,
        node: NodeId,
        e: &CacheEntry,
        size: u64,
    ) -> Result<()> {
        let bytes = Self::resident_bytes(c, node, e.res_block, size)?;
        if bytes > e.bytes {
            return self.account(c, node, e.version, true, bytes);
        }
        c.execute(
            "UPDATE cache_entries SET bytes = ?1, last_access = ?2 WHERE node = ?3",
            (bytes as i64, now_ms(), node as i64),
        )?;
        Ok(())
    }

    /// The file got shorter: blocks starting at or after block `first_gone` are no longer
    /// resident (and their bytes are not wanted any more); re-account for length `size`.
    pub fn truncate_resident(&self, node: NodeId, first_gone: u64, size: u64) -> Result<()> {
        self.db
            .tx(|c| self.truncate_resident_tx(c, node, first_gone, size))
    }

    /// [`Cache::truncate_resident`] inside a caller's transaction. The published content below
    /// the new end stays the base: nothing of it past `size` may come back.
    pub(crate) fn truncate_resident_tx(
        &self,
        c: &Connection,
        node: NodeId,
        first_gone: u64,
        size: u64,
    ) -> Result<()> {
        c.execute(
            "DELETE FROM dirty_blocks WHERE node = ?1 AND blk >= ?2",
            (node as i64, first_gone as i64),
        )?;
        c.execute(
            "UPDATE cache_entries SET base_len = MIN(base_len, ?1) WHERE node = ?2",
            (size as i64, node as i64),
        )?;
        let Some(e) = entry(c, node)?.filter(|e| e.dirty) else {
            return Ok(());
        };
        self.reaccount_released(c, node, &e, size)
    }

    /// Dirty entries written by an older build had every byte of the file resident: turn them
    /// into per-block entries.
    pub fn upgrade_legacy_dirty(&self, res_block: u64) -> Result<()> {
        let res_block = res_block.max(1);
        self.db.tx(|c| {
            let nodes: Vec<(i64, i64)> = c
                .prepare(
                    "SELECT e.node, n.size FROM cache_entries e JOIN nodes n ON n.id = e.node
                     WHERE e.dirty = 1 AND e.res_block = 0",
                )?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            for (node, size) in nodes {
                let last = (size as u64).div_ceil(res_block);
                let mut st =
                    c.prepare("INSERT OR IGNORE INTO dirty_blocks(node, blk) VALUES (?1, ?2)")?;
                for b in 0..last {
                    st.execute((node, b as i64))?;
                }
                c.execute(
                    "UPDATE cache_entries SET res_block = ?1, base_len = 0 WHERE node = ?2",
                    (res_block as i64, node),
                )?;
            }
            Ok(())
        })
    }

    /// Roll back dirty RAM-only edits after a restart. The old live parts remain the
    /// authority until `publish` switches versions atomically; unreferenced uploaded parts
    /// are retained as obsolete data for the normal deletion path.
    pub(crate) fn recover_volatile_entries(&self) -> Result<Vec<NodeId>> {
        let recovered = self.db.tx_durable(|c| {
            let entries: Vec<(i64, i64)> = c
                .prepare(
                    "SELECT node, base_mtime FROM cache_entries WHERE dirty = 1 AND volatile = 1",
                )?
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let mut recovered = Vec::with_capacity(entries.len());
            for (node, base_mtime) in entries {
                let (version, deleted): (i64, bool) = c.query_row(
                    "SELECT version, deleted FROM nodes WHERE id = ?1",
                    [node],
                    |row| Ok((row.get(0)?, row.get::<_, i64>(1)? != 0)),
                )?;
                if !deleted {
                    // nothing was ever published: the node left behind is not an empty file
                    c.execute(
                        "UPDATE nodes SET content_lost = 1 WHERE id = ?1 AND version = 0 AND size > 0",
                        [node],
                    )?;
                    // named for the user: a new file with bytes, or an edit of a sent one
                    let mut path = String::new();
                    let mut at = node;
                    while let Some((parent, name)) = c
                        .query_row(
                            "SELECT parent, name FROM nodes
                             WHERE id = ?1 AND parent IS NOT NULL AND (?2 > 0 OR size > 0 OR ?1 <> ?3)",
                            (at, version, node),
                            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
                        )
                        .optional()?
                    {
                        path = format!("/{name}{path}");
                        at = parent;
                    }
                    if !path.is_empty() {
                        c.execute(
                            "INSERT OR REPLACE INTO lost_files(node, path) VALUES (?1, ?2)",
                            (node, path),
                        )?;
                    }
                    let size: i64 = c.query_row(
                        "SELECT COALESCE(SUM(len), 0) FROM parts
                         WHERE node = ?1 AND version = ?2 AND state = 'live'",
                        (node, version),
                        |row| row.get(0),
                    )?;
                    let changed = c.execute(
                        "UPDATE nodes SET size = ?1, mtime = ?2 WHERE id = ?3 AND deleted = 0",
                        (size, base_mtime, node),
                    )?;
                    if changed == 0 {
                        return Err(CoreError::NotFound);
                    }
                }
                let obsolete_at = next_retention_timestamp_tx(c)?;
                c.execute(
                    "UPDATE parts SET state = 'obsolete', obsolete_at = ?1
                     WHERE node = ?2 AND state = 'staged'",
                    (obsolete_at, node),
                )?;
                c.execute("DELETE FROM upload_jobs WHERE node = ?1", [node])?;
                Self::forget_tx(c, node as u64)?;
                recovered.push(node as u64);
            }
            Ok(recovered)
        })?;
        for node in &recovered {
            self.discard_file(*node)?;
        }
        Ok(recovered)
    }

    /// RAM-only dirty entries, which a normal unmount or shutdown has to persist.
    pub(crate) fn volatile_dirty_nodes(&self) -> Result<Vec<NodeId>> {
        self.db.with(|c| {
            let mut rows = c.prepare(
                "SELECT e.node FROM cache_entries e JOIN nodes n ON n.id = e.node
                 WHERE e.dirty = 1 AND e.volatile = 1 AND n.deleted = 0
                   AND e.node NOT IN (SELECT node FROM direct_copies) ORDER BY e.node",
            )?;
            Ok(rows
                .query_map([], |row| row.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
                .into_iter()
                .map(|node| node as u64)
                .collect())
        })
    }

    /// Persist one RAM-only dirty entry. The volume holds the node guard when callers may be
    /// changing this entry at the same time.
    pub(crate) fn spill_volatile_entry_to_disk(&self, node: NodeId) -> Result<u64> {
        let Some(entry) = self
            .entry(node)?
            .filter(|entry| entry.dirty && entry.volatile)
        else {
            return Ok(0);
        };
        let size = self.db.with(|c| {
            Ok(c.query_row(
                "SELECT size FROM nodes WHERE id = ?1 AND deleted = 0",
                [node as i64],
                |row| row.get::<_, i64>(0),
            )? as u64)
        })?;
        let file = self.open_file(node, true)?;
        self.sparse.mark_sparse(&file)?;
        let residents = self.resident_all(node)?;
        let staging = self.memory_staging.as_ref().ok_or_else(|| {
            CoreError::Integrity("RAM staging is unavailable for volatile dirty data".into())
        })?;
        let mut spilled = 0;
        {
            let staging = staging.lock().unwrap_or_else(PoisonError::into_inner);
            for block in residents {
                let bytes = staging.blocks.get(&(node, block)).ok_or_else(|| {
                    CoreError::Integrity(format!(
                        "RAM staging block {block} of node {node} is missing"
                    ))
                })?;
                write_all_at(&file, bytes, block * entry.res_block.max(1))?;
                let count = bytes.len() as u64;
                spilled += count;
                self.wrote_staging.fetch_add(count, Ordering::Relaxed);
            }
        }
        file.set_len(size)?;
        file.sync_all()?;
        self.fsyncs.fetch_add(1, Ordering::Relaxed);
        self.test_hook("persist.copied");
        self.db.tx_durable(|c| {
            let changed = c.execute(
                "UPDATE cache_entries SET volatile = 0, unsynced = 0
                 WHERE node = ?1 AND dirty = 1 AND volatile = 1",
                [node as i64],
            )?;
            if changed != 1 {
                return Err(CoreError::Integrity(format!(
                    "volatile dirty entry of node {node} changed during disk spill"
                )));
            }
            Ok(())
        })?;
        if let Some(staging) = &self.memory_staging {
            staging
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove_node(node);
        }
        Ok(spilled)
    }

    /// Dirty entries backed by disk that hold bytes written since their last fsync.
    pub(crate) fn unsynced_dirty_nodes(&self) -> Result<Vec<NodeId>> {
        self.db.with(|c| {
            let mut st = c.prepare(
                "SELECT node FROM cache_entries
                 WHERE dirty = 1 AND volatile = 0 AND unsynced = 1 ORDER BY node",
            )?;
            Ok(st
                .query_map([], |row| row.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
                .into_iter()
                .map(|node| node as u64)
                .collect())
        })
    }

    /// Fsync one such entry and durably clear its unsynced marker. The volume holds the node
    /// guard, so no write can land between the two.
    pub(crate) fn sync_unsynced_dirty_file(&self, node: NodeId) -> Result<()> {
        if !self
            .entry(node)?
            .is_some_and(|entry| entry.dirty && !entry.volatile && entry.unsynced)
        {
            return Ok(());
        }
        let file = self.open_read(node)?;
        file.sync_all()?;
        self.fsyncs.fetch_add(1, Ordering::Relaxed);
        self.test_hook("persist.synced");
        self.mark_synced(node)
    }

    /// Give the disk space of `[off, off + len)` of the node's file back. Best effort: the
    /// bytes are no longer referenced, so a platform that cannot do it only loses the saving.
    pub fn punch(&self, node: NodeId, off: u64, len: u64) {
        if len > 0
            && let Some(staging) = &self.memory_staging
            && let Ok(Some(entry)) = self.entry(node)
            && entry.dirty
            && entry.volatile
            // after a failed query nothing is known to be released: keep every block
            && let Ok(resident) = self.resident_all(node)
        {
            let block_size = entry.res_block.max(1);
            // The volume holds this node's guard through punch, so this residency snapshot
            // stays valid while RAM reclamation runs. Query the DB before taking staging.
            let resident: HashSet<_> = resident.into_iter().collect();
            let mut staging = staging.lock().unwrap_or_else(PoisonError::into_inner);
            self.test_hook("punch.staging_locked");
            let first = off / block_size;
            let last = (off + len - 1) / block_size;
            for block in first..=last {
                if !resident.contains(&block) {
                    staging.remove_block((node, block));
                }
            }
        }
        if let Ok(f) = self.open_file(node, false) {
            let _ = self.sparse.punch_hole(&f, off, len);
        }
    }

    /// Reclaim only the exact blocks durably released by an upload. The RAM bookkeeping and
    /// shared-budget notification happen once per part, and adjacent released blocks share one
    /// sparse-file operation.
    pub(crate) fn punch_released_blocks(
        &self,
        node: NodeId,
        blocks: &[u64],
        block_size: u64,
    ) -> Result<()> {
        if blocks.is_empty() {
            return Ok(());
        }
        let resident: HashSet<_> = self.resident_all(node)?.into_iter().collect();
        let mut released: Vec<_> = blocks
            .iter()
            .copied()
            .filter(|block| !resident.contains(block))
            .collect();
        released.sort_unstable();
        released.dedup();
        if released.is_empty() {
            return Ok(());
        }

        if let Some(staging) = &self.memory_staging
            && self
                .entry(node)?
                .is_some_and(|entry| entry.dirty && entry.volatile)
        {
            let mut staging = staging.lock().unwrap_or_else(PoisonError::into_inner);
            self.test_hook("punch.staging_locked");
            staging.remove_blocks(node, &released);
        }

        let Ok(file) = self.open_file(node, false) else {
            return Ok(());
        };
        let block_size = block_size.max(1);
        let mut start = released[0];
        let mut end = start;
        for &block in &released[1..] {
            if block == end.saturating_add(1) {
                end = block;
                continue;
            }
            let offset = start.saturating_mul(block_size);
            let len = end
                .saturating_sub(start)
                .saturating_add(1)
                .saturating_mul(block_size);
            let _ = self.sparse.punch_hole(&file, offset, len);
            start = block;
            end = block;
        }
        let offset = start.saturating_mul(block_size);
        let len = end
            .saturating_sub(start)
            .saturating_add(1)
            .saturating_mul(block_size);
        let _ = self.sparse.punch_hole(&file, offset, len);
        Ok(())
    }

    /// Cut the node's file at `len` (bytes past it are discarded). Only `len == 0`, which
    /// discards everything anyway, may recreate a missing file; otherwise a lost file is an
    /// integrity error.
    pub fn shrink_file(&self, node: NodeId, len: u64) -> Result<()> {
        if self
            .entry(node)?
            .is_some_and(|entry| entry.dirty && entry.volatile)
        {
            if let Some(staging) = &self.memory_staging {
                let entry = self.entry(node)?.expect("volatile entry checked above");
                let block_size = entry.res_block.max(1);
                let keep = len.div_ceil(block_size);
                let mut staging = staging.lock().unwrap_or_else(PoisonError::into_inner);
                let gone: Vec<_> = staging
                    .blocks
                    .keys()
                    .filter(|(id, block)| *id == node && *block >= keep)
                    .copied()
                    .collect();
                for key in gone {
                    staging.remove_block(key);
                }
                if len > 0
                    && !len.is_multiple_of(block_size)
                    && let Some(block) = staging.blocks.get_mut(&(node, len / block_size))
                {
                    let old_len = block.len();
                    let new_len = (len % block_size) as usize;
                    if new_len < old_len {
                        let old_capacity = block.capacity() as u64;
                        block.truncate(new_len);
                        block.shrink_to_fit();
                        let freed = old_capacity - block.capacity() as u64;
                        staging.release_bytes(freed);
                    }
                }
            }
            return match self.open_file(node, false) {
                Ok(file) => {
                    if file.metadata()?.len() > len {
                        file.set_len(len)?;
                    }
                    Ok(())
                }
                Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error.into()),
            };
        }
        let f = if len == 0 {
            let f = self.open_file(node, true)?;
            self.sparse.mark_sparse(&f)?;
            f
        } else {
            self.open_read(node)?
        };
        if f.metadata()?.len() > len {
            f.set_len(len)?;
        }
        Ok(())
    }

    /// Write dirty bytes at `offset`. The caller made the covering blocks resident (or marks
    /// them right after) and owns the accounting. A lost file is an integrity error: it must
    /// never be replaced by a sparse one, which would invent zeros.
    pub fn write_bytes(&self, node: NodeId, offset: u64, data: &[u8]) -> Result<()> {
        let entry = self.dirty_entry(node)?;
        if entry.volatile {
            let staging = self.memory_staging.as_ref().ok_or_else(|| {
                CoreError::Integrity("RAM staging is unavailable for a volatile dirty entry".into())
            })?;
            let block_size = entry.res_block.max(1);
            let end = offset
                .checked_add(data.len() as u64)
                .ok_or(CoreError::TooLarge)?;
            let mut staging = staging.lock().unwrap_or_else(PoisonError::into_inner);
            let mut pos = offset;
            while pos < end {
                let block = pos / block_size;
                let block_start = block * block_size;
                let stop = end.min(block_start + block_size);
                let within = (pos - block_start) as usize;
                let n = (stop - pos) as usize;
                let bytes = staging.blocks.get_mut(&(node, block)).ok_or_else(|| {
                    CoreError::Integrity(format!(
                        "RAM staging block {block} of node {node} is missing"
                    ))
                })?;
                if within + n > bytes.len() {
                    return Err(CoreError::Integrity(format!(
                        "RAM staging block {block} of node {node} is shorter than its write"
                    )));
                }
                bytes[within..within + n]
                    .copy_from_slice(&data[(pos - offset) as usize..(stop - offset) as usize]);
                pos = stop;
            }
            return Ok(());
        }
        let file = self.open_read(node)?;
        write_all_at(&file, data, offset)?;
        self.wrote_staging
            .fetch_add(data.len() as u64, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    /// Dirty bytes were (or are about to be) written without an fsync. Durable on return, so
    /// that recovery after a power loss knows the file may be damaged. Idempotent.
    pub fn mark_unsynced(&self, node: NodeId) -> Result<()> {
        if self.entry(node)?.is_none_or(|e| e.unsynced) {
            // dirty data starts out unsynced: durably so when an existing file is reused in
            // place (see `tx_for`); a fresh file has nothing to protect yet
            return Ok(());
        }
        self.db.tx_durable(|c| {
            c.execute(
                "UPDATE cache_entries SET unsynced = 1 WHERE node = ?1 AND unsynced = 0",
                [node as i64],
            )?;
            Ok(())
        })
    }

    /// Persist that a dirty cache write has started but has not finished yet.
    pub(crate) fn mark_write_pending(&self, node: NodeId) -> Result<()> {
        self.db.tx(|c| {
            let changed = c.execute(
                "UPDATE cache_entries SET write_pending = 1 WHERE node = ?1 AND dirty = 1",
                [node as i64],
            )?;
            if changed == 0 {
                return Err(CoreError::Integrity(
                    "cannot prepare a write without a dirty cache entry".into(),
                ));
            }
            Ok(())
        })
    }

    /// Mark the cache write complete after both its bytes and logical size are stored.
    pub(crate) fn clear_write_pending(&self, node: NodeId) -> Result<()> {
        self.db.tx(|c| {
            c.execute(
                "UPDATE cache_entries SET write_pending = 0 WHERE node = ?1",
                [node as i64],
            )?;
            Ok(())
        })
    }

    /// A handle is writing this file: until the application closes it (or flushes), the content
    /// is not known to be complete, and recovery must not upload it.
    pub(crate) fn mark_open_write(&self, node: NodeId) -> Result<()> {
        self.db.tx(|c| {
            c.execute(
                "UPDATE cache_entries SET open_write = 1 WHERE node = ?1 AND open_write = 0",
                [node as i64],
            )?;
            Ok(())
        })
    }

    pub(crate) fn clear_open_write(&self, node: NodeId) -> Result<()> {
        self.db.tx(|c| {
            c.execute(
                "UPDATE cache_entries SET open_write = 0 WHERE node = ?1 AND open_write = 1",
                [node as i64],
            )?;
            Ok(())
        })
    }

    pub(crate) fn open_write(&self, node: NodeId) -> Result<bool> {
        self.db.with(|c| {
            let open: Option<bool> = c
                .query_row(
                    "SELECT open_write FROM cache_entries WHERE node = ?1 AND dirty = 1",
                    [node as i64],
                    |row| row.get(0),
                )
                .optional()?;
            Ok(open.unwrap_or(false))
        })
    }

    pub(crate) fn write_pending(&self, node: NodeId) -> Result<bool> {
        self.db.with(|c| {
            let pending: Option<i64> = c
                .query_row(
                    "SELECT write_pending FROM cache_entries WHERE node = ?1",
                    [node as i64],
                    |row| row.get(0),
                )
                .optional()?;
            Ok(pending.unwrap_or(0) != 0)
        })
    }

    /// The file was fsynced after the last write.
    pub fn mark_synced(&self, node: NodeId) -> Result<()> {
        if self
            .entry(node)?
            .is_some_and(|entry| entry.dirty && entry.volatile)
        {
            return Ok(());
        }
        if self.entry(node)?.is_some_and(|e| e.unsynced) {
            self.db.tx_durable(|c| {
                c.execute(
                    "UPDATE cache_entries SET unsynced = 0 WHERE node = ?1",
                    [node as i64],
                )?;
                Ok(())
            })?;
        }
        Ok(())
    }

    fn dirty_entry(&self, node: NodeId) -> Result<CacheEntry> {
        self.entry(node)?
            .filter(|e| e.dirty)
            .ok_or_else(|| CoreError::Integrity(format!("node {node} has no dirty cache entry")))
    }

    /// Flush the node's cache file to stable storage.
    pub fn fsync(&self, node: NodeId) -> Result<()> {
        match self.open_file(node, false) {
            Ok(f) => {
                self.fsyncs
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Ok(f.sync_all()?)
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn remove(&self, node: NodeId) -> Result<()> {
        self.db.tx(|c| self.drop_entry(c, node))
    }

    /// Inside a caller's transaction: forget the node's entry, leaving its file alone. Once
    /// the transaction is committed, delete the file with [`Cache::discard_file`].
    pub(crate) fn forget_tx(c: &Connection, node: NodeId) -> Result<()> {
        c.execute("DELETE FROM cache_blocks WHERE node = ?1", [node as i64])?;
        c.execute("DELETE FROM dirty_blocks WHERE node = ?1", [node as i64])?;
        c.execute("DELETE FROM cache_entries WHERE node = ?1", [node as i64])?;
        Ok(())
    }

    /// Drop the RAM blocks and delete the file of an entry already forgotten by a committed
    /// transaction. If the file cannot be deleted it is moved to quarantine; a file left behind
    /// by a crash is quarantined as a stray at the next open. Either way it is never read as the
    /// node's data again.
    pub(crate) fn discard_file(&self, node: NodeId) -> Result<()> {
        // a RAM-backed entry has no file: its blocks must go back to the budget here
        if let Some(staging) = &self.memory_staging {
            staging
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove_node(node);
        }
        let name = self.file_name(node);
        match std::fs::remove_file(self.dir.join(&name)) {
            Err(e) if e.kind() != ErrorKind::NotFound && !self.quarantine(&name) => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Inside the publish transaction: the dirty entry becomes a clean one holding the
    /// published `version`. `blocks` lists `(file offset, length)` of the part blocks whose
    /// bytes the local file really holds; everything else is fetched from the remote on demand.
    pub(crate) fn mark_clean_tx(
        c: &Connection,
        node: NodeId,
        version: u64,
        blocks: &[(u64, u64)],
    ) -> Result<()> {
        let bytes: u64 = blocks.iter().map(|b| b.1).sum();
        c.execute(
            "UPDATE cache_entries SET dirty = 0, unsynced = 0, write_pending = 0, open_write = 0, version = ?1, bytes = ?2, last_access = ?3,
                 base_len = 0, res_block = 0, volatile = 0, base_mtime = 0 WHERE node = ?4",
            (version as i64, bytes as i64, now_ms(), node as i64),
        )?;
        c.execute("DELETE FROM cache_blocks WHERE node = ?1", [node as i64])?;
        c.execute("DELETE FROM dirty_blocks WHERE node = ?1", [node as i64])?;
        let mut st = c.prepare("INSERT INTO cache_blocks(node, off) VALUES (?1, ?2)")?;
        for (off, _) in blocks {
            st.execute((node as i64, *off as i64))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
