//! Persistent staging cache: one sparse file per node, accounting in SQLite.
//!
//! Dirty data (not yet confirmed remotely) is never evicted; only clean data is dropped,
//! least recently used first. When dirty data alone would exceed the limit the write fails
//! with [`CoreError::NoSpace`].
//!
//! Callers serialize operations on the same node (see `volume`); the cache itself only
//! guarantees that accounting and eviction across nodes are consistent.

use crate::catalog::NodeId;
use crate::db::{Db, now_ms};
use crate::error::{CoreError, Result};
use crate::fsio::{read_zero_filled, write_all_at};
use rusqlite::{Connection, OptionalExtension};
use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::ErrorKind;
use std::path::PathBuf;

const QUARANTINE: &str = "quarantine";
const QUARANTINE_DAYS: u64 = 7;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheEntry {
    /// Written since the last fsync (see `Cache::mark_unsynced`).
    pub unsynced: bool,
    pub dirty: bool,
    /// Logical length when dirty, sum of cached block lengths when clean.
    pub bytes: u64,
    pub version: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheStats {
    pub limit: u64,
    pub used: u64,
    pub dirty_bytes: u64,
}

pub struct Cache {
    db: Db,
    dir: PathBuf,
    limit: u64,
    fsyncs: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

fn entry(c: &Connection, node: NodeId) -> Result<Option<CacheEntry>> {
    Ok(c.query_row(
        "SELECT dirty, bytes, version, unsynced FROM cache_entries WHERE node = ?1",
        [node as i64],
        |r| {
            Ok(CacheEntry {
                dirty: r.get::<_, i64>(0)? != 0,
                bytes: r.get::<_, i64>(1)? as u64,
                version: r.get::<_, i64>(2)? as u64,
                unsynced: r.get::<_, i64>(3)? != 0,
            })
        },
    )
    .optional()?)
}

impl Cache {
    /// Open the cache directory, dropping stray files and clean entries whose file is gone.
    pub fn open(db: Db, dir: PathBuf, limit: u64) -> Result<Self> {
        std::fs::create_dir_all(&dir)?;
        let cache = Self {
            db,
            dir,
            limit,
            fsyncs: Default::default(),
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
                if stray != QUARANTINE {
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
            Ok(CacheStats { limit: self.limit, used: used as u64, dirty_bytes: dirty as u64 })
        })
    }

    fn touch(c: &Connection, node: NodeId) -> Result<()> {
        c.execute(
            "UPDATE cache_entries SET last_access = ?1 WHERE node = ?2",
            (now_ms(), node as i64),
        )?;
        Ok(())
    }

    fn drop_entry(&self, c: &Connection, node: NodeId) -> Result<()> {
        c.execute("DELETE FROM cache_blocks WHERE node = ?1", [node as i64])?;
        c.execute("DELETE FROM cache_entries WHERE node = ?1", [node as i64])?;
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
        let others: i64 = c.query_row(
            "SELECT COALESCE(SUM(bytes), 0) FROM cache_entries WHERE node <> ?1",
            [node as i64],
            |r| r.get(0),
        )?;
        let total = others as u64 + bytes;
        if total > self.limit {
            let mut need = total - self.limit;
            let mut victims = Vec::new();
            let mut st = c.prepare(
                "SELECT node, bytes FROM cache_entries WHERE dirty = 0 AND node <> ?1 ORDER BY last_access, node",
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
            "INSERT INTO cache_entries(node, dirty, bytes, version, last_access, unsynced)
             VALUES (?1, ?2, ?3, ?4, ?5, ?2)
             ON CONFLICT(node) DO UPDATE SET dirty = ?2, bytes = ?3, version = ?4, last_access = ?5,
                 unsynced = CASE WHEN ?2 = 1 AND cache_entries.dirty = 0 THEN 1 ELSE cache_entries.unsynced END",
            (node as i64, dirty, bytes as i64, version as i64, now_ms()),
        )?;
        Ok(())
    }

    /// Is the block starting at file offset `off` cached for the published `version`?
    pub fn has_block(&self, node: NodeId, version: u64, off: u64) -> Result<bool> {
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
            if hit {
                Self::touch(c, node)?;
            }
            Ok(hit)
        })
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
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e.into()),
            };
            // a file shorter than the block would be read as invented zeros
            if file.metadata()?.len() < end {
                return Ok(None);
            }
            Self::touch(c, node)?;
            Ok(Some(file))
        })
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
            Write,
        }
        let plan = self.db.tx(|c| {
            let mut bytes = 0;
            match entry(c, node)? {
                Some(e) if e.dirty => return Ok(Plan::Done(false)),
                Some(e) if e.version == version => {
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
                Some(_) => self.drop_entry(c, node)?,
                None => {}
            }
            match self.account(c, node, version, false, bytes + data.len() as u64) {
                Ok(()) => Ok(Plan::Write),
                Err(CoreError::NoSpace) => Ok(Plan::Done(false)),
                Err(e) => Err(e),
            }
        })?;
        if let Plan::Done(cached) = plan {
            return Ok(cached);
        }
        let written = self
            .open_file(node, true)
            .and_then(|f| write_all_at(&f, data, offset));
        if let Err(e) = written {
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

    /// Make the node's cache entry dirty with logical length `len`. A complete clean entry of
    /// the same `version` keeps its bytes; otherwise a fresh zero-filled file is created.
    pub fn make_dirty(&self, node: NodeId, version: u64, len: u64) -> Result<()> {
        let in_place = self
            .entry(node)?
            .is_some_and(|e| !e.dirty && e.version == version);
        let created = self.tx_for(in_place, |c| {
            let existing = entry(c, node)?;
            if let Some(e) = existing {
                if e.dirty {
                    return Ok(false);
                }
                if e.version == version {
                    c.execute("DELETE FROM cache_blocks WHERE node = ?1", [node as i64])?;
                    self.account(c, node, version, true, len)?;
                    return Ok(false);
                }
                self.drop_entry(c, node)?;
            }
            self.account(c, node, version, true, len)?;
            Ok(true)
        })?;
        let f = self.open_file(node, true)?;
        if created {
            f.set_len(len)?;
        }
        Ok(())
    }

    /// Atomically turn the node's *complete* clean entry (all `nblocks` blocks of `version`
    /// cached) into a dirty one of logical length `len`. With `nblocks == 0` (nothing
    /// published) a fresh empty dirty entry is created. Returns `false`, changing nothing, if
    /// the entry is partial or was evicted: the caller must hydrate again.
    pub fn convert_to_dirty(
        &self,
        node: NodeId,
        version: u64,
        len: u64,
        nblocks: u64,
    ) -> Result<bool> {
        if nblocks > 0 && !self.is_complete(node, version, nblocks)? {
            return Ok(false); // cheap early answer; the transaction below checks again
        }
        let created = self.tx_for(nblocks > 0, |c| {
            match entry(c, node)? {
                Some(e) if e.dirty => return Ok(Some(false)),
                _ if nblocks > 0 => {
                    let ok = entry(c, node)?.is_some_and(|e| e.version == version)
                        && c.query_row(
                            "SELECT COUNT(*) FROM cache_blocks WHERE node = ?1",
                            [node as i64],
                            |r| r.get::<_, i64>(0),
                        )? as u64
                            == nblocks;
                    if !ok {
                        return Ok(None);
                    }
                    c.execute("DELETE FROM cache_blocks WHERE node = ?1", [node as i64])?;
                    self.account(c, node, version, true, len)?;
                    return Ok(Some(false));
                }
                Some(_) => self.drop_entry(c, node)?,
                None => {}
            }
            self.account(c, node, version, true, 0)?;
            Ok(Some(true))
        })?;
        match created {
            None => return Ok(false),
            Some(true) => {
                self.open_file(node, true)?.set_len(len)?;
            }
            Some(false) => {}
        }
        Ok(true)
    }

    /// Are all `nblocks` blocks of the published `version` cached in a clean entry?
    fn is_complete(&self, node: NodeId, version: u64, nblocks: u64) -> Result<bool> {
        Ok(self
            .entry(node)?
            .is_some_and(|e| !e.dirty && e.version == version)
            && self.cached_block_count(node, version)? == nblocks)
    }

    /// The transaction for a clean -> dirty conversion. Reusing the clean file `in_place`
    /// means its bytes are about to be overwritten, so the transition (which also flags the
    /// entry unsynced) must be durable first: otherwise a power loss could keep overwritten
    /// bytes under a clean entry, later served as published data without verification. A
    /// fresh file needs no flush: if its entry is lost, the file is quarantined as a stray.
    fn tx_for<R>(&self, in_place: bool, f: impl FnOnce(&Connection) -> Result<R>) -> Result<R> {
        if in_place {
            self.db.tx_durable(f)
        } else {
            self.db.tx(f)
        }
    }

    pub fn write_dirty(&self, node: NodeId, offset: u64, data: &[u8]) -> Result<()> {
        let e = self.dirty_entry(node)?;
        // A lost file must not be replaced by a sparse one: that would invent zeros.
        let file = self.open_read(node)?;
        let end = offset + data.len() as u64;
        if end > e.bytes {
            self.db
                .tx(|c| self.account(c, node, e.version, true, end))?;
        }
        if let Err(err) = write_all_at(&file, data, offset) {
            // never claim bytes that were not written (clean data evicted for them stays evicted)
            self.db
                .tx(|c| self.account(c, node, e.version, true, e.bytes))?;
            return Err(err.into());
        }
        Ok(())
    }

    /// Resize the dirty file. Only `len == 0`, which discards everything anyway, may create
    /// a missing file; otherwise a lost file is an integrity error.
    pub fn set_len_dirty(&self, node: NodeId, len: u64) -> Result<()> {
        let e = self.dirty_entry(node)?;
        let file = if len == 0 {
            self.open_file(node, true)?
        } else {
            self.open_read(node)?
        };
        self.db
            .tx(|c| self.account(c, node, e.version, true, len))?;
        if let Err(err) = file.set_len(len) {
            self.db
                .tx(|c| self.account(c, node, e.version, true, e.bytes))?;
            return Err(err.into());
        }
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

    /// The file was fsynced after the last write.
    pub fn mark_synced(&self, node: NodeId) -> Result<()> {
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
        c.execute("DELETE FROM cache_entries WHERE node = ?1", [node as i64])?;
        Ok(())
    }

    /// Delete the file of an entry already forgotten by a committed transaction. If it cannot
    /// be deleted it is moved to quarantine; a file left behind by a crash is quarantined as a
    /// stray at the next open. Either way it is never read as the node's data again.
    pub(crate) fn discard_file(&self, node: NodeId) -> Result<()> {
        let name = self.file_name(node);
        match std::fs::remove_file(self.dir.join(&name)) {
            Err(e) if e.kind() != ErrorKind::NotFound && !self.quarantine(&name) => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Inside the publish transaction: the dirty entry now mirrors the confirmed parts, whose
    /// blocks start at the file offsets `blocks`.
    pub(crate) fn mark_clean_tx(
        c: &Connection,
        node: NodeId,
        version: u64,
        size: u64,
        blocks: impl IntoIterator<Item = u64>,
    ) -> Result<()> {
        c.execute(
            "UPDATE cache_entries SET dirty = 0, unsynced = 0, version = ?1, bytes = ?2, last_access = ?3 WHERE node = ?4",
            (version as i64, size as i64, now_ms(), node as i64),
        )?;
        c.execute("DELETE FROM cache_blocks WHERE node = ?1", [node as i64])?;
        let mut st = c.prepare("INSERT INTO cache_blocks(node, off) VALUES (?1, ?2)")?;
        for off in blocks {
            st.execute((node as i64, off as i64))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
