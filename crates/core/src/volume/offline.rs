//! "Keep offline": marked files and folders are downloaded whole into the read cache, where
//! neither the size limit, the retention age nor "clear cache" drops them (see `pinned_nodes`).

use super::*;

const RETRY_BASE: Duration = Duration::from_secs(30);
const RETRY_MAX: Duration = Duration::from_secs(300);

/// When a marked file that failed may be asked for again.
pub(super) struct Retry {
    version: u64,
    failures: u32,
    at: Instant,
}

/// The disk had no room: when the marked files may be asked for again.
pub(super) struct Full {
    failures: u32,
    at: Instant,
}

fn backoff(failures: u32) -> Duration {
    RETRY_MAX.min(RETRY_BASE * 2u32.pow(failures.min(4)))
}

impl<S: RemoteStorage> Volume<S> {
    /// Mark or unmark a file or folder. Marking returns how many bytes the cache disk is short
    /// of holding it (0 = it fits, or the disk cannot be asked).
    pub fn set_keep_offline(&self, path: &str, keep: bool) -> Result<u64> {
        let id = self.resolve(path)?.id;
        let sql = if keep {
            "INSERT OR IGNORE INTO offline_pins(node) VALUES (?1)"
        } else {
            "DELETE FROM offline_pins WHERE node = ?1"
        };
        self.inner.db.with(|c| {
            c.execute(sql, [id as i64])?;
            Ok(())
        })?;
        // asked by hand: try at once whatever had failed before
        lock(&self.inner.offline_retry).clear();
        *lock(&self.inner.offline_full) = None;
        if !keep {
            return Ok(0);
        }
        // what is still to download under every mark, not only this one
        let missing = self.inner.db.with(|c| {
            Ok(c.query_row(
                "SELECT COALESCE(SUM(MAX(n.size - COALESCE(e.bytes, 0), 0)), 0)
                 FROM nodes n LEFT JOIN cache_entries e ON e.node = n.id
                 WHERE n.kind = 1 AND n.id IN (SELECT id FROM pinned_nodes)",
                [],
                |r| r.get::<_, i64>(0),
            )? as u64)
        })?;
        Ok(self
            .offline_room()?
            .map_or(0, |room| missing.saturating_sub(room)))
    }

    /// Bytes of marked data the cache disk can still take, `None` when it cannot be asked.
    fn offline_room(&self) -> Result<Option<u64>> {
        let Some((free, total)) = self.inner.cfg.free_space.as_ref().and_then(|s| s.get()) else {
            return Ok(None);
        };
        // unmarked read cache makes way for marked data, so it counts as room
        let evictable = self.inner.db.with(|c| {
            Ok(c.query_row(
                "SELECT COALESCE(SUM(bytes), 0) FROM cache_entries
                 WHERE dirty = 0 AND node NOT IN (SELECT id FROM pinned_nodes)",
                [],
                |r| r.get::<_, i64>(0),
            )? as u64)
        })?;
        let reserve = total / 100 * u64::from(self.inner.cfg.disk_free_reserve_percent);
        Ok(Some(free.saturating_add(evictable).saturating_sub(reserve)))
    }

    /// Fails with `NoSpace` when `bytes` would not fit, so they are not downloaded at all.
    fn check_offline_room(&self, bytes: u64) -> Result<()> {
        match self.offline_room()? {
            Some(room) if room < bytes => Err(CoreError::NoSpace),
            _ => Ok(()),
        }
    }

    /// The cache turned a block down. That is lack of room only while the file is still the
    /// same and has no local edits; otherwise a later pass sorts it out.
    fn refused(&self, id: NodeId, version: u64) -> Result<()> {
        let same = matches!(self.inner.catalog.get(id), Ok(n) if n.version == version);
        if same && !self.inner.cache.entry(id)?.is_some_and(|e| e.dirty) {
            return Err(CoreError::NoSpace);
        }
        Ok(())
    }

    /// Whether the marked files are stored compressed.
    pub fn compress_offline(&self) -> Result<bool> {
        self.inner.db.with(|c| {
            Ok(c.query_row(
                "SELECT COALESCE((SELECT value FROM meta WHERE key = 'compress_offline'), 0) = 1",
                [],
                |r| r.get(0),
            )?)
        })
    }

    /// Store the marked files compressed, or not, from now on and at once. Invisible: they
    /// read the same, and a disk without compression keeps them plain.
    pub fn set_compress_offline(&self, on: bool) -> Result<()> {
        self.choose_compress_offline(on)?;
        self.apply_compress_offline()
    }

    /// Only record the choice; [`Volume::apply_compress_offline`] does the files.
    pub fn choose_compress_offline(&self, on: bool) -> Result<()> {
        self.inner.db.with(|c| {
            c.execute(
                "INSERT INTO meta(key, value) VALUES ('compress_offline', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [i64::from(on)],
            )?;
            Ok(())
        })
    }

    /// Bring the marked files already here to the current choice, which is read again for
    /// each one: a switch flipped meanwhile wins.
    pub fn apply_compress_offline(&self) -> Result<()> {
        let ids = self.inner.db.with(|c| {
            Ok(c.prepare(
                "SELECT id FROM nodes
                 WHERE kind = 1 AND size > 0 AND id IN (SELECT id FROM pinned_nodes)",
            )?
            .query_map([], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?)
        })?;
        for id in ids {
            let on = self.compress_offline()?;
            self.inner.cache.set_compressed(id as NodeId, on);
        }
        Ok(())
    }

    /// Paths of the marked files and folders that still exist.
    pub fn keep_offline_paths(&self) -> Result<Vec<String>> {
        let ids = self.inner.db.with(|c| {
            Ok(c.prepare(
                "SELECT o.node FROM offline_pins o JOIN nodes n ON n.id = o.node
                 WHERE n.deleted = 0",
            )?
            .query_map([], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?)
        })?;
        let mut paths = Vec::new();
        for id in ids {
            let mut names = Vec::new();
            let mut node = self.inner.catalog.get(id as NodeId)?;
            while let Some(parent) = node.parent {
                names.push(node.name);
                node = self.inner.catalog.get(parent)?;
            }
            names.reverse();
            paths.push(format!("/{}", names.join("/")));
        }
        paths.sort();
        Ok(paths)
    }

    /// Download every block of the marked files that the cache does not hold yet, including
    /// new versions. A file that fails does not stop the others; the first error is returned,
    /// and that file is left alone for a while (longer after each failure). No disk room ends
    /// the pass and holds back every file the same way.
    pub async fn fetch_offline(&self) -> Result<()> {
        let full_before = match &*lock(&self.inner.offline_full) {
            Some(f) if Instant::now() < f.at => return Ok(()),
            f => f.as_ref().map_or(0, |f| f.failures),
        };
        let files = self.inner.db.with(|c| {
            Ok(c.prepare(
                "SELECT id, version, size FROM nodes
                 WHERE kind = 1 AND size > 0 AND id IN (SELECT id FROM pinned_nodes)",
            )?
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)? as u64,
                    r.get::<_, i64>(1)? as u64,
                    r.get::<_, i64>(2)? as u64,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?)
        })?;
        let mut first_error = None;
        for (id, version, size) in files {
            let failures = match lock(&self.inner.offline_retry).get(&id) {
                Some(r) if r.version == version && Instant::now() < r.at => continue,
                Some(r) if r.version == version => r.failures,
                _ => 0,
            };
            match self.fetch_file(id, version, size).await {
                Ok(()) => {
                    lock(&self.inner.offline_retry).remove(&id);
                    // rewrites the whole file, so not on the async thread
                    let vol = self.clone();
                    tokio::task::spawn_blocking(move || -> Result<()> {
                        if vol.compress_offline()? {
                            vol.inner.cache.set_compressed(id, true);
                        }
                        Ok(())
                    })
                    .await
                    .map_err(|_| CoreError::Cancelled)??;
                }
                Err(e @ CoreError::NoSpace) => {
                    *lock(&self.inner.offline_full) = Some(Full {
                        failures: full_before + 1,
                        at: Instant::now() + backoff(full_before),
                    });
                    return Err(first_error.unwrap_or(e));
                }
                Err(e) => {
                    let wait = backoff(failures);
                    let retry = Retry {
                        version,
                        failures: failures + 1,
                        at: Instant::now() + wait,
                    };
                    lock(&self.inner.offline_retry).insert(id, retry);
                    first_error.get_or_insert(e);
                }
            }
        }
        *lock(&self.inner.offline_full) = None;
        first_error.map_or(Ok(()), Err)
    }

    async fn fetch_file(&self, id: NodeId, version: u64, size: u64) -> Result<()> {
        // unconfirmed edits are already local and are never dropped; a file whose cached bytes
        // cover its size has nothing left to ask for, so no block of it is looked at
        if self
            .inner
            .cache
            .entry(id)?
            .is_some_and(|e| e.dirty || (e.version == version && e.bytes >= size))
        {
            return Ok(());
        }
        // a read-only remote view has no parts of its own
        if let Some(remote) = self.inner.catalog.remote_view_file(id)? {
            return self.fetch_view(id, version, size, &remote).await;
        }
        let parts = self
            .inner
            .db
            .with(|c| parts_in(c, id, version, "live", 0, size))?;
        for p in parts {
            let cached = |k: u64| {
                self.inner
                    .cache
                    .holds_block(id, version, p.offset + k * p.block_size)
            };
            let mut k = 0;
            while k < p.nblocks() {
                if cached(k)? {
                    k += 1;
                    continue;
                }
                let mut k1 = k;
                while k1 + 1 < p.nblocks() && k1 + 1 - k < MAX_RUN_BLOCKS && !cached(k1 + 1)? {
                    k1 += 1;
                }
                self.check_offline_room((k..=k1).map(|j| p.block_len(j)).sum())?;
                let data = self.fetch_run(&p, k, k1).await?;
                for j in k..=k1 {
                    let blk = &data[((j - k) * p.block_size) as usize..][..p.block_len(j) as usize];
                    if !self.cache_block(id, version, &p, j, blk)? {
                        return self.refused(id, version);
                    }
                }
                k = k1 + 1;
            }
        }
        Ok(())
    }

    async fn fetch_view(&self, id: NodeId, version: u64, size: u64, r: &RemoteRef) -> Result<()> {
        let grain = self.inner.cfg.block_size;
        let cached = |off: u64| self.inner.cache.holds_block(id, version, off);
        let mut start = 0;
        while start < size {
            if cached(start)? {
                start += grain;
                continue;
            }
            let mut end = start + grain;
            while end < size && end - start < grain * MAX_RUN_BLOCKS && !cached(end)? {
                end += grain;
            }
            let want = end.min(size) - start;
            self.check_offline_room(want)?;
            let data = {
                let _permit = self
                    .inner
                    .remote
                    .acquire()
                    .await
                    .map_err(|_| CoreError::Cancelled)?;
                self.inner.storage.get_range(r, start, want).await?
            };
            if data.len() as u64 != want {
                return Err(CoreError::Integrity("short read from remote view".into()));
            }
            for (j, block) in (0..).zip(data.chunks(grain as usize)) {
                if !self.cache_block_at(id, version, start + j * grain, block)? {
                    return self.refused(id, version);
                }
            }
            start = end;
        }
        Ok(())
    }
}
