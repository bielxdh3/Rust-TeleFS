//! Read-only projection of the existing upload journal for the desktop progress view.

use super::{DirectTransfer, Volume, lock};
use crate::cache::Cache;
use crate::error::{CoreError, Result};
use crate::queue::JobState;
use crate::storage::{RemoteStorage, UploadId};
use rusqlite::OptionalExtension;
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadFileState {
    Queued,
    Sending,
    Paused,
    /// Paused, while a large part already on the wire is still being sent.
    Pausing,
    Confirmed,
    Failed,
    /// Recovered data that is not sent until the user decides.
    Unverified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadFileProgress {
    pub node: u64,
    /// Stable identity of the current publication, unchanged across retries.
    pub publication_id: [u8; 16],
    pub path: String,
    pub name: String,
    pub size: u64,
    pub part_size_bytes: u64,
    pub total_parts: u32,
    pub confirmed_parts: u32,
    pub in_flight_parts: u32,
    /// First byte accepted in this upload cycle. Kept in the legacy IPC start field.
    pub started_at_ms: Option<i64>,
    /// Final remote confirmation time. Kept in the legacy IPC finish field.
    pub finished_at_ms: Option<i64>,
    pub bytes_sent: u64,
    pub state: UploadFileState,
    pub retries: u32,
    /// Why a `Failed` upload failed, as the queue recorded it.
    pub error: Option<String>,
    /// `(package, first package of its copy)` of a small file that was queued.
    pub pack: Option<(u64, u64)>,
    /// Set for a direct copy.
    pub direct: Option<DirectTransfer>,
}

/// Sent small files of one package, summed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentPack {
    pub pack: u64,
    /// First package of its copy.
    pub first: u64,
    pub files: u64,
    pub bytes: u64,
    pub last_finished_ms: i64,
    /// Those confirmed since the caller's `since_ms`.
    pub since_files: u64,
    pub since_bytes: u64,
}

/// Files of one kind that [`Volume::upload_progress_window`] sums instead of listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnlistedFiles {
    /// `(package, first package of its copy)` of small files that are grouped.
    pub pack: Option<(u64, u64)>,
    /// `Queued`, `Paused` or `Confirmed`.
    pub state: UploadFileState,
    pub files: u64,
    pub bytes: u64,
    pub parts: u64,
    pub retrying: u64,
    /// Those confirmed since the caller's `since_ms`.
    pub since_files: u64,
    pub since_bytes: u64,
    /// Those confirmed since the caller's `recent_ms`.
    pub recent_files: u64,
    pub recent_bytes: u64,
}

/// What the upload list shows: some files as rows, the rest summed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UploadWindow {
    pub files: Vec<UploadFileProgress>,
    pub sent: Vec<SentPack>,
    pub unlisted: Vec<UnlistedFiles>,
}

/// The jobs of the upload list (?1 day start, ?2 one package), without the sent files of up to ?3
/// bytes that are summed per package. `listed` is false for what is only summed: of the files that
/// show no progress and of the sent ones, all but the newest ?5, and every waiting file of up to
/// ?4 bytes that the window shows inside a package or not at all. Only narrow columns: ranking
/// tens of thousands of rows with their names was most of a refresh.
const PICKED: &str = "marked AS MATERIALIZED (
    SELECT n.id AS node, n.size, j.attempts, j.updated_at, j.pack, j.pack_first,
           COALESCE(j.remote_confirmed_at, j.updated_at) AS at,
           CASE WHEN j.state = 'remote_confirmed' THEN 'confirmed'
                WHEN j.state IN ('staged', 'queued') AND j.node NOT IN (BUSY)
                     AND j.node NOT IN (
                         SELECT node FROM parts WHERE state = 'staged'
                         UNION ALL SELECT node FROM upload_attempts WHERE dispatched = 1)
                THEN CASE WHEN j.paused = 1 THEN 'paused' ELSE 'queued' END
           END AS class
    FROM upload_jobs j JOIN nodes n ON n.id = j.node
    WHERE n.deleted = 0 AND n.kind = 1
      AND (j.state <> 'remote_confirmed' OR j.updated_at >= ?1)
      AND (?2 IS NULL OR j.pack = ?2)
      AND NOT (j.state = 'remote_confirmed' AND j.pack IS NOT NULL
               AND j.pack_first IS NOT NULL AND n.size <= ?3)
), picked AS MATERIALIZED (
    SELECT *, class IS NULL OR (NOT grouped AND ROW_NUMBER() OVER (
               PARTITION BY class, grouped ORDER BY updated_at DESC, node) <= ?5) AS listed
    FROM (
        SELECT *, IFNULL(size <= ?4 AND (class = 'queued' OR (class = 'paused' AND pack IS NOT NULL
                                   AND pack_first IS NOT NULL)), 0) AS grouped
        FROM marked
    )
)";

/// What the window shows of the upload list, see [`Volume::upload_progress_window`].
#[derive(Clone, Copy)]
struct Shown {
    small_max: i64,
    since_ms: i64,
    recent_ms: i64,
    rows: i64,
}

/// Sums what `picked` does not list.
fn unlisted_files(
    c: &rusqlite::Connection,
    picked: &str,
    scope: (i64, Option<i64>, i64),
    shown: Shown,
    part_size: u64,
) -> Result<Vec<UnlistedFiles>> {
    let mut statement = c.prepare(&format!(
        "WITH {picked}
         SELECT class, CASE WHEN grouped THEN pack END, CASE WHEN grouped THEN pack_first END,
                COUNT(*), SUM(size), SUM((size + ?6 - 1) / ?6), SUM(attempts > 0),
                SUM(at >= ?7), SUM(CASE WHEN at >= ?7 THEN size ELSE 0 END),
                SUM(at >= ?8), SUM(CASE WHEN at >= ?8 THEN size ELSE 0 END)
         FROM picked WHERE NOT listed
         GROUP BY 1, 2, 3"
    ))?;
    let (day_start_ms, only_pack, summed_max) = scope;
    let params = (
        day_start_ms,
        only_pack,
        summed_max,
        shown.small_max,
        shown.rows,
        part_size as i64,
        shown.since_ms,
        shown.recent_ms,
    );
    let rows = statement.query_map(params, |row| {
        let number = |column| row.get::<_, i64>(column).map(|value| value as u64);
        let pack = row
            .get::<_, Option<i64>>(1)?
            .zip(row.get::<_, Option<i64>>(2)?)
            .map(|(pack, first)| (pack as u64, first as u64));
        Ok(UnlistedFiles {
            pack,
            state: match row.get::<_, String>(0)?.as_str() {
                "queued" => UploadFileState::Queued,
                "paused" => UploadFileState::Paused,
                _ => UploadFileState::Confirmed,
            },
            files: number(3)?,
            bytes: number(4)?,
            parts: number(5)?,
            retrying: number(6)?,
            since_files: number(7)?,
            since_bytes: number(8)?,
            recent_files: number(9)?,
            recent_bytes: number(10)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

fn count_confirmed(c: &rusqlite::Connection, since_ms: i64) -> Result<u64> {
    let count = c.query_row(
        "SELECT COUNT(*) FROM upload_jobs WHERE state = 'remote_confirmed' AND updated_at >= ?1",
        [since_ms],
        |row| row.get::<_, i64>(0),
    )?;
    Ok(count as u64)
}

fn sent_packs(
    c: &rusqlite::Connection,
    day_start_ms: i64,
    small_max: i64,
    since_ms: i64,
) -> Result<Vec<SentPack>> {
    let mut statement = c.prepare(
        "SELECT pack, pack_first, COUNT(*), SUM(size), MAX(at),
                SUM(at >= ?3), SUM(CASE WHEN at >= ?3 THEN size ELSE 0 END)
         FROM (SELECT j.pack, j.pack_first, n.size,
                      COALESCE(j.remote_confirmed_at, j.updated_at) AS at
               FROM upload_jobs j JOIN nodes n ON n.id = j.node
               WHERE n.deleted = 0 AND n.kind = 1 AND j.state = 'remote_confirmed'
                 AND j.updated_at >= ?1 AND j.pack IS NOT NULL AND j.pack_first IS NOT NULL
                 AND n.size <= ?2)
         GROUP BY pack, pack_first",
    )?;
    let rows = statement.query_map((day_start_ms, small_max, since_ms), |row| {
        let number = |column| row.get::<_, i64>(column).map(|value| value as u64);
        Ok(SentPack {
            pack: number(0)?,
            first: number(1)?,
            files: number(2)?,
            bytes: number(3)?,
            last_finished_ms: row.get(4)?,
            since_files: number(5)?,
            since_bytes: number(6)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

impl<S: RemoteStorage> Volume<S> {
    /// Part streams currently inside the remote storage call, including dirty parts being
    /// streamed while a drive write is still open.
    pub fn active_upload_parts(&self) -> u64 {
        self.inner
            .active_upload_parts
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// See [`RemoteStorage::uploaded_bytes`].
    pub fn uploaded_bytes(&self) -> Option<u64> {
        self.inner.storage.uploaded_bytes()
    }

    /// See [`RemoteStorage::wait_remaining`].
    pub fn wait_remaining(&self) -> Option<std::time::Duration> {
        self.inner.storage.wait_remaining()
    }

    /// Test support: run `f` while the connection that reports read from is taken.
    #[doc(hidden)]
    pub fn hold_reports<R>(&self, f: impl FnOnce() -> R) -> Result<R> {
        self.inner.db.report(|_| Ok(f()))
    }

    /// Active jobs and jobs confirmed since the caller's day boundary, with confirmed and
    /// dispatched part counts from the catalog journal.
    pub fn upload_progress(&self, day_start_ms: i64) -> Result<(Vec<UploadFileProgress>, u64)> {
        let (window, confirmed_today) = self.progress_of(day_start_ms, None, None, None)?;
        Ok((window.files, confirmed_today))
    }

    /// [`Self::upload_progress`] with the sent files of up to `small_max` bytes that belong to a
    /// package summed per package instead of listed.
    pub fn upload_progress_grouped(
        &self,
        day_start_ms: i64,
        small_max: u64,
        since_ms: i64,
    ) -> Result<(Vec<UploadFileProgress>, Vec<SentPack>)> {
        let summed = Some((small_max, since_ms));
        let (window, _) = self.progress_of(day_start_ms, None, summed, None)?;
        Ok((window.files, window.sent))
    }

    /// The upload list of a window that shows at most `rows` queued, paused and sent files each,
    /// the newest first. With `small_max`, files of up to that size are grouped in packages.
    pub fn upload_progress_window(
        &self,
        day_start_ms: i64,
        small_max: Option<u64>,
        since_ms: i64,
        recent_ms: i64,
        rows: usize,
    ) -> Result<UploadWindow> {
        let summed = small_max.map(|max| (max, since_ms));
        let shown = Shown {
            small_max: small_max.map_or(-1, |max| max.min(i64::MAX as u64) as i64),
            since_ms,
            recent_ms,
            rows: i64::try_from(rows).unwrap_or(i64::MAX),
        };
        Ok(self.progress_of(day_start_ms, None, summed, Some(shown))?.0)
    }

    /// How many jobs were confirmed since `since_ms`.
    pub fn confirmed_since(&self, since_ms: i64) -> Result<u64> {
        self.inner.db.report(|c| count_confirmed(c, since_ms))
    }

    fn progress_of(
        &self,
        day_start_ms: i64,
        only_pack: Option<u64>,
        summed: Option<(u64, i64)>,
        shown: Option<Shown>,
    ) -> Result<(UploadWindow, u64)> {
        let (_, _, part_size) = self.part_geometry();
        // A write gives the file a new publication while parts sent under the old one are still
        // on the wire: those count too, or a copy in progress shows nothing at all.
        let on_the_wire = lock(&self.inner.live)
            .keys()
            .map(|id| {
                let hex: String = id.as_bytes().iter().map(|b| format!("{b:02x}")).collect();
                format!("x'{hex}'")
            })
            .collect::<Vec<_>>()
            .join(",");
        // no size is below -1: nothing is left out when nothing is summed
        let summed_max = summed.map_or(-1, |(max, _)| max.min(i64::MAX as u64) as i64);
        // a file the volume is still working on is always a row
        // one lock at a time
        let mut busy: Vec<String> = lock(&self.inner.pinned_parts)
            .keys()
            .map(ToString::to_string)
            .collect();
        busy.extend(
            lock(&self.inner.finishing_parts)
                .keys()
                .map(ToString::to_string),
        );
        let busy = busy.join(",");
        let picked = PICKED.replace("BUSY", &busy);
        let scope = (day_start_ms, only_pack.map(|pack| pack as i64), summed_max);
        let all = Shown {
            small_max: -1,
            since_ms: 0,
            recent_ms: 0,
            rows: i64::MAX,
        };
        let (mut window, confirmed_today) = self.inner.db.report(|c| {
            // `report` reads one snapshot: a file is never both listed and summed
            let sent = match summed {
                Some((_, since_ms)) => sent_packs(c, day_start_ms, summed_max, since_ms)?,
                None => Vec::new(),
            };
            let confirmed_today = count_confirmed(c, day_start_ms)?;
            let unlisted = match shown {
                Some(shown) => unlisted_files(c, &picked, scope, shown, part_size)?,
                None => Vec::new(),
            };
            let shown = shown.unwrap_or(all);
            let mut statement = c.prepare(
                &"WITH RECURSIVE PICKED, jobs AS (
                     SELECT n.id AS node, j.state, j.paused, j.attempts, j.updated_at,
                            j.first_byte_at, j.remote_confirmed_at, n.size, n.version,
                            j.upload_id, n.name, n.parent, j.last_error
                     FROM picked k JOIN upload_jobs j ON j.node = k.node JOIN nodes n ON n.id = k.node
                     WHERE k.listed
                 ),
                 paths(node, parent, path) AS (
                     SELECT node, parent, name FROM jobs
                     UNION ALL
                     SELECT paths.node, n.parent, n.name || '/' || paths.path
                     FROM paths JOIN nodes n ON n.id = paths.parent AND n.deleted = 0
                     WHERE paths.parent <> 1
                 )
                 SELECT j.node, '/' || paths.path, j.name, j.size,
                        CASE WHEN j.paused = 1 AND j.state IN ('staged', 'queued', 'uploading', 'failed') THEN 'paused' ELSE j.state END,
                        j.attempts, j.updated_at,
                        j.first_byte_at, j.remote_confirmed_at,
                        COALESCE((SELECT COUNT(*) FROM parts p
                                  WHERE p.node = j.node
                                    AND p.version = CASE WHEN j.state = 'remote_confirmed' THEN j.version ELSE j.version + 1 END
                                    AND p.state = CASE WHEN j.state = 'remote_confirmed' THEN 'live' ELSE 'staged' END), 0),
                        COALESCE((SELECT SUM(p.len) FROM parts p
                                  WHERE p.node = j.node
                                    AND p.version = CASE WHEN j.state = 'remote_confirmed' THEN j.version ELSE j.version + 1 END
                                    AND p.state = CASE WHEN j.state = 'remote_confirmed' THEN 'live' ELSE 'staged' END), 0),
                        COALESCE((SELECT COUNT(*) FROM upload_attempts a
                                  WHERE a.node = j.node
                                    AND j.paused = 0
                                    AND a.version = CASE WHEN j.state = 'remote_confirmed' THEN j.version ELSE j.version + 1 END
                                    AND (a.publication_id = j.upload_id OR a.publication_id IN (ON_THE_WIRE))
                                    AND a.dispatched = 1), 0)
                          + (SELECT COUNT(*) FROM bundle_members b
                             WHERE b.node = j.node AND j.state = 'uploading' AND j.paused = 0
                               AND b.version = j.version + 1 AND b.publication_id = j.upload_id),
                        COALESCE((SELECT SUM(a.len) FROM upload_attempts a
                                  WHERE a.node = j.node
                                    AND j.paused = 0
                                    AND a.version = CASE WHEN j.state = 'remote_confirmed' THEN j.version ELSE j.version + 1 END
                                    AND (a.publication_id = j.upload_id OR a.publication_id IN (ON_THE_WIRE))
                                    AND a.dispatched = 1), 0),
                        COALESCE((SELECT listed_id FROM upload_jobs u WHERE u.node = j.node), j.upload_id),
                        j.last_error,
                        (SELECT pack FROM upload_jobs u WHERE u.node = j.node),
                        (SELECT pack_first FROM upload_jobs u WHERE u.node = j.node)
                 FROM jobs j JOIN paths ON paths.node = j.node AND paths.parent = 1
                 ORDER BY CASE WHEN j.state = 'remote_confirmed' THEN 1 ELSE 0 END, j.updated_at DESC, j.node"
                    .replace("PICKED", &picked)
                    .replace("ON_THE_WIRE", &on_the_wire),
            )?;
            let params = (scope.0, scope.1, scope.2, shown.small_max, shown.rows);
            let rows = statement.query_map(params, |row| {
                Ok((
                    row.get::<_, i64>(0)? as u64,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)? as u64,
                    row.get::<_, String>(4)?,
                    row.get::<_, i64>(5)? as u32,
                    row.get::<_, i64>(6)?,
                    row.get::<_, Option<i64>>(7)?,
                    row.get::<_, Option<i64>>(8)?,
                    row.get::<_, i64>(9)? as u32,
                    row.get::<_, i64>(10)? as u64,
                    row.get::<_, i64>(11)? as u32,
                    row.get::<_, i64>(12)? as u64,
                    row.get::<_, Vec<u8>>(13)?,
                    row.get::<_, Option<String>>(14)?,
                    row.get::<_, Option<i64>>(15)?
                        .zip(row.get::<_, Option<i64>>(16)?)
                        .map(|(pack, first)| (pack as u64, first as u64)),
                ))
            })?;
            let mut files = Vec::new();
            for row in rows {
                let (
                    node,
                    path,
                    name,
                    size,
                    raw_state,
                    retries,
                    updated_at_ms,
                    first_byte_at_ms,
                    remote_confirmed_at_ms,
                    confirmed_parts,
                    confirmed_bytes,
                    in_flight_parts,
                    in_flight_bytes,
                    publication_id,
                    last_error,
                    pack,
                ) = row?;
                let publication_id = UploadId::from_bytes(&publication_id)
                    .ok_or_else(|| crate::error::CoreError::Integrity("invalid upload publication identity".into()))?;
                let state = match raw_state.as_str() {
                    "staged" | "queued" => UploadFileState::Queued,
                    "unverified" => UploadFileState::Unverified,
                    "uploading" => UploadFileState::Sending,
                    "paused" if super::lock(&self.inner.finishing_parts).contains_key(&node) => {
                        UploadFileState::Pausing
                    }
                    "paused" => UploadFileState::Paused,
                    "remote_confirmed" => UploadFileState::Confirmed,
                    _ => UploadFileState::Failed,
                };
                let pinned = super::lock(&self.inner.pinned_parts).get(&node).copied();
                let part_size = pinned.unwrap_or(part_size);
                let total_parts = size.div_ceil(part_size).min(u64::from(u32::MAX)) as u32;
                files.push(UploadFileProgress {
                    node,
                    publication_id: *publication_id.as_bytes(),
                    path,
                    name,
                    size,
                    part_size_bytes: part_size,
                    total_parts,
                    confirmed_parts,
                    in_flight_parts,
                    started_at_ms: first_byte_at_ms.or_else(|| {
                        (state == UploadFileState::Sending).then_some(updated_at_ms)
                    }),
                    finished_at_ms: remote_confirmed_at_ms.or_else(|| {
                        matches!(state, UploadFileState::Confirmed | UploadFileState::Failed)
                            .then_some(updated_at_ms)
                    }),
                    bytes_sent: confirmed_bytes.saturating_add(in_flight_bytes).min(size),
                    state,
                    retries,
                    // the journal keeps the last reason through retries: only a failure shows it
                    error: last_error.filter(|_| state == UploadFileState::Failed),
                    pack,
                    direct: None,
                });
            }
            let window = UploadWindow {
                files,
                sent,
                unlisted,
            };
            Ok((window, confirmed_today))
        })?;
        for file in &mut window.files {
            file.direct = self.direct_transfer(file.node);
            // its job is never queued, so the journal would call it waiting
            if file.direct.is_some() && file.state == UploadFileState::Queued {
                file.state = UploadFileState::Sending;
            }
        }
        // the journal holds a part whole from the start: take off what is still to go
        for file in window
            .files
            .iter_mut()
            .filter(|file| file.in_flight_parts > 0)
        {
            file.bytes_sent = file.bytes_sent.saturating_sub(self.unsent_bytes(file.node));
        }
        Ok((window, confirmed_today))
    }

    /// Delete a queued or active upload only if the selected node and publication still match.
    pub fn cancel_upload(&self, path: &str, node: u64, publication_id: [u8; 16]) -> Result<bool> {
        self.require_writable()?;
        let Some(expected) = UploadId::from_bytes(&publication_id) else {
            return Ok(false);
        };
        let resolved = match self.resolve(path) {
            Ok(resolved) => resolved,
            Err(error) if error.kind() == crate::error::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        if resolved.id != node {
            return Ok(false);
        }
        let guard = self.guard(node);
        let mut state = lock(&guard);
        let resolved = match self.resolve(path) {
            Ok(resolved) => resolved,
            Err(error) if error.kind() == crate::error::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        if resolved.id != node {
            return Ok(false);
        }
        let Some(job) = self.inner.queue.job(node)? else {
            return Ok(false);
        };
        if !matches!(
            job.state,
            JobState::Staged | JobState::Queued | JobState::Uploading
        ) {
            return Ok(false);
        }
        if self.inner.queue.listed_id(node)? != expected {
            return Ok(false);
        }
        if self.direct_live(node).is_some() {
            drop(state); // the copy takes the node guard itself
            self.direct_cancel_node(node);
            return Ok(true);
        }
        self.inner.catalog.delete(node)?;
        state.bump_all();
        let removed = self.inner.cache.remove(node);
        self.cancel_node(node);
        removed?;
        Ok(true)
    }

    /// Pause or resume one upload only while its path, node and publication identity still match.
    pub fn set_upload_paused(
        &self,
        path: &str,
        node: u64,
        publication_id: [u8; 16],
        paused: bool,
    ) -> Result<bool> {
        let Some(expected) = UploadId::from_bytes(&publication_id) else {
            return Ok(false);
        };
        let resolved = match self.resolve(path) {
            Ok(resolved) => resolved,
            Err(error) if error.kind() == crate::error::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        if resolved.id != node {
            return Ok(false);
        }
        let guard = self.guard(node);
        let _state = lock(&guard);
        let resolved = match self.resolve(path) {
            Ok(resolved) => resolved,
            Err(error) if error.kind() == crate::error::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        if resolved.id != node {
            return Ok(false);
        }
        if self.inner.queue.job(node)?.is_none() {
            return Ok(false);
        }
        if self.inner.queue.listed_id(node)? != expected {
            return Ok(false);
        }
        let current = self.inner.queue.upload_id(node)?;
        let changed = self.inner.queue.set_paused(node, current, paused)?;
        if changed && paused {
            self.inner.paused.notify_waiters();
            self.pause_node(node);
        }
        Ok(changed)
    }

    /// Paths of the files a restart lost because they were only in RAM.
    pub fn lost_files(&self) -> Result<Vec<String>> {
        self.inner.db.with(|c| {
            let mut rows = c.prepare("SELECT path FROM lost_files ORDER BY path")?;
            Ok(rows
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn dismiss_lost_files(&self) -> Result<()> {
        self.inner.db.tx_durable(|c| {
            c.execute("DELETE FROM lost_files", [])?;
            Ok(())
        })
    }

    /// `(files only in RAM, of which wait for the user)`: what stopping now would lose.
    pub fn ram_only_uploads(&self) -> Result<(u64, u64)> {
        self.inner.queue.ram_only()
    }

    /// Cancel everything not sent yet, in one transaction however many files there are. A file
    /// never sent leaves the drive; an edited one goes back to what was sent. A copy still
    /// arriving is refused from here on (see [`Self::admit_arrival`]), and a pause of all ends.
    pub fn cancel_all_uploads(&self) -> Result<u64> {
        // a file just created has no job until its first byte
        const UNSENT: &str = "SELECT n.version FROM nodes n LEFT JOIN upload_jobs j ON j.node = n.id
             WHERE n.id = ?1 AND n.deleted = 0 AND n.kind = 1
               AND (j.state IN ('staged', 'queued', 'uploading', 'failed') OR (j.node IS NULL AND ?2 AND n.version = 0))";
        self.require_writable()?;
        // before looking, so nothing new slips in between
        self.refuse_arriving_copy();
        let copies: Vec<u64> = lock(&self.inner.handles)
            .values()
            .map(|open| open.node)
            .collect();
        let direct = copies
            .into_iter()
            .filter(|&id| self.direct_cancel_node(id))
            .count() as u64;
        let creating: HashSet<u64> = lock(&self.inner.handles)
            .values()
            .filter(|open| open.creating)
            .map(|open| open.node)
            .collect();
        let mut ids: Vec<u64> = self.inner.db.with(|c| {
            let mut statement = c.prepare("SELECT node FROM upload_jobs ORDER BY node")?;
            let rows = statement.query_map([], |row| row.get::<_, i64>(0))?;
            Ok(rows
                .collect::<rusqlite::Result<Vec<_>>>()?
                .into_iter()
                .map(|node| node as u64)
                .collect())
        })?;
        ids.extend(&creating);
        ids.sort_unstable();
        ids.dedup();
        // nothing else holds two node guards, so taking them all cannot deadlock
        let guards: Vec<_> = ids.iter().map(|&id| self.guard(id)).collect();
        let mut states: Vec<_> = guards.iter().map(|guard| lock(guard)).collect();
        // the cached bytes go only once this has committed: a failed commit keeps them
        let cancelled = self.inner.db.tx_durable(|c| {
            let obsolete_at = crate::db::next_retention_timestamp_tx(c)?;
            let mut cancelled = Vec::new();
            for (at, &id) in ids.iter().enumerate() {
                // confirmed meanwhile: it was sent, and stays
                let version: Option<i64> = c
                    .prepare_cached(UNSENT)?
                    .query_row((id as i64, creating.contains(&id)), |row| row.get(0))
                    .optional()?;
                let Some(version) = version else {
                    continue;
                };
                Cache::forget_tx(c, id)?;
                if version == 0 {
                    crate::catalog::delete(c, id)?;
                } else {
                    c.execute("DELETE FROM upload_jobs WHERE node = ?1", [id as i64])?;
                    c.execute(
                        "UPDATE parts SET state = 'obsolete', obsolete_at = ?1
                         WHERE node = ?2 AND state = 'staged'",
                        (obsolete_at, id as i64),
                    )?;
                    let sent: i64 = c.query_row(
                        "SELECT COALESCE(SUM(len), 0) FROM parts
                         WHERE node = ?1 AND version = ?2 AND state = 'live'",
                        (id as i64, version),
                        |row| row.get(0),
                    )?;
                    crate::catalog::set_size_tx(c, id, sent as u64)?;
                }
                cancelled.push(at);
            }
            c.execute("DELETE FROM meta WHERE key = 'uploads_paused'", [])?;
            Ok(cancelled)
        })?;
        // only now is the data gone for good: a rollback brings the rows back and needs it
        let mut discarded = Ok(());
        for &at in &cancelled {
            states[at].bump_all();
            states[at].staged = false;
            states[at].unsynced = false;
            self.cancel_node(ids[at]);
            discarded = discarded.and(self.inner.cache.discard_file(ids[at]));
        }
        discarded?;
        Ok(direct + cancelled.len() as u64)
    }

    /// Asked by the mounted drive before Windows creates or overwrites something.
    /// While a cancelled copy goes on asking, it is refused: the refusal ends it in Explorer.
    /// Only the mounted drive asks here; imports of the app are not held back.
    pub fn admit_arrival(&self) -> Result<()> {
        let now = tokio::time::Instant::now();
        let mut arrivals = lock(&self.inner.arrivals);
        if arrivals.refuse_until.is_some_and(|until| now < until) {
            arrivals.refuse_until = Some(now + super::COPY_QUIET);
            return Err(CoreError::Cancelled);
        }
        arrivals.last = Some(now);
        Ok(())
    }

    /// Refuse what comes next if a copy is under way: something new was just asked for, or a
    /// file is still being written.
    fn refuse_arriving_copy(&self) {
        let writing = lock(&self.inner.handles)
            .values()
            .any(|open| open.creating || open.wrote);
        let now = tokio::time::Instant::now();
        let mut arrivals = lock(&self.inner.arrivals);
        let recent = arrivals
            .last
            .is_some_and(|last| now < last + super::COPY_QUIET);
        if recent || writing {
            arrivals.refuse_until = Some(now + super::COPY_QUIET);
            tracing::info!("cancel all: refusing what the running copy still sends");
        }
    }

    /// Resume every paused file of package `pack`.
    pub fn resume_upload_pack(&self, pack: u64) -> Result<u64> {
        self.require_writable()?;
        self.inner.queue.resume(Some(pack))
    }

    /// Resume every paused file of this volume.
    pub fn resume_all_uploads(&self) -> Result<u64> {
        self.require_writable()?;
        self.inner.queue.resume(None)
    }

    /// [`Self::upload_progress`] for the files of one package.
    pub fn upload_pack_progress(
        &self,
        day_start_ms: i64,
        pack: u64,
    ) -> Result<Vec<UploadFileProgress>> {
        Ok(self
            .progress_of(day_start_ms, Some(pack), None, None)?
            .0
            .files)
    }

    /// Pause active upload jobs for every mounted file in this volume.
    pub fn pause_all_uploads(&self) -> Result<u64> {
        let nodes = self.inner.queue.pause_all()?;
        let count = nodes.len() as u64;
        for node in nodes {
            let guard = self.guard(node);
            let _state = lock(&guard);
            if self.inner.queue.is_paused(node)? {
                self.inner.paused.notify_waiters();
                self.pause_node(node);
            }
        }
        Ok(count)
    }
}
