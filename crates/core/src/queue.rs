//! Upload journal: one persistent job per node.
//!
//! staged (dirty data in cache) -> queued (flushed) -> uploading -> remote_confirmed | failed.
//! "Confirmed locally" is never "persisted remotely": only `remote_confirmed` means every
//! part is on the remote and published in the catalog.

use crate::catalog::NodeId;
use crate::db::{Db, now_ms};
use crate::error::{CoreError, Result, StorageError};
use crate::storage::UploadId;
use rusqlite::{Connection, OptionalExtension};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    Staged,
    Queued,
    Uploading,
    RemoteConfirmed,
    Failed,
    /// Unflushed data after an interrupted write or reboot may be damaged. It stays out of the
    /// upload queue until the user decides (see `Volume::resolve_unverified`).
    Unverified,
}

impl JobState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Staged => "staged",
            Self::Queued => "queued",
            Self::Uploading => "uploading",
            Self::RemoteConfirmed => "remote_confirmed",
            Self::Failed => "failed",
            Self::Unverified => "unverified",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "staged" => Self::Staged,
            "queued" => Self::Queued,
            "uploading" => Self::Uploading,
            "remote_confirmed" => Self::RemoteConfirmed,
            "unverified" => Self::Unverified,
            _ => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobInfo {
    pub node: NodeId,
    pub state: JobState,
    pub attempts: u32,
    pub next_attempt_at: i64,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct QueueStats {
    pub staged: u64,
    pub queued: u64,
    pub uploading: u64,
    pub failed: u64,
    pub unverified: u64,
    /// Staged, queued or uploading files the user paused.
    pub paused: u64,
    /// Bytes of files whose latest data is not yet confirmed remotely.
    pub pending_bytes: u64,
    pub failed_bytes: u64,
    /// Cumulative bytes confirmed remotely.
    pub confirmed_bytes: u64,
    /// Cumulative transient failures that led to a retry or to giving up.
    pub retries: u64,
    /// Remote parts waiting to be deleted.
    pub obsolete_parts: u64,
}

/// Longest time one upload attempt may go without moving anything. A cut attempt is retried with
/// backoff like any transient failure; the parts it already recorded stay recorded.
pub const ATTEMPT_BUDGET: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, Copy)]
pub struct QueueConfig {
    /// First retry delay; doubles per failed attempt and is capped at one hour. A remote server's
    /// explicit retry delay can be longer and is never capped here.
    pub retry_base: Duration,
    pub max_attempts: u32,
}

impl Default for QueueConfig {
    fn default() -> Self {
        Self {
            retry_base: Duration::from_secs(2),
            max_attempts: 8,
        }
    }
}

#[derive(Clone)]
pub struct Queue {
    db: Db,
    cfg: QueueConfig,
    /// Test-only: the next `requeue` fails.
    #[cfg(test)]
    pub(crate) requeue_fails: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

fn add_meta(c: &Connection, key: &str, delta: u64) -> Result<()> {
    c.execute(
        "INSERT INTO meta(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = value + ?2",
        (key, delta as i64),
    )?;
    Ok(())
}

fn set_state(c: &Connection, node: NodeId, state: JobState) -> Result<()> {
    c.execute(
        "UPDATE upload_jobs SET state = ?1, updated_at = ?2 WHERE node = ?3",
        (state.as_str(), now_ms(), node as i64),
    )?;
    Ok(())
}

/// Runs once per uploaded file, so it must find the next due job without reading the queue.
/// Packaged files go first (the highest `send_rank`), then the others, largest first. The two are
/// looked up apart so that the size limits seek in the index instead of walking past jobs.
const CLAIM_NEXT: &str = "UPDATE upload_jobs SET state = 'uploading', updated_at = ?1
     WHERE node = COALESCE(
         (SELECT j.node FROM upload_jobs j WHERE j.state = 'queued' AND j.blocked = 0
              AND j.send_rank = 9223372036854775807 AND j.paused = 0 AND j.next_attempt_at <= ?1
              AND COALESCE((SELECT n.size FROM nodes n WHERE n.id = j.node), 0) <= ?2
          ORDER BY j.send_rank DESC, j.next_attempt_at, j.node LIMIT 1),
         (SELECT j.node FROM upload_jobs j WHERE j.state = 'queued' AND j.blocked = 0
              AND j.send_rank <= MIN(?2, 9223372036854775806) AND j.paused = 0
              AND j.next_attempt_at <= ?1
          ORDER BY j.send_rank DESC, j.next_attempt_at, j.node LIMIT 1))
     RETURNING node, COALESCE((SELECT n.size FROM nodes n WHERE n.id = upload_jobs.node), 0)";
/// [`CLAIM_NEXT`] for a worker that leaves files of `?3` bytes or less to another one.
const CLAIM_ABOVE: &str = "UPDATE upload_jobs SET state = 'uploading', updated_at = ?1
     WHERE node = COALESCE(
         (SELECT j.node FROM upload_jobs j WHERE ?3 < 1048576 AND j.state = 'queued'
              AND j.blocked = 0 AND j.send_rank = 9223372036854775807 AND j.paused = 0
              AND j.next_attempt_at <= ?1
              AND COALESCE((SELECT n.size FROM nodes n WHERE n.id = j.node), 0) <= ?2
              AND COALESCE((SELECT n.size FROM nodes n WHERE n.id = j.node), 0) > ?3
          ORDER BY j.send_rank DESC, j.next_attempt_at, j.node LIMIT 1),
         (SELECT j.node FROM upload_jobs j WHERE j.state = 'queued' AND j.blocked = 0
              AND j.send_rank <= MIN(?2, 9223372036854775806) AND j.send_rank > ?3
              AND j.paused = 0 AND j.next_attempt_at <= ?1
          ORDER BY j.send_rank DESC, j.next_attempt_at, j.node LIMIT 1))
     RETURNING node, COALESCE((SELECT n.size FROM nodes n WHERE n.id = upload_jobs.node), 0)";

impl Queue {
    pub fn new(db: Db, cfg: QueueConfig) -> Self {
        Self {
            db,
            cfg,
            #[cfg(test)]
            requeue_fails: Default::default(),
        }
    }

    /// The node has dirty data: make sure a job exists. Active jobs are left alone; finished
    /// ones (confirmed/failed) start a new cycle.
    pub(crate) fn stage_tx(c: &Connection, node: NodeId) -> Result<()> {
        let upload_id = UploadId::new_random()?;
        let at = now_ms();
        c.execute(
            "INSERT INTO upload_jobs(node, state, updated_at, upload_id, first_byte_at, paused)
             VALUES (?1, 'staged', ?2, ?3, ?2,
                 COALESCE((SELECT value FROM meta WHERE key = 'uploads_paused'), 0))
             ON CONFLICT(node) DO UPDATE SET state = 'staged', attempts = 0, next_attempt_at = 0,
                 last_error = NULL, updated_at = ?2, upload_id = ?3, first_byte_at = ?2,
                 copy_finished_at = NULL, remote_confirmed_at = NULL, paused = excluded.paused,
                 pack = CASE WHEN state = 'failed' THEN pack END
             WHERE state IN ('remote_confirmed', 'failed')",
            (node as i64, at, upload_id.as_bytes().as_slice()),
        )?;
        Ok(())
    }

    /// A content mutation starts a new remote publication generation without restarting the copy clock.
    pub(crate) fn rotate_upload_id_tx(c: &Connection, node: NodeId) -> Result<()> {
        let upload_id = UploadId::new_random()?;
        let changed = c.execute(
            "UPDATE upload_jobs SET upload_id = ?1, updated_at = ?2,
                 first_byte_at = COALESCE(first_byte_at, ?2),
                 copy_finished_at = NULL, remote_confirmed_at = NULL WHERE node = ?3",
            (upload_id.as_bytes().as_slice(), now_ms(), node as i64),
        )?;
        if changed == 0 {
            return Err(CoreError::Integrity(
                "dirty cache entry has no upload job".into(),
            ));
        }
        Ok(())
    }

    /// A part reached the remote for the first time: the job is getting somewhere, so its
    /// failures start over.
    pub(crate) fn progressed_tx(c: &Connection, node: NodeId) -> Result<()> {
        c.execute(
            "UPDATE upload_jobs SET attempts = 0 WHERE node = ?1",
            [node as i64],
        )?;
        Ok(())
    }

    /// The key is committed with the job and remains unchanged through retries and restarts.
    pub(crate) fn upload_id(&self, node: NodeId) -> Result<UploadId> {
        self.db.with(|c| {
            let bytes: Option<Vec<u8>> = c
                .query_row(
                    "SELECT upload_id FROM upload_jobs WHERE node = ?1",
                    [node as i64],
                    |r| r.get(0),
                )
                .optional()?;
            bytes
                .as_deref()
                .and_then(UploadId::from_bytes)
                .ok_or_else(|| CoreError::Integrity("upload job has no valid identity".into()))
        })
    }

    /// A writing session begins: the window knows it by the identity it has now.
    pub(crate) fn list_current_id(&self, node: NodeId) -> Result<()> {
        self.db.tx(|c| {
            c.execute(
                "UPDATE upload_jobs SET listed_id = upload_id WHERE node = ?1",
                [node as i64],
            )?;
            Ok(())
        })
    }

    /// The identity of this upload as the window knows it.
    pub(crate) fn listed_id(&self, node: NodeId) -> Result<UploadId> {
        self.db.with(|c| {
            let bytes: Option<Vec<u8>> = c
                .query_row(
                    "SELECT COALESCE(listed_id, upload_id) FROM upload_jobs WHERE node = ?1",
                    [node as i64],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            bytes
                .as_deref()
                .and_then(UploadId::from_bytes)
                .ok_or_else(|| CoreError::Integrity("upload job has no valid identity".into()))
        })
    }

    /// Persist a pause or resume only for the selected publication. A resume also tries a failed
    /// job again, as a fresh attempt; all other job state stays intact.
    pub(crate) fn set_paused(
        &self,
        node: NodeId,
        upload_id: UploadId,
        paused: bool,
    ) -> Result<bool> {
        self.db.tx_durable(|c| {
            let changed = if paused {
                c.execute(
                    "UPDATE upload_jobs SET paused = 1, updated_at = ?1
                     WHERE node = ?2 AND upload_id = ?3 AND state IN ('staged', 'queued', 'uploading')",
                    (now_ms(), node as i64, upload_id.as_bytes().as_slice()),
                )?
            } else {
                c.execute(
                    "UPDATE upload_jobs SET paused = 0,
                         state = CASE WHEN state = 'failed' THEN 'queued' ELSE state END,
                         attempts = CASE WHEN state = 'failed' THEN 0 ELSE attempts END,
                         next_attempt_at = CASE WHEN state = 'failed' THEN 0 ELSE next_attempt_at END,
                         last_error = CASE WHEN state = 'failed' THEN NULL ELSE last_error END,
                         updated_at = ?1
                     WHERE node = ?2 AND upload_id = ?3 AND (paused = 1 OR state = 'failed')
                       AND state IN ('staged', 'queued', 'uploading', 'failed')",
                    (now_ms(), node as i64, upload_id.as_bytes().as_slice()),
                )?
            };
            Ok(changed > 0)
        })
    }

    /// Resume every paused job, or only those of package `pack`; a failed one starts over.
    pub(crate) fn resume(&self, pack: Option<u64>) -> Result<u64> {
        self.db.tx_durable(|c| {
            if pack.is_none() {
                c.execute("DELETE FROM meta WHERE key = 'uploads_paused'", [])?;
            }
            Ok(c.execute(
                "UPDATE upload_jobs SET paused = 0,
                     state = CASE WHEN state = 'failed' THEN 'queued' ELSE state END,
                     attempts = CASE WHEN state = 'failed' THEN 0 ELSE attempts END,
                     next_attempt_at = CASE WHEN state = 'failed' THEN 0 ELSE next_attempt_at END,
                     last_error = CASE WHEN state = 'failed' THEN NULL ELSE last_error END,
                     updated_at = ?1
                 WHERE (?2 IS NULL OR pack = ?2) AND paused = 1
                   AND state IN ('staged', 'queued', 'uploading', 'failed')",
                (now_ms(), pack.map(|pack| pack as i64)),
            )? as u64)
        })
    }

    /// Persistently pause every active upload, and every one staged from now on until
    /// `resume(None)` or a cancel of all; returns the nodes whose state changed.
    pub(crate) fn pause_all(&self) -> Result<Vec<NodeId>> {
        self.db.tx_durable(|c| {
            c.execute(
                "INSERT OR REPLACE INTO meta(key, value) VALUES ('uploads_paused', 1)",
                [],
            )?;
            let mut statement = c.prepare(
                "UPDATE upload_jobs SET paused = 1, updated_at = ?1
                 WHERE paused = 0 AND state IN ('staged', 'queued', 'uploading')
                 RETURNING node",
            )?;
            let rows = statement.query_map([now_ms()], |row| row.get::<_, i64>(0))?;
            Ok(rows
                .collect::<rusqlite::Result<Vec<_>>>()?
                .into_iter()
                .map(|node| node as NodeId)
                .collect())
        })
    }

    /// Unpublished files whose bytes exist only in RAM, and how many of those wait for the user
    /// (paused, failed or unverified: no upload pass will ever pick them up).
    pub(crate) fn ram_only(&self) -> Result<(u64, u64)> {
        self.db.with(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*),
                        COALESCE(SUM(j.paused = 1 OR j.state IN ('failed', 'unverified')), 0)
                 FROM upload_jobs j JOIN cache_entries e ON e.node = j.node
                 WHERE e.dirty = 1 AND e.volatile = 1 AND j.state <> 'remote_confirmed'
                   AND j.node NOT IN (SELECT node FROM direct_copies)",
                [],
                |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64)),
            )?)
        })
    }

    pub(crate) fn is_paused(&self, node: NodeId) -> Result<bool> {
        self.db.with(|c| {
            Ok(c.query_row(
                "SELECT paused FROM upload_jobs WHERE node = ?1",
                [node as i64],
                |row| row.get::<_, bool>(0),
            )
            .optional()?
            .unwrap_or(false))
        })
    }

    /// Closed or flushed: staged -> queued. Not durable on its own; the cache entry's
    /// `unsynced` flag is what tells recovery whether the data can be trusted.
    pub fn promote(&self, node: NodeId) -> Result<()> {
        self.db.tx(|c| {
            c.execute(
                "UPDATE upload_jobs SET state = CASE WHEN state = 'staged' THEN 'queued' ELSE state END,
                     updated_at = ?1, copy_finished_at = ?1
                 WHERE node = ?2 AND state IN ('staged', 'queued', 'uploading')",
                (now_ms(), node as i64),
            )?;
            Ok(())
        })
    }

    /// An explicit flush, right after the cache file was fsynced: ONE durable commit that
    /// clears the node's `unsynced` flag and queues its job.
    pub fn promote_synced(&self, node: NodeId) -> Result<()> {
        self.db.tx_durable(|c| {
            c.execute("UPDATE cache_entries SET unsynced = 0 WHERE node = ?1", [node as i64])?;
            c.execute(
                "UPDATE upload_jobs SET state = CASE WHEN state = 'staged' THEN 'queued' ELSE state END,
                     updated_at = ?1, copy_finished_at = ?1
                 WHERE node = ?2 AND state IN ('staged', 'queued', 'uploading')",
                (now_ms(), node as i64),
            )?;
            Ok(())
        })
    }

    /// Crash recovery: interrupted uploads go back to the queue. Jobs with an interrupted write, or
    /// with a writer that never closed the file, are `unverified`; after a reboot, other data
    /// written after its last fsync is unverified too. Unflushed data the application had closed
    /// is queued when neither condition applies.
    pub fn recover(&self, rebooted: bool) -> Result<()> {
        self.db.tx(|c| {
            let staged = if rebooted { "unverified" } else { "queued" };
            // a file its creator never closed is not an empty file
            c.execute("UPDATE nodes SET content_lost = 1 WHERE content_lost IN (2, 3)", [])?;
            if rebooted {
                // data written after its last fsync may be damaged, whatever the job's state
                c.execute(
                    "UPDATE upload_jobs SET state = 'unverified', updated_at = ?1
                     WHERE state IN ('staged', 'queued', 'uploading', 'failed')
                       AND node IN (SELECT node FROM cache_entries WHERE dirty = 1 AND unsynced = 1)",
                    [now_ms()],
                )?;
            }
            c.execute(
                "UPDATE upload_jobs SET state = 'queued', updated_at = ?1 WHERE state = 'uploading'",
                [now_ms()],
            )?;
            c.execute(
                "UPDATE upload_jobs SET state = ?2, updated_at = ?1 WHERE state = 'staged'",
                (now_ms(), staged),
            )?;
            c.execute(
                "UPDATE upload_jobs SET state = 'unverified', updated_at = ?1
                 WHERE node IN (SELECT node FROM cache_entries
                                WHERE dirty = 1 AND (write_pending = 1 OR open_write = 1))",
                [now_ms()],
            )?;
            Ok(())
        })
    }

    /// Keep a job out of the uploader when a write left its local bytes uncertain.
    pub(crate) fn mark_unverified(&self, node: NodeId) -> Result<()> {
        self.db.tx(|c| {
            c.execute(
                "UPDATE upload_jobs SET state = 'unverified', updated_at = ?1 WHERE node = ?2",
                (now_ms(), node as i64),
            )?;
            Ok(())
        })
    }

    /// The user accepted the recovered data: queue it.
    pub fn keep_unverified(&self, node: NodeId) -> Result<bool> {
        let upload_id = UploadId::new_random()?;
        let at = now_ms();
        self.db.tx_durable(|c| {
            let n = c.execute(
                "UPDATE upload_jobs SET upload_id = ?1, state = 'queued', attempts = 0,
                     next_attempt_at = 0, updated_at = ?2, first_byte_at = ?2,
                     copy_finished_at = ?2, remote_confirmed_at = NULL
                 WHERE node = ?3 AND state = 'unverified'",
                (upload_id.as_bytes().as_slice(), at, node as i64),
            )?;
            if n > 0 {
                c.execute(
                    "UPDATE cache_entries SET write_pending = 0, open_write = 0 WHERE node = ?1",
                    [node as i64],
                )?;
            }
            Ok(n > 0)
        })
    }

    pub fn unverified_nodes(&self) -> Result<Vec<NodeId>> {
        self.db.with(|c| {
            let mut st =
                c.prepare("SELECT node FROM upload_jobs WHERE state = 'unverified' ORDER BY node")?;
            let rows = st.query_map([], |r| r.get::<_, i64>(0))?;
            Ok(rows
                .collect::<rusqlite::Result<Vec<_>>>()?
                .into_iter()
                .map(|n| n as u64)
                .collect())
        })
    }

    /// When the earliest job an upload pass may take is due (unix milliseconds).
    pub(crate) fn next_due(&self) -> Result<Option<i64>> {
        self.db.with(|c| {
            Ok(c.query_row(
                "SELECT MIN(next_attempt_at) FROM upload_jobs
                 WHERE state = 'queued' AND blocked = 0 AND paused = 0",
                [],
                |r| r.get(0),
            )?)
        })
    }

    /// Atomically take the next due queued job (queued -> uploading).
    pub fn claim_next(&self) -> Result<Option<NodeId>> {
        Ok(self.claim_next_up_to(u64::MAX)?.map(|(node, _)| node))
    }

    /// Like [`Queue::claim_next`], passing over files larger than `max_size` bytes. Also returns
    /// the size of the claimed file.
    pub(crate) fn claim_next_up_to(&self, max_size: u64) -> Result<Option<(NodeId, u64)>> {
        self.claim_next_between(None, max_size)
    }

    /// [`Queue::claim_next_up_to`], also passing over files of `above` bytes or less.
    pub(crate) fn claim_next_between(
        &self,
        above: Option<u64>,
        max_size: u64,
    ) -> Result<Option<(NodeId, u64)>> {
        let above = above.map(|a| i64::try_from(a).unwrap_or(i64::MAX));
        let now = now_ms();
        let max_size = i64::try_from(max_size).unwrap_or(i64::MAX);
        self.db.tx(|c| {
            let claimed =
                |r: &rusqlite::Row| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64));
            Ok(match above {
                Some(above) => c.query_row(CLAIM_ABOVE, [now, max_size, above], claimed),
                None => c.query_row(CLAIM_NEXT, [now, max_size], claimed),
            }
            .optional()?)
        })
    }

    /// Due jobs of files of 1 to `max_size` bytes, in claim order.
    pub(crate) fn due_small(&self, max_size: u64, limit: usize) -> Result<Vec<NodeId>> {
        let max_size = i64::try_from(max_size).unwrap_or(i64::MAX);
        self.db.with(|c| {
            let mut st = c.prepare(
                "SELECT j.node FROM upload_jobs j JOIN nodes n ON n.id = j.node
                 WHERE j.state = 'queued' AND j.blocked = 0 AND j.paused = 0
                   AND j.next_attempt_at <= ?1 AND n.deleted = 0 AND n.size BETWEEN 1 AND ?2
                 ORDER BY j.next_attempt_at, j.node LIMIT ?3",
            )?;
            let rows = st.query_map((now_ms(), max_size, limit as i64), |r| r.get::<_, i64>(0))?;
            Ok(rows
                .collect::<rusqlite::Result<Vec<_>>>()?
                .into_iter()
                .map(|n| n as u64)
                .collect())
        })
    }

    /// Take one particular queued job; `false` when it is no longer free to take.
    pub(crate) fn claim(&self, node: NodeId) -> Result<bool> {
        self.db.tx(|c| {
            Ok(c.execute(
                "UPDATE upload_jobs SET state = 'uploading', updated_at = ?1
                 WHERE node = ?2 AND state = 'queued' AND blocked = 0 AND paused = 0",
                (now_ms(), node as i64),
            )? > 0)
        })
    }

    /// Give a job back if it is still claimed (whoever was uploading it is gone).
    pub(crate) fn release_claim(&self, node: NodeId) -> Result<()> {
        self.db.tx(|c| {
            c.execute(
                "UPDATE upload_jobs SET state = 'queued', updated_at = ?1
                 WHERE node = ?2 AND state = 'uploading'",
                (now_ms(), node as i64),
            )?;
            Ok(())
        })
    }

    /// Give a claimed job back without penalty (its data changed while uploading).
    pub fn requeue(&self, node: NodeId) -> Result<()> {
        #[cfg(test)]
        if self
            .requeue_fails
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(std::io::Error::other("injected").into());
        }
        self.db.tx(|c| {
            // only the user takes a job out of `unverified`
            let held: bool = c.query_row(
                "SELECT EXISTS(SELECT 1 FROM upload_jobs WHERE node = ?1 AND state = 'unverified')",
                [node as i64],
                |r| r.get(0),
            )?;
            if held {
                return Ok(());
            }
            set_state(c, node, JobState::Queued)
        })
    }

    /// Requeue a job to be tried again after `delay`, without counting a failed attempt.
    pub(crate) fn defer(&self, node: NodeId, delay: Duration) -> Result<()> {
        let delay = i64::try_from(delay.as_millis()).unwrap_or(i64::MAX);
        self.requeue(node)?;
        self.db.tx(|c| {
            c.execute(
                "UPDATE upload_jobs SET next_attempt_at = ?1 WHERE node = ?2 AND state = 'queued'",
                (now_ms().saturating_add(delay), node as i64),
            )?;
            Ok(())
        })
    }

    /// Make a deferred job due at once.
    pub(crate) fn run_now(&self, node: NodeId) -> Result<()> {
        self.db.tx(|c| {
            c.execute(
                "UPDATE upload_jobs SET next_attempt_at = 0 WHERE node = ?1 AND state = 'queued'",
                [node as i64],
            )?;
            Ok(())
        })
    }

    /// Give a claimed job back to `staged`, so that no worker takes it until it is promoted.
    pub(crate) fn unclaim(&self, node: NodeId) -> Result<()> {
        self.db.tx(|c| {
            c.execute(
                "UPDATE upload_jobs SET state = 'staged', updated_at = ?1
                 WHERE node = ?2 AND state = 'uploading'",
                (now_ms(), node as i64),
            )?;
            Ok(())
        })
    }

    /// Record a failed attempt; returns the job's new state.
    pub fn fail_attempt(&self, node: NodeId, err: &StorageError) -> Result<JobState> {
        self.db.tx(|c| {
            let write_pending: bool = c.query_row(
                "SELECT EXISTS(SELECT 1 FROM cache_entries WHERE node = ?1 AND dirty = 1 AND write_pending = 1)
                     OR EXISTS(SELECT 1 FROM upload_jobs WHERE node = ?1 AND state = 'unverified')",
                [node as i64],
                |r| r.get(0),
            )?;
            if write_pending {
                c.execute(
                    "UPDATE upload_jobs SET state = 'unverified', last_error = ?1, updated_at = ?2 WHERE node = ?3",
                    (err.to_string(), now_ms(), node as i64),
                )?;
                return Ok(JobState::Unverified);
            }
            let current: Option<i64> = c
                .query_row("SELECT attempts FROM upload_jobs WHERE node = ?1", [node as i64], |r| r.get(0))
                .optional()?;
            let Some(attempts) = current else {
                return Ok(JobState::Failed); // the node was deleted meanwhile and its job dropped
            };
            let server_wait = err.transient.then_some(err.retry_after).flatten();
            let attempts = attempts + i64::from(server_wait.is_none());
            let (state, next) = if err.transient
                && (server_wait.is_some() || attempts < i64::from(self.cfg.max_attempts))
            {
                let backoff = self.cfg.retry_base.as_millis() as i64
                    * (1i64 << attempts.saturating_sub(1).clamp(0, 20));
                let backoff = backoff.min(3_600_000);
                let server_delay = server_wait
                    .map(|wait| wait.as_millis().min(i64::MAX as u128) as i64)
                    .unwrap_or_default();
                let delay = backoff.max(server_delay);
                (JobState::Queued, now_ms().saturating_add(delay))
            } else {
                (JobState::Failed, 0)
            };
            if err.transient {
                add_meta(c, "retries", 1)?;
            }
            c.execute(
                "UPDATE upload_jobs SET state = ?1, attempts = ?2, next_attempt_at = ?3, last_error = ?4,
                     updated_at = ?5 WHERE node = ?6",
                (state.as_str(), attempts, next, err.to_string(), now_ms(), node as i64),
            )?;
            Ok(state)
        })
    }

    /// Inside the publish transaction.
    pub(crate) fn confirm_tx(c: &Connection, node: NodeId, bytes: u64) -> Result<()> {
        let at = now_ms();
        c.execute(
            "UPDATE upload_jobs SET state = 'remote_confirmed', updated_at = ?1,
                 remote_confirmed_at = ?1 WHERE node = ?2",
            (at, node as i64),
        )?;
        add_meta(c, "confirmed_bytes", bytes)
    }

    pub fn job(&self, node: NodeId) -> Result<Option<JobInfo>> {
        self.db.with(|c| {
            Ok(c.query_row(
                "SELECT state, attempts, next_attempt_at, last_error FROM upload_jobs WHERE node = ?1",
                [node as i64],
                |r| {
                    Ok(JobInfo {
                        node,
                        state: JobState::parse(&r.get::<_, String>(0)?),
                        attempts: r.get(1)?,
                        next_attempt_at: r.get(2)?,
                        last_error: r.get(3)?,
                    })
                },
            )
            .optional()?)
        })
    }

    /// Move every failed job back to the queue with a fresh attempt counter.
    pub fn retry_failed(&self) -> Result<u64> {
        self.db.tx(|c| {
            let n = c.execute(
                "UPDATE upload_jobs SET state = 'queued', attempts = 0, next_attempt_at = 0, updated_at = ?1
                 WHERE state = 'failed'",
                [now_ms()],
            )?;
            Ok(n as u64)
        })
    }

    /// Retry one failed upload job while preserving unrelated failed jobs.
    pub(crate) fn retry_failed_node(&self, node: NodeId) -> Result<bool> {
        self.db.tx(|c| {
            let n = c.execute(
                "UPDATE upload_jobs SET state = 'queued', attempts = 0, next_attempt_at = 0, updated_at = ?1
                 WHERE node = ?2 AND state = 'failed'",
                (now_ms(), node as i64),
            )?;
            Ok(n > 0)
        })
    }

    pub fn stats(&self) -> Result<QueueStats> {
        self.db.report(|c| {
            let mut s = QueueStats::default();
            let mut st = c.prepare(
                "SELECT j.state, COUNT(*), COALESCE(SUM(n.size), 0)
                 FROM upload_jobs j JOIN nodes n ON n.id = j.node GROUP BY j.state",
            )?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)? as u64,
                    r.get::<_, i64>(2)? as u64,
                ))
            })?;
            for row in rows {
                let (state, count, bytes) = row?;
                match JobState::parse(&state) {
                    JobState::Staged => {
                        (s.staged, s.pending_bytes) = (count, s.pending_bytes + bytes)
                    }
                    JobState::Queued => {
                        (s.queued, s.pending_bytes) = (count, s.pending_bytes + bytes)
                    }
                    JobState::Uploading => {
                        (s.uploading, s.pending_bytes) = (count, s.pending_bytes + bytes)
                    }
                    JobState::Failed => (s.failed, s.failed_bytes) = (count, bytes),
                    JobState::Unverified => {
                        (s.unverified, s.pending_bytes) = (count, s.pending_bytes + bytes)
                    }
                    JobState::RemoteConfirmed => {}
                }
            }
            s.paused = c.query_row(
                "SELECT COUNT(*) FROM upload_jobs
                 WHERE paused = 1 AND state IN ('staged', 'queued', 'uploading')",
                [],
                |r| Ok(r.get::<_, i64>(0)? as u64),
            )?;
            // A job whose current version already has parts on the wire is sending, even while its
            // file is still open for writing (`staged`). Count it as uploading, not as waiting.
            let mut in_flight = c.prepare(
                "SELECT j.state, COUNT(*) FROM upload_jobs j
                 WHERE j.state IN ('staged', 'queued') AND j.paused = 0 AND EXISTS (
                     SELECT 1 FROM upload_attempts a
                     JOIN nodes n ON n.id = j.node
                     WHERE a.node = j.node AND a.version = n.version + 1
                       AND a.publication_id = j.upload_id AND a.dispatched = 1)
                 GROUP BY j.state",
            )?;
            let rows = in_flight.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64))
            })?;
            for row in rows {
                let (state, count) = row?;
                match JobState::parse(&state) {
                    JobState::Staged => {
                        s.staged = s.staged.saturating_sub(count);
                        s.uploading += count;
                    }
                    JobState::Queued => {
                        s.queued = s.queued.saturating_sub(count);
                        s.uploading += count;
                    }
                    _ => {}
                }
            }
            let meta = |key: &str| -> Result<u64> {
                Ok(
                    c.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| {
                        r.get::<_, i64>(0)
                    })
                    .optional()?
                    .unwrap_or(0) as u64,
                )
            };
            s.confirmed_bytes = meta("confirmed_bytes")?;
            s.retries = meta("retries")?;
            s.obsolete_parts = c.query_row(
                "SELECT COUNT(*) FROM parts WHERE state = 'obsolete'",
                [],
                |r| r.get::<_, i64>(0),
            )? as u64;
            Ok(s)
        })
    }
}

#[cfg(test)]
mod tests;
