//! Single SQLite database shared by catalog, cache index and upload queue.
//!
//! One connection behind a mutex: every critical section is short, synchronous and never
//! spans an `.await`.

use crate::error::{CoreError, Result};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

/// Ordered migrations with explicit versions so parallel feature branches can leave a gap.
const MIGRATIONS: &[(u32, &str)] = &[
    (1, include_str!("schema_v1.sql")),
    (2, include_str!("schema_v2.sql")),
    (3, include_str!("schema_v3.sql")),
    (4, include_str!("schema_v4.sql")),
    (5, include_str!("schema_v5.sql")),
    (6, include_str!("schema_v6.sql")),
    (7, include_str!("schema_v7.sql")),
    (8, include_str!("schema_v8.sql")),
    (9, include_str!("schema_v9.sql")),
    (10, include_str!("schema_v10.sql")),
    (11, include_str!("schema_v11.sql")),
    (12, include_str!("schema_v12.sql")),
    (13, include_str!("schema_v13.sql")),
    (14, include_str!("schema_v14.sql")),
    (15, include_str!("schema_v15.sql")),
    (16, include_str!("schema_v16.sql")),
    (17, include_str!("schema_v17.sql")),
    (18, include_str!("schema_v18.sql")),
    (19, include_str!("schema_v19.sql")),
    (20, include_str!("schema_v20.sql")),
    (22, include_str!("schema_v22.sql")),
    (23, include_str!("schema_v23.sql")),
    (24, include_str!("schema_v24.sql")),
    (25, include_str!("schema_v25.sql")),
    (26, include_str!("schema_v26.sql")),
    (27, include_str!("schema_v27.sql")),
    (28, include_str!("schema_v28.sql")),
    (29, include_str!("schema_v29.sql")),
    (30, include_str!("schema_v30.sql")),
];

pub const CURRENT_SCHEMA_VERSION: u32 = 30;

#[derive(Clone)]
pub struct Db {
    conn: Arc<Mutex<Connection>>,
    /// WAL readers do not wait for the writer, so lookups and listings never sit behind its
    /// commits; the slower reports have a connection of their own and do not hold those up.
    read: Arc<Mutex<Connection>>,
    report: Arc<Mutex<Connection>>,
    durable_commits: Arc<AtomicU64>,
    commits: Arc<AtomicU64>,
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn next_retention_timestamp(previous: Option<i64>, wall_clock_ms: i64) -> i64 {
    previous.map_or(wall_clock_ms, |last| {
        wall_clock_ms.max(last.saturating_add(1))
    })
}

pub(crate) fn next_retention_timestamp_tx(c: &Connection) -> Result<i64> {
    let clock: Option<i64> = c
        .query_row(
            "SELECT value FROM meta WHERE key = 'retention_clock_ms'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let floor: Option<i64> = c
        .query_row(
            "SELECT value FROM meta WHERE key = 'snapshot_floor_ms'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let max_obsolete: i64 = c.query_row(
        "SELECT COALESCE(MAX(obsolete_at), 0) FROM parts",
        [],
        |row| row.get(0),
    )?;
    let previous = clock.into_iter().chain(floor).chain([max_obsolete]).max();
    if clock.is_none()
        && let Some(floor) = floor
    {
        // Older releases used wall-clock values. Clamp already obsolete parts to the current
        // retained floor before switching to the durable logical clock.
        c.execute(
            "UPDATE parts SET obsolete_at = ?1 WHERE state = 'obsolete' AND obsolete_at < ?1",
            [floor],
        )?;
    }
    let next = next_retention_timestamp(previous, now_ms());
    c.execute(
        "INSERT INTO meta(key, value) VALUES ('retention_clock_ms', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [next],
    )?;
    Ok(next)
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        let mut conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        migrate(&mut conn)?;
        index_upload_queue(&mut conn)?;
        let reader = || -> Result<Arc<Mutex<Connection>>> {
            let reader = Connection::open(path)?;
            reader.pragma_update(None, "query_only", true)?;
            reader.busy_timeout(std::time::Duration::from_secs(10))?;
            Ok(Arc::new(Mutex::new(reader)))
        };
        // An in-memory or temporary database exists only in its own connection: another one
        // would open an empty database, so reads share it.
        let private = conn.path().is_none_or(str::is_empty);
        let conn = Arc::new(Mutex::new(conn));
        let (read, report) = if private {
            (conn.clone(), conn.clone())
        } else {
            (reader()?, reader()?)
        };
        Ok(Self {
            conn,
            read,
            report,
            durable_commits: Arc::default(),
            commits: Arc::default(),
        })
    }

    /// Write a consistent, self-contained copy of the namespace and part tables to `dest`
    /// (which must not exist) and return the time (ms) it was taken. The copy describes the
    /// PUBLISHED state: file sizes are those of the published versions, so pending extends,
    /// truncates and unpublished uploads are not part of it. Local-only state (cache index,
    /// upload jobs) is left out.
    pub fn export_to(&self, dest: &Path) -> Result<i64> {
        self.export_to_inner(dest, false).map(|(taken, _)| taken)
    }

    /// Export the published catalog and return a semantic fingerprint of the exported state.
    /// The fingerprint excludes local-only metadata and retention timestamps, while retaining
    /// namespace and remote-part content so repeated exports of unchanged state have one identity.
    pub fn export_to_with_fingerprint(&self, dest: &Path) -> Result<(i64, [u8; 32])> {
        let (taken, fingerprint) = self.export_to_inner(dest, true)?;
        Ok((taken, fingerprint.expect("fingerprint requested").0))
    }

    /// Like [`Db::export_to_with_fingerprint`], plus the saved-content identity: the same
    /// state without access times, which change on every read and are not worth keeping.
    pub fn export_to_with_identities(&self, dest: &Path) -> Result<(i64, [u8; 32], [u8; 32])> {
        let (taken, ids) = self.export_to_inner(dest, true)?;
        let (full, saved) = ids.expect("fingerprint requested");
        Ok((taken, full, saved))
    }

    #[allow(clippy::type_complexity)]
    fn export_to_inner(
        &self,
        dest: &Path,
        fingerprint: bool,
    ) -> Result<(i64, Option<([u8; 32], [u8; 32])>)> {
        let path = dest
            .to_str()
            .ok_or_else(|| CoreError::InvalidName("non-UTF-8 path".into()))?;
        let taken = self.retention_timestamp()?;
        self.with(|c| Ok(c.execute("VACUUM INTO ?1", [path])?))?;
        let copy = Connection::open(dest)?;
        copy.execute_batch(
            // a file still being copied in is no part of the drive: nothing of it is saved
            "DELETE FROM parts WHERE node IN (SELECT node FROM direct_copies);
             UPDATE nodes SET deleted = 1 WHERE id IN (SELECT node FROM direct_copies);
             DELETE FROM direct_copies;
             DELETE FROM cache_blocks; DELETE FROM dirty_blocks; DELETE FROM cache_entries; DELETE FROM upload_jobs; DELETE FROM upload_attempts; DELETE FROM bundle_members;
             UPDATE parts SET state = 'obsolete' WHERE state = 'staged';
             UPDATE nodes SET size = COALESCE((SELECT SUM(len) FROM parts
                 WHERE parts.node = nodes.id AND parts.version = nodes.version AND parts.state = 'live'), 0)
              WHERE kind = 1 AND id NOT IN (SELECT node FROM remote_view_files);
             VACUUM;",
        )?;
        // Keep the snapshot's creation boundary so a joining PC can retain newer local files,
        // including imports and empty files that have no upload or cache row.
        let node_floor: i64 =
            copy.query_row("SELECT COALESCE(MAX(id), 0) FROM nodes", [], |r| r.get(0))?;
        copy.execute(
            "INSERT INTO meta(key, value) VALUES ('sync_join_node_floor', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [node_floor],
        )?;
        let fingerprint = fingerprint
            .then(|| -> Result<_> {
                Ok((
                    catalog_fingerprint(&copy, true)?,
                    catalog_fingerprint(&copy, false)?,
                ))
            })
            .transpose()?;
        Ok((taken, fingerprint))
    }

    /// Reserve a durable, monotonically increasing timestamp for snapshot retention ordering.
    pub(crate) fn retention_timestamp(&self) -> Result<i64> {
        self.tx_durable(next_retention_timestamp_tx)
    }

    /// Run `f` without a transaction (reads, single statements).
    pub fn with<R>(&self, f: impl FnOnce(&Connection) -> Result<R>) -> Result<R> {
        f(&self.conn.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Run the read-only `f` on one snapshot of the committed state, without waiting for a
    /// write in progress. For lookups and listings; never for a read that a write depends on.
    pub fn read<R>(&self, f: impl FnOnce(&Connection) -> Result<R>) -> Result<R> {
        snapshot_read(&self.read, f)
    }

    /// Like [`Db::read`], for the progress and statistics queries that walk many rows.
    pub fn report<R>(&self, f: impl FnOnce(&Connection) -> Result<R>) -> Result<R> {
        snapshot_read(&self.report, f)
    }

    /// Run `f` in a transaction: commit on `Ok`, roll back on `Err`.
    pub fn tx<R>(&self, f: impl FnOnce(&Connection) -> Result<R>) -> Result<R> {
        let mut conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        let tx = conn.transaction()?;
        let out = f(&tx)?;
        tx.commit()?;
        self.commits.fetch_add(1, Ordering::Relaxed);
        Ok(out)
    }

    /// Number of transactions so far, fsynced or not.
    pub fn commits(&self) -> u64 {
        self.commits.load(Ordering::Relaxed) + self.durable_commits()
    }

    /// Number of fsynced commits so far (each costs a disk flush: keep them off hot paths).
    pub fn durable_commits(&self) -> u64 {
        self.durable_commits.load(Ordering::Relaxed)
    }

    /// [`Db::tx_durable`] when `durable`, otherwise [`Db::tx`]: for a commit whose durability
    /// depends on what the caller is about to discard.
    pub fn tx_as<R>(&self, durable: bool, f: impl FnOnce(&Connection) -> Result<R>) -> Result<R> {
        if durable {
            self.tx_durable(f)
        } else {
            self.tx(f)
        }
    }

    /// Like [`Db::tx`] but the commit is fsynced even in WAL/NORMAL mode (used by `flush`).
    pub fn tx_durable<R>(&self, f: impl FnOnce(&Connection) -> Result<R>) -> Result<R> {
        let mut conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        self.durable_commits.fetch_add(1, Ordering::Relaxed);
        conn.pragma_update(None, "synchronous", "FULL")?;
        let out = (|| {
            let tx = conn.transaction()?;
            let out = f(&tx)?;
            tx.commit()?;
            Ok(out)
        })();
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        out
    }
}

fn snapshot_read<R>(
    conn: &Mutex<Connection>,
    f: impl FnOnce(&Connection) -> Result<R>,
) -> Result<R> {
    let conn = conn.lock().unwrap_or_else(PoisonError::into_inner);
    // Dropped unfinished: it only pins one snapshot for the statements of `f`.
    let tx = conn.unchecked_transaction()?;
    f(&tx)
}

fn hash_field(hasher: &mut blake3::Hasher, tag: u8, value: &[u8]) {
    hasher.update(&[tag]);
    hasher.update(&(value.len() as u64).to_le_bytes());
    hasher.update(value);
}

fn hash_i64(hasher: &mut blake3::Hasher, value: i64) {
    hash_field(hasher, b'i', &value.to_le_bytes());
}

fn hash_optional_i64(hasher: &mut blake3::Hasher, value: Option<i64>) {
    match value {
        Some(value) => hash_i64(hasher, value),
        None => hash_field(hasher, b'n', &[]),
    }
}

fn hash_text(hasher: &mut blake3::Hasher, value: &str) {
    hash_field(hasher, b's', value.as_bytes());
}

fn hash_blob(hasher: &mut blake3::Hasher, value: &[u8]) {
    hash_field(hasher, b'b', value);
}

/// Hash the user-visible namespace and live remote content from an exported catalog. Fields are
/// encoded with type tags and lengths so concatenated values cannot be ambiguous. Retention
/// timestamps, obsolete parts, caches, and upload bookkeeping do not affect this identity.
fn catalog_fingerprint(connection: &Connection, with_atime: bool) -> Result<[u8; 32]> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"telefs-catalog-identity-v1");
    {
        let mut statement = connection.prepare(
            "SELECT id, parent, name, name_key, kind,
                    CASE WHEN kind = 1 THEN COALESCE((
                        SELECT SUM(len) FROM parts
                        WHERE parts.node = nodes.id
                          AND parts.version = nodes.version
                          AND parts.state = 'live'
                    ), 0) ELSE size END,
                    mtime, ctime, version, atime, readonly
             FROM nodes WHERE deleted = 0 ORDER BY id",
        )?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            hasher.update(b"N");
            hash_i64(&mut hasher, row.get(0)?);
            hash_optional_i64(&mut hasher, row.get(1)?);
            hash_text(&mut hasher, &row.get::<_, String>(2)?);
            hash_text(&mut hasher, &row.get::<_, String>(3)?);
            hash_i64(&mut hasher, row.get(4)?);
            hash_i64(&mut hasher, row.get(5)?);
            hash_i64(&mut hasher, row.get(6)?);
            hash_i64(&mut hasher, row.get(7)?);
            hash_i64(&mut hasher, row.get(8)?);
            if with_atime {
                hash_i64(&mut hasher, row.get(9)?);
            }
            hash_i64(&mut hasher, row.get(10)?);
        }
    }
    {
        let mut statement = connection.prepare(
            "SELECT id, node, version, idx, offset, len, hash, remote_ref,
                    block_size, block_hashes, overhead, seal_version, seal_node, ref_offset
             FROM parts WHERE state = 'live' ORDER BY id",
        )?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            hasher.update(b"P");
            hash_i64(&mut hasher, row.get(0)?);
            hash_i64(&mut hasher, row.get(1)?);
            hash_i64(&mut hasher, row.get(2)?);
            hash_i64(&mut hasher, row.get(3)?);
            hash_i64(&mut hasher, row.get(4)?);
            hash_i64(&mut hasher, row.get(5)?);
            hash_blob(&mut hasher, &row.get::<_, Vec<u8>>(6)?);
            hash_text(&mut hasher, &row.get::<_, String>(7)?);
            hash_i64(&mut hasher, row.get(8)?);
            hash_blob(&mut hasher, &row.get::<_, Vec<u8>>(9)?);
            hash_i64(&mut hasher, row.get(10)?);
            // a part reused under a later version keeps the identity it was sealed under;
            // ordinary parts hash exactly as before
            let seal: i64 = row.get(11)?;
            if seal >= 0 {
                hasher.update(b"S");
                hash_i64(&mut hasher, seal);
            }
            let seal_node: i64 = row.get(12)?;
            if seal_node >= 0 {
                hasher.update(b"N");
                hash_i64(&mut hasher, seal_node);
            }
            // only bundled parts have one, so other catalogs keep their identity
            let ref_offset: i64 = row.get(13)?;
            if ref_offset != 0 {
                hasher.update(b"R");
                hash_i64(&mut hasher, ref_offset);
            }
        }
    }
    Ok(*hasher.finalize().as_bytes())
}

/// Numbers the small files of the queue in packages of up to 1000, in the order they are queued
/// (`pack`), for the upload list. `pack_first` is the first package of the same copy: the count
/// starts over once nothing packaged is left to send and the file queued began over 30 s after the
/// last one was sent, as uploads that catch up with a copy leave nothing to send in the middle of
/// it. 1048576 is the agent's small-file limit.
/// Additive like the rest of [`index_upload_queue`]; a queue older than this is packaged once.
fn package_upload_queue(tx: &Connection) -> Result<()> {
    let present: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('upload_jobs') WHERE name = 'pack')",
        [],
        |r| r.get(0),
    )?;
    if !present {
        tx.execute_batch(
            "ALTER TABLE upload_jobs ADD COLUMN pack INTEGER;
             ALTER TABLE upload_jobs ADD COLUMN pack_first INTEGER;
             CREATE TABLE upload_pack_cursor(
                 pack INTEGER NOT NULL, filled INTEGER NOT NULL, first INTEGER NOT NULL);
             WITH pending(node, at) AS (
                 SELECT j.node, ROW_NUMBER() OVER (ORDER BY j.node) - 1
                 FROM upload_jobs j JOIN nodes n ON n.id = j.node
                 WHERE j.state NOT IN ('staged', 'remote_confirmed') AND n.size <= 1048576
             )
             UPDATE upload_jobs SET pack = pending.at / 1000 + 1, pack_first = 1
                 FROM pending WHERE upload_jobs.node = pending.node;
             INSERT INTO upload_pack_cursor
                 SELECT COALESCE(MAX(pack), 0),
                        CASE WHEN MAX(pack) IS NULL THEN 1000 ELSE
                            (SELECT COUNT(*) FROM upload_jobs
                             WHERE pack = (SELECT MAX(pack) FROM upload_jobs)) END,
                        1
                 FROM upload_jobs;",
        )?;
    }
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS upload_jobs_unsent_pack ON upload_jobs(pack)
             WHERE pack IS NOT NULL AND state <> 'remote_confirmed';
         CREATE INDEX IF NOT EXISTS upload_jobs_sent_at ON upload_jobs(updated_at)
             WHERE state = 'remote_confirmed';
         DROP TRIGGER IF EXISTS upload_jobs_pack;
         CREATE TRIGGER upload_jobs_pack AFTER UPDATE OF state ON upload_jobs
         WHEN NEW.state = 'queued' AND NEW.pack IS NULL
             AND (SELECT size FROM nodes WHERE id = NEW.node) <= 1048576
         BEGIN
             UPDATE upload_pack_cursor SET first = pack + 1, filled = 1000
                 WHERE NOT EXISTS (SELECT 1 FROM upload_jobs
                                   WHERE pack IS NOT NULL AND state <> 'remote_confirmed')
                     AND COALESCE(NEW.first_byte_at, NEW.updated_at) > 30000 + COALESCE(
                         (SELECT MAX(updated_at) FROM upload_jobs
                          WHERE state = 'remote_confirmed'), 0);
             UPDATE upload_pack_cursor SET pack = pack + 1, filled = 0 WHERE filled >= 1000;
             UPDATE upload_pack_cursor SET filled = filled + 1;
             UPDATE upload_jobs SET pack = (SELECT pack FROM upload_pack_cursor),
                 pack_first = (SELECT first FROM upload_pack_cursor) WHERE node = NEW.node;
         END;",
    )?;
    Ok(())
}

/// Indexes the upload queue. `blocked` mirrors `cache_entries.write_pending` onto the job, so
/// claiming never walks the jobs being written. Additive, and kept by triggers for releases that
/// do not know the column, so it takes no schema version.
fn index_upload_queue(conn: &mut Connection) -> Result<()> {
    // It reads, then writes: a deferred transaction fails at once, busy timeout or not, while
    // another connection is writing. Taking the write lock first waits for it.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let present: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('upload_jobs') WHERE name = 'blocked')",
        [],
        |r| r.get(0),
    )?;
    if !present {
        tx.execute_batch("ALTER TABLE upload_jobs ADD COLUMN blocked INTEGER NOT NULL DEFAULT 0")?;
    }
    // `listed_id`: the upload identity the window is given, kept for a whole writing session
    // while `upload_id` rotates with every change. NULL: `upload_id` itself.
    let present: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('upload_jobs') WHERE name = 'listed_id')",
        [],
        |r| r.get(0),
    )?;
    if !present {
        tx.execute_batch("ALTER TABLE upload_jobs ADD COLUMN listed_id BLOB")?;
    }
    package_upload_queue(&tx)?;
    // `send_rank`: what is sent first, highest first. Files that are packaged (up to 1 MiB) are
    // above every other, which rank by size. Kept here so claiming reads it from an index.
    let present: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('upload_jobs') WHERE name = 'send_rank')",
        [],
        |r| r.get(0),
    )?;
    if !present {
        tx.execute_batch(
            "ALTER TABLE upload_jobs ADD COLUMN send_rank INTEGER NOT NULL
                 DEFAULT 9223372036854775807",
        )?;
    }
    tx.execute_batch(
        "CREATE TRIGGER IF NOT EXISTS upload_jobs_rank_job AFTER INSERT ON upload_jobs BEGIN
             UPDATE upload_jobs SET send_rank = COALESCE(
                 (SELECT size FROM nodes WHERE id = NEW.node AND size > 1048576),
                 9223372036854775807)
             WHERE node = NEW.node;
         END;
         CREATE TRIGGER IF NOT EXISTS upload_jobs_rank_size AFTER UPDATE OF size ON nodes BEGIN
             UPDATE upload_jobs SET send_rank =
                 CASE WHEN NEW.size > 1048576 THEN NEW.size ELSE 9223372036854775807 END
             WHERE node = NEW.id;
         END;
         UPDATE upload_jobs SET send_rank = n.size FROM nodes n
             WHERE n.id = upload_jobs.node AND n.size > 1048576 AND send_rank <> n.size;
         CREATE INDEX IF NOT EXISTS upload_jobs_send
             ON upload_jobs(state, blocked, send_rank DESC, next_attempt_at, node);",
    )?;
    // `open_write`: a handle wrote and was not closed yet. `content_lost`: a never published
    // file whose empty node is not its content (1: bytes lost or discarded, 2: being created,
    // 3: being saved over after 1, 4: being imported).
    for (table, column) in [("cache_entries", "open_write"), ("nodes", "content_lost")] {
        let present: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
            [table, column],
            |r| r.get(0),
        )?;
        if !present {
            tx.execute_batch(&format!(
                "ALTER TABLE {table} ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0"
            ))?;
        }
    }
    // Files a restart lost because they were only in RAM, until the user dismisses the list.
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS lost_files(node INTEGER PRIMARY KEY, path TEXT NOT NULL)",
    )?;
    tx.execute_batch(
        "CREATE TRIGGER IF NOT EXISTS upload_jobs_blocked_job AFTER INSERT ON upload_jobs BEGIN
             UPDATE upload_jobs SET blocked = EXISTS(
                 SELECT 1 FROM cache_entries WHERE node = NEW.node AND write_pending = 1)
             WHERE node = NEW.node;
         END;
         CREATE TRIGGER IF NOT EXISTS upload_jobs_blocked_entry AFTER INSERT ON cache_entries BEGIN
             UPDATE upload_jobs SET blocked = NEW.write_pending WHERE node = NEW.node;
         END;
         CREATE TRIGGER IF NOT EXISTS upload_jobs_blocked_write
         AFTER UPDATE OF write_pending ON cache_entries BEGIN
             UPDATE upload_jobs SET blocked = NEW.write_pending WHERE node = NEW.node;
         END;
         CREATE TRIGGER IF NOT EXISTS upload_jobs_blocked_gone AFTER DELETE ON cache_entries BEGIN
             UPDATE upload_jobs SET blocked = 0 WHERE node = OLD.node;
         END;
         UPDATE upload_jobs SET blocked = 1 - blocked WHERE blocked <> EXISTS(
             SELECT 1 FROM cache_entries e WHERE e.node = upload_jobs.node AND e.write_pending = 1);
         -- kept sums of `cache_entries`, which every write of every file asks for
         CREATE TABLE IF NOT EXISTS cache_totals(
             id INTEGER PRIMARY KEY CHECK (id = 1),
             bytes INTEGER NOT NULL, dirty INTEGER NOT NULL);
         INSERT OR REPLACE INTO cache_totals
             SELECT 1, COALESCE(SUM(bytes), 0),
                    COALESCE(SUM(CASE WHEN dirty = 1 THEN bytes END), 0)
             FROM cache_entries;
         CREATE TRIGGER IF NOT EXISTS cache_totals_insert AFTER INSERT ON cache_entries BEGIN
             UPDATE cache_totals SET bytes = bytes + NEW.bytes,
                 dirty = dirty + CASE WHEN NEW.dirty = 1 THEN NEW.bytes ELSE 0 END;
         END;
         CREATE TRIGGER IF NOT EXISTS cache_totals_delete AFTER DELETE ON cache_entries BEGIN
             UPDATE cache_totals SET bytes = bytes - OLD.bytes,
                 dirty = dirty - CASE WHEN OLD.dirty = 1 THEN OLD.bytes ELSE 0 END;
         END;
         CREATE TRIGGER IF NOT EXISTS cache_totals_update
         AFTER UPDATE OF bytes, dirty ON cache_entries BEGIN
             UPDATE cache_totals SET bytes = bytes + NEW.bytes - OLD.bytes,
                 dirty = dirty + CASE WHEN NEW.dirty = 1 THEN NEW.bytes ELSE 0 END
                     - CASE WHEN OLD.dirty = 1 THEN OLD.bytes ELSE 0 END;
         END;
         CREATE INDEX IF NOT EXISTS upload_jobs_due
             ON upload_jobs(state, next_attempt_at, node);
         CREATE INDEX IF NOT EXISTS upload_jobs_claim
             ON upload_jobs(state, blocked, next_attempt_at, node);
         -- a file's rows are looked up by node in every state, which `parts_current` (partial)
         -- cannot serve: without these, each file and each progress row read the whole table
         CREATE INDEX IF NOT EXISTS parts_node ON parts(node, version, idx);
         CREATE INDEX IF NOT EXISTS bundle_members_node ON bundle_members(node);
         CREATE INDEX IF NOT EXISTS parts_staged ON parts(len) WHERE state = 'staged';",
    )?;
    // Direct upload, all additive so that an older release ignores it. `direct_copies`: files
    // still being copied in, removed whole if they never publish. `keep_until`: until when what
    // such a copy sent is kept for a new one. The hashes say what an unanswered send holds.
    tx.execute_batch("CREATE TABLE IF NOT EXISTS direct_copies(node INTEGER PRIMARY KEY)")?;
    for (table, column, kind) in [
        ("parts", "keep_until", "INTEGER NOT NULL DEFAULT 0"),
        (
            "upload_attempts",
            "keep_until",
            "INTEGER NOT NULL DEFAULT 0",
        ),
        ("upload_attempts", "hash", "BLOB"),
        ("upload_attempts", "block_hashes", "BLOB"),
        ("upload_attempts", "content_hash", "BLOB"),
    ] {
        let present: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
            [table, column],
            |r| r.get(0),
        )?;
        if !present {
            tx.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {kind}"))?;
        }
    }
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS parts_kept ON parts(remote_ref) WHERE keep_until > 0",
    )?;
    tx.commit()?;
    Ok(())
}

fn migrate(conn: &mut Connection) -> Result<()> {
    migrate_with(conn, MIGRATIONS, CURRENT_SCHEMA_VERSION)
}

fn migrate_with(
    conn: &mut Connection,
    migrations: &[(u32, &str)],
    current_schema_version: u32,
) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations(
            version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL)",
    )?;
    let current: u32 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |r| r.get(0),
    )?;
    if current > current_schema_version {
        return Err(CoreError::UnsupportedSchema(current));
    }
    let mut applied = HashSet::new();
    {
        let mut statement = conn.prepare("SELECT version FROM schema_migrations")?;
        for version in statement.query_map([], |r| r.get::<_, u32>(0))? {
            applied.insert(version?);
        }
    }
    for &(version, sql) in migrations {
        if applied.contains(&version) {
            continue;
        }
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (?1, ?2)",
            (version, now_ms()),
        )?;
        tx.commit()?;
    }
    Ok(())
}

/// A database as the release with catalog schema `upto` made it.
#[cfg(test)]
pub(crate) fn apply_schema(c: &Connection, upto: u32) {
    c.execute_batch(
        "CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL)",
    )
    .unwrap();
    for &(version, sql) in MIGRATIONS.iter().filter(|m| m.0 <= upto) {
        c.execute_batch(sql).unwrap();
        c.execute("INSERT INTO schema_migrations VALUES (?1, 0)", [version])
            .unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_waits_for_a_writer_still_finishing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.db");
        drop(Db::open(&path).unwrap());
        let writer = Connection::open(&path).unwrap();
        writer
            .execute_batch("BEGIN IMMEDIATE; INSERT INTO meta(key, value) VALUES ('held', 1);")
            .unwrap();
        let commit = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(500));
            writer.execute_batch("COMMIT").unwrap();
        });

        let opened = Db::open(&path);

        commit.join().unwrap();
        opened.expect("opening waits for the writer instead of failing");
    }

    #[test]
    fn retention_timestamps_do_not_move_backwards_with_the_wall_clock() {
        assert!(
            next_retention_timestamp(Some(1_000), 500) > 1_000,
            "a backward wall-clock jump must not make post-snapshot parts appear older"
        );
    }

    /// Run `read` while another thread is in the middle of a write transaction.
    fn answers_during_a_write<T: Send>(db: &Db, read: impl FnOnce() -> T + Send) -> bool {
        let (entered, in_write) = std::sync::mpsc::channel();
        let (release, finish) = std::sync::mpsc::channel::<()>();
        let (answered, answer) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                db.tx(|_| {
                    entered.send(()).unwrap();
                    finish.recv().unwrap();
                    Ok(())
                })
                .unwrap();
            });
            in_write.recv().unwrap();
            scope.spawn(move || answered.send(read()).unwrap());
            // only bounds the failure: a read on its own connection answers at once
            let ok = answer
                .recv_timeout(std::time::Duration::from_secs(5))
                .is_ok();
            release.send(()).unwrap();
            ok
        })
    }

    #[test]
    fn catalog_reads_do_not_wait_for_a_write_in_progress() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("r.db")).unwrap();
        let catalog = crate::catalog::Catalog::new(db.clone());
        catalog.create(crate::catalog::ROOT_ID, "a").unwrap();
        assert!(answers_during_a_write(&db, || {
            catalog.list(crate::catalog::ROOT_ID).unwrap()
        }));
        let queue = crate::queue::Queue::new(db.clone(), Default::default());
        assert!(answers_during_a_write(&db, || queue.stats().unwrap()));
    }

    #[test]
    fn a_private_database_is_read_back_after_a_write() {
        for path in [":memory:", "", "file::memory:"] {
            let db = Db::open(Path::new(path)).unwrap();
            let catalog = crate::catalog::Catalog::new(db.clone());
            catalog.create(crate::catalog::ROOT_ID, "a").unwrap();
            let listed = catalog.list(crate::catalog::ROOT_ID).unwrap();
            assert_eq!(listed.len(), 1, "{path:?}");
            let queue = crate::queue::Queue::new(db, Default::default());
            queue.stats().unwrap();
        }
    }

    #[test]
    fn upgrading_counts_the_files_already_stored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(
                "CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL)",
            )
            .unwrap();
            for &(version, sql) in MIGRATIONS.iter().take(16) {
                c.execute_batch(sql).unwrap();
                c.execute("INSERT INTO schema_migrations VALUES (?1, 0)", [version])
                    .unwrap();
            }
            c.execute_batch(
                "INSERT INTO nodes(parent, name, name_key, kind, size, mtime, ctime, deleted)
                 VALUES (1, 'a', 'A', 1, 10, 0, 0, 0), (1, 'b', 'B', 1, 32, 0, 0, 0),
                        (1, 'gone', 'GONE', 1, 999, 0, 0, 1)",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        assert_eq!(crate::catalog::Catalog::new(db).used_bytes().unwrap(), 42);
    }

    #[test]
    fn creates_schema_with_version_row_and_wal() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("c.db")).unwrap();
        db.with(|c| {
            let v: u32 = c.query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
                r.get(0)
            })?;
            assert_eq!(v, CURRENT_SCHEMA_VERSION);
            let mode: String = c.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
            assert_eq!(mode, "wal");
            let fk: bool = c.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
            assert!(fk);
            Ok(())
        })
        .unwrap();
    }

    /// Regression: one file's rows were found by reading every part of the drive, so uploading
    /// and listing a queue of small files cost files x parts.
    #[test]
    fn a_files_rows_are_found_without_reading_every_part() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("c.db")).unwrap();
        for query in [
            "SELECT 1 FROM parts WHERE node = 1 AND state = 'staged'",
            "SELECT SUM(len) FROM parts WHERE node = 1 AND version = 1 AND state = 'live'",
            "UPDATE parts SET state = 'obsolete' WHERE node = 1 AND state = 'live'",
            "SELECT COUNT(*) FROM bundle_members WHERE node = 1",
        ] {
            let plan: Vec<String> = db
                .with(|c| {
                    let mut st = c.prepare(&format!("EXPLAIN QUERY PLAN {query}"))?;
                    let rows = st.query_map([], |r| r.get::<_, String>(3))?;
                    Ok(rows.collect::<rusqlite::Result<_>>()?)
                })
                .unwrap();
            assert!(
                !plan.iter().any(|step| step.starts_with("SCAN")),
                "{query}: {plan:?}"
            );
        }
        // read on every tick: only the staged rows, not all of them
        let plan: String = db
            .with(|c| {
                Ok(c.query_row(
                    "EXPLAIN QUERY PLAN SELECT SUM(len) FROM parts WHERE state = 'staged'",
                    [],
                    |r| r.get(3),
                )?)
            })
            .unwrap();
        assert!(plan.contains("parts_staged"), "{plan}");
    }

    #[test]
    fn upload_pause_schema_uses_version_eighteen() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("pause-v18.db")).unwrap();
        db.with(|c| {
            let (version, paused_column): (u32, i64) = c.query_row(
                "SELECT (SELECT version FROM schema_migrations WHERE version = 18),
                        (SELECT COUNT(*) FROM pragma_table_info('upload_jobs') WHERE name = 'paused')",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            assert_eq!(version, 18, "upload pause uses migration version 18");
            assert_eq!(paused_column, 1, "version 18 adds the pause flag");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn two_copies_of_a_shared_catalog_derive_the_same_node_uids() {
        let upgraded_uids = || -> Vec<String> {
            let mut conn = Connection::open_in_memory().unwrap();
            let old: Vec<_> = MIGRATIONS.iter().copied().filter(|m| m.0 <= 19).collect();
            migrate_with(&mut conn, &old, 19).unwrap();
            conn.execute_batch(
                "INSERT INTO nodes(id, parent, name, name_key, kind, mtime, ctime)
                 VALUES (2, 1, 'f', 'F', 1, 0, 5000), (3, 1, 'g', 'G', 1, 0, 5000);",
            )
            .unwrap();
            migrate(&mut conn).unwrap();
            conn.prepare("SELECT uid FROM nodes ORDER BY id")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap()
        };

        let first = upgraded_uids();

        assert_eq!(first, upgraded_uids());
        assert_eq!(
            first.iter().collect::<HashSet<_>>().len(),
            3,
            "root and both files stay distinct"
        );
    }

    #[test]
    fn a_missing_older_migration_is_applied_after_a_newer_one() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);
             INSERT INTO schema_migrations VALUES (18, 0);
             CREATE TABLE v18_marker(id INTEGER);",
        )
        .unwrap();
        let migrations = [
            (17, "CREATE TABLE v17_marker(id INTEGER)"),
            (18, "CREATE TABLE v18_marker(id INTEGER)"),
        ];

        migrate_with(&mut conn, &migrations, 18).unwrap();

        let (v17_applied, rows): (i64, i64) = conn
            .query_row(
                "SELECT
                    (SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'v17_marker'),
                    (SELECT COUNT(*) FROM schema_migrations)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(v17_applied, 1);
        assert_eq!(rows, 2);
    }

    #[test]
    fn an_old_database_is_upgraded_through_every_remaining_migration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(MIGRATIONS[0].1).unwrap();
            c.execute_batch(
                "CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);
                 INSERT INTO schema_migrations VALUES (1, 0);
                 INSERT INTO nodes(id, parent, name, name_key, kind, mtime, ctime) VALUES (2, 1, 'f', 'F', 1, 0, 0), (3, 1, 'g', 'G', 1, 0, 0);
                 INSERT INTO parts(node, version, idx, offset, len, hash, remote_ref, state) VALUES (2, 1, 0, 0, 5, x'00', 'r1', 'live');
                 INSERT INTO cache_entries(node, dirty, bytes, version, last_access) VALUES (2, 0, 5, 1, 0), (3, 1, 7, 0, 0);
                 INSERT INTO upload_jobs(node, state, updated_at) VALUES (3, 'queued', 0);
                 INSERT INTO cache_parts VALUES (2, 0);",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        db.with(|c| {
            let v: u32 = c.query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
                r.get(0)
            })?;
            assert_eq!(v, CURRENT_SCHEMA_VERSION);
            let (bs, overhead, hashes): (i64, i64, Vec<u8>) = c.query_row(
                "SELECT block_size, overhead, block_hashes FROM parts",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            assert_eq!(
                (bs, overhead, hashes.len()),
                (1_048_576, 0, 0),
                "old parts keep working as plaintext"
            );
            let dirty: Vec<i64> = c
                .prepare("SELECT node FROM cache_entries")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            assert_eq!(
                dirty,
                [3],
                "clean cache entries are dropped, dirty data is kept"
            );
            let upload_id_len: i64 = c.query_row(
                "SELECT length(upload_id) FROM upload_jobs WHERE node = 3",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(upload_id_len, 16, "legacy jobs receive a stable identity");
            c.query_row("SELECT COUNT(*) FROM cache_blocks", [], |r| {
                r.get::<_, i64>(0)
            })?;
            c.query_row("SELECT COUNT(*) FROM meta_text", [], |r| r.get::<_, i64>(0))?;
            let at: i64 = c.query_row("SELECT deleted_at FROM nodes WHERE id = 2", [], |r| {
                r.get(0)
            })?;
            assert_eq!(at, 0);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn preexisting_upload_attempts_are_treated_as_maybe_dispatched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v10.db");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(
                "CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);",
            )
            .unwrap();
            for &(version, migration) in MIGRATIONS.iter().take(10) {
                c.execute_batch(migration).unwrap();
                c.execute(
                    "INSERT INTO schema_migrations(version, applied_at) VALUES (?1, 0)",
                    [version],
                )
                .unwrap();
            }
            c.execute(
                "INSERT INTO upload_attempts(upload_id, publication_id, node, version, idx, offset, len,
                                             block_size, overhead)
                 VALUES (zeroblob(16), zeroblob(16), 1, 1, 0, 0, 5, 5, 0)",
                [],
            )
            .unwrap();
        }

        let db = Db::open(&path).unwrap();
        let dispatched: i64 = db
            .with(|c| Ok(c.query_row("SELECT dispatched FROM upload_attempts", [], |r| r.get(0))?))
            .unwrap();
        assert_eq!(dispatched, 1, "old attempts have an unknown send outcome");
    }

    #[test]
    fn export_copies_namespace_and_parts_but_not_local_state() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("c.db")).unwrap();
        db.with(|c| {
            c.execute("INSERT INTO nodes(parent, name, name_key, kind, mtime, ctime) VALUES (1, 'f', 'F', 1, 0, 0)", [])?;
            c.execute("INSERT INTO cache_entries(node, dirty, bytes, version, last_access) VALUES (2, 1, 5, 0, 0)", [])?;
            c.execute("INSERT INTO upload_jobs(node, state, updated_at) VALUES (2, 'queued', 0)", [])?;
            c.execute(
                "INSERT INTO upload_attempts(upload_id, publication_id, node, version, idx, offset, len, block_size, overhead)
                 VALUES (zeroblob(16), zeroblob(16), 2, 1, 0, 0, 5, 5, 0)",
                [],
            )?;
            Ok(())
        })
        .unwrap();
        let out = dir.path().join("snap.db");
        db.export_to(&out).unwrap();
        let copy = Connection::open(&out).unwrap();
        let count = |t: &str| -> i64 {
            copy.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(
            (
                count("nodes"),
                count("cache_entries"),
                count("upload_jobs"),
                count("upload_attempts")
            ),
            (2, 0, 0, 0)
        );
        assert!(db.export_to(&out).is_err(), "never overwrites");
    }

    #[test]
    fn a_pending_queue_from_before_packages_is_packaged_in_copy_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.db");
        {
            let c = Connection::open(&path).unwrap();
            apply_schema(&c, CURRENT_SCHEMA_VERSION);
            c.execute_batch(
                "WITH RECURSIVE i(n) AS (SELECT 2 UNION ALL SELECT n + 1 FROM i WHERE n < 1002)
                 INSERT INTO nodes(id, parent, name, name_key, kind, size, mtime, ctime)
                     SELECT n, 1, 'f' || n, 'F' || n, 1, 10, 0, 0 FROM i;
                 INSERT INTO upload_jobs(node, state, updated_at)
                     SELECT id, 'queued', 0 FROM nodes WHERE id > 1;",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        let packs: Vec<(i64, i64)> = db
            .with(|c| {
                let mut statement = c.prepare(
                    "SELECT pack, COUNT(*) FROM upload_jobs GROUP BY pack ORDER BY pack",
                )?;
                let rows = statement.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .unwrap();
        assert_eq!(packs, [(1, 1_000), (2, 1)]);
    }

    #[test]
    fn a_1_0_1_database_is_upgraded_to_the_current_schema_and_keeps_its_queue() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("1.0.1.db");
        {
            let mut c = Connection::open(&path).unwrap();
            // 1.0.1 shipped schema 16
            migrate_with(&mut c, &MIGRATIONS[..16], 16).unwrap();
            c.execute_batch(
                "INSERT INTO nodes(id, parent, name, name_key, kind, mtime, ctime)
                     VALUES (2, 1, 'f', 'F', 1, 0, 0);
                 INSERT INTO cache_entries(node, dirty, bytes, version, last_access)
                     VALUES (2, 1, 7, 0, 0);
                 INSERT INTO upload_jobs(node, state, updated_at) VALUES (2, 'queued', 0);",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        db.with(|c| {
            let applied: Vec<u32> = c
                .prepare("SELECT version FROM schema_migrations ORDER BY version")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            assert_eq!(applied, MIGRATIONS.iter().map(|m| m.0).collect::<Vec<_>>());
            let job: (String, bool, bool) = c.query_row(
                "SELECT state, paused, blocked FROM upload_jobs WHERE node = 2",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            assert_eq!(job, ("queued".into(), false, false));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn reopening_does_not_reapply_migrations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.db");
        drop(Db::open(&path).unwrap());
        let db = Db::open(&path).unwrap();
        let n: u32 = db
            .with(|c| Ok(c.query_row("SELECT COUNT(*) FROM schema_migrations", [], |r| r.get(0))?))
            .unwrap();
        assert_eq!(n as usize, MIGRATIONS.len());
    }

    #[test]
    fn refuses_database_from_the_future() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.db");
        let db = Db::open(&path).unwrap();
        db.with(|c| Ok(c.execute("INSERT INTO schema_migrations VALUES (99, 0)", [])?))
            .unwrap();
        drop(db);
        assert!(matches!(
            Db::open(&path),
            Err(CoreError::UnsupportedSchema(99))
        ));
    }

    #[test]
    fn failed_transaction_rolls_back_everything() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("c.db")).unwrap();
        let r: Result<()> = db.tx(|c| {
            c.execute("INSERT INTO meta(key, value) VALUES ('a', 1)", [])?;
            c.execute("INSERT INTO meta(key, value) VALUES ('b', 2)", [])?;
            Err(CoreError::Cancelled)
        });
        assert!(r.is_err());
        let n: u32 = db
            .with(|c| Ok(c.query_row("SELECT COUNT(*) FROM meta", [], |r| r.get(0))?))
            .unwrap();
        assert_eq!(n, 0);
    }
}
