//! Single SQLite database shared by catalog, cache index and upload queue.
//!
//! One connection behind a mutex: every critical section is short, synchronous and never
//! spans an `.await`.

use crate::error::{CoreError, Result};
use rusqlite::{Connection, OptionalExtension};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

/// Ordered migrations; index + 1 is the schema version.
const MIGRATIONS: &[&str] = &[
    include_str!("schema_v1.sql"),
    include_str!("schema_v2.sql"),
    include_str!("schema_v3.sql"),
    include_str!("schema_v4.sql"),
    include_str!("schema_v5.sql"),
    include_str!("schema_v6.sql"),
    include_str!("schema_v7.sql"),
    include_str!("schema_v8.sql"),
];

pub const CURRENT_SCHEMA_VERSION: u32 = MIGRATIONS.len() as u32;

#[derive(Clone)]
pub struct Db {
    conn: Arc<Mutex<Connection>>,
    durable_commits: Arc<AtomicU64>,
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
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            durable_commits: Arc::default(),
        })
    }

    /// Write a consistent, self-contained copy of the namespace and part tables to `dest`
    /// (which must not exist) and return the time (ms) it was taken. The copy describes the
    /// PUBLISHED state: file sizes are those of the published versions, so pending extends,
    /// truncates and unpublished uploads are not part of it. Local-only state (cache index,
    /// upload jobs) is left out.
    pub fn export_to(&self, dest: &Path) -> Result<i64> {
        let path = dest
            .to_str()
            .ok_or_else(|| CoreError::InvalidName("non-UTF-8 path".into()))?;
        let taken = self.retention_timestamp()?;
        self.with(|c| Ok(c.execute("VACUUM INTO ?1", [path])?))?;
        let copy = Connection::open(dest)?;
        copy.execute_batch(
            "DELETE FROM cache_blocks; DELETE FROM cache_entries; DELETE FROM upload_jobs;
             UPDATE parts SET state = 'obsolete' WHERE state = 'staged';
             UPDATE nodes SET size = COALESCE((SELECT SUM(len) FROM parts
                 WHERE parts.node = nodes.id AND parts.version = nodes.version AND parts.state = 'live'), 0)
              WHERE kind = 1;
             VACUUM;",
        )?;
        Ok(taken)
    }

    /// Reserve a durable, monotonically increasing timestamp for snapshot retention ordering.
    pub(crate) fn retention_timestamp(&self) -> Result<i64> {
        self.tx_durable(next_retention_timestamp_tx)
    }

    /// Run `f` without a transaction (reads, single statements).
    pub fn with<R>(&self, f: impl FnOnce(&Connection) -> Result<R>) -> Result<R> {
        f(&self.conn.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Run `f` in a transaction: commit on `Ok`, roll back on `Err`.
    pub fn tx<R>(&self, f: impl FnOnce(&Connection) -> Result<R>) -> Result<R> {
        let mut conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        let tx = conn.transaction()?;
        let out = f(&tx)?;
        tx.commit()?;
        Ok(out)
    }

    /// Number of fsynced commits so far (each costs a disk flush: keep them off hot paths).
    pub fn durable_commits(&self) -> u64 {
        self.durable_commits.load(Ordering::Relaxed)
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

fn migrate(conn: &mut Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations(
            version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL)",
    )?;
    let current: u32 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |r| r.get(0),
    )?;
    if current as usize > MIGRATIONS.len() {
        return Err(CoreError::UnsupportedSchema(current));
    }
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (?1, ?2)",
            (i as u32 + 1, now_ms()),
        )?;
        tx.commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retention_timestamps_do_not_move_backwards_with_the_wall_clock() {
        assert!(
            next_retention_timestamp(Some(1_000), 500) > 1_000,
            "a backward wall-clock jump must not make post-snapshot parts appear older"
        );
    }

    #[test]
    fn creates_schema_with_version_row_and_wal() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("c.db")).unwrap();
        db.with(|c| {
            let v: u32 = c.query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
                r.get(0)
            })?;
            assert_eq!(v as usize, MIGRATIONS.len());
            let mode: String = c.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
            assert_eq!(mode, "wal");
            let fk: bool = c.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
            assert!(fk);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn an_old_database_is_upgraded_through_every_remaining_migration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(MIGRATIONS[0]).unwrap();
            c.execute_batch(
                "CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);
                 INSERT INTO schema_migrations VALUES (1, 0);
                 INSERT INTO nodes(id, parent, name, name_key, kind, mtime, ctime) VALUES (2, 1, 'f', 'F', 1, 0, 0), (3, 1, 'g', 'G', 1, 0, 0);
                 INSERT INTO parts(node, version, idx, offset, len, hash, remote_ref, state) VALUES (2, 1, 0, 0, 5, x'00', 'r1', 'live');
                 INSERT INTO cache_entries(node, dirty, bytes, version, last_access) VALUES (2, 0, 5, 1, 0), (3, 1, 7, 0, 0);
                 INSERT INTO cache_parts VALUES (2, 0);",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        db.with(|c| {
            let v: u32 = c.query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
                r.get(0)
            })?;
            assert_eq!(v as usize, MIGRATIONS.len());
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
    fn export_copies_namespace_and_parts_but_not_local_state() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("c.db")).unwrap();
        db.with(|c| {
            c.execute("INSERT INTO nodes(parent, name, name_key, kind, mtime, ctime) VALUES (1, 'f', 'F', 1, 0, 0)", [])?;
            c.execute("INSERT INTO cache_entries(node, dirty, bytes, version, last_access) VALUES (2, 1, 5, 0, 0)", [])?;
            c.execute("INSERT INTO upload_jobs(node, state, updated_at) VALUES (2, 'queued', 0)", [])?;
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
            (count("nodes"), count("cache_entries"), count("upload_jobs")),
            (2, 0, 0)
        );
        assert!(db.export_to(&out).is_err(), "never overwrites");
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
