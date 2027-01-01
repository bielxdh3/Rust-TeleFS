//! Changes to tell the other PCs that share this drive (docs/rust/SYNC.md).

use super::sync_merge::{CONTENT, PLACE, mark};
use super::*;
use crate::catalog::{ROOT_ID, delete_if_empty};
use crate::path::{name_key, validate_component};
use rusqlite::OptionalExtension;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SyncPart {
    pub idx: u32,
    pub offset: u64,
    pub len: u64,
    pub hash: Vec<u8>,
    pub remote: String,
    pub block_size: u64,
    pub block_hashes: Vec<u8>,
    pub overhead: u64,
    pub seal_node: u64,
    pub seal_version: u64,
    pub content_hash: Option<Vec<u8>>,
    /// Where the part starts inside its document (bundled small files).
    pub ref_offset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SyncContent {
    /// Local version this content was published as; the receiver ignores it.
    pub version: u64,
    pub size: u64,
    pub parts: Vec<SyncPart>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SyncChange {
    /// A new item, or new content or attributes of a known one (`parent`/`name` then unused).
    Put {
        parent: String,
        name: String,
        dir: bool,
        mtime_ms: i64,
        ctime_ms: i64,
        readonly: bool,
        content: Option<SyncContent>,
    },
    Move {
        parent: String,
        name: String,
    },
    Delete,
    /// From the PC `uid`: it has applied every change up to message `base`.
    Ack,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SyncRecord {
    pub uid: String,
    /// Revision of the last record this change was made on top of (0: a new item).
    pub base: i64,
    pub change: SyncChange,
}

/// A live node beside what was last published about it.
struct Row {
    id: NodeId,
    parent_id: NodeId,
    uid: String,
    parent: String,
    name: String,
    dir: bool,
    mtime_ms: i64,
    ctime_ms: i64,
    version: u64,
    size: u64,
    /// Content here that is not on the remote.
    dirty: bool,
    readonly: bool,
    /// An upload of newer content is not confirmed yet.
    busy: bool,
    /// Never published, and the empty node is not its content: still being created, or its bytes
    /// were lost or discarded.
    lost: bool,
    sent: Option<Sent>,
}

struct Sent {
    parent: String,
    name: String,
    version: u64,
    mtime_ms: i64,
    readonly: bool,
    revision: i64,
}

/// Every live node below the root, or only the one with `uid`.
fn rows(c: &Connection, uid: Option<&str>) -> Result<Vec<Row>> {
    // shortcut: compares every node on each pass; keep a dirty list if large drives make it slow
    let mut st = c.prepare(
        "SELECT n.id, n.parent, n.uid, p.uid, n.name, n.kind, n.mtime, n.ctime, n.version, n.readonly,
                EXISTS (SELECT 1 FROM upload_jobs j
                        WHERE j.node = n.id AND j.state <> 'remote_confirmed'),
                s.parent, s.name, s.version, s.mtime, s.readonly, s.revision, n.size,
                EXISTS (SELECT 1 FROM cache_entries e WHERE e.node = n.id AND e.dirty = 1),
                n.content_lost <> 0 AND n.version = 0
         FROM nodes n JOIN nodes p ON p.id = n.parent LEFT JOIN sync_nodes s ON s.uid = n.uid
         WHERE n.deleted = 0 AND (?1 IS NULL OR (n.uid = ?1 AND n.uid <> ''))
           AND n.id NOT IN (SELECT node FROM remote_view_directories
                            UNION ALL SELECT node FROM remote_view_files)",
    )?;
    let rows = st.query_map([uid], |r| {
        let sent = match r.get::<_, Option<String>>(11)? {
            Some(parent) => Some(Sent {
                parent,
                name: r.get(12)?,
                version: r.get::<_, i64>(13)? as u64,
                mtime_ms: r.get(14)?,
                readonly: r.get(15)?,
                revision: r.get(16)?,
            }),
            None => None,
        };
        Ok(Row {
            id: r.get::<_, i64>(0)? as u64,
            parent_id: r.get::<_, i64>(1)? as u64,
            uid: r.get(2)?,
            parent: r.get(3)?,
            name: r.get(4)?,
            dir: r.get::<_, i64>(5)? == 0,
            mtime_ms: r.get(6)?,
            ctime_ms: r.get(7)?,
            version: r.get::<_, i64>(8)? as u64,
            readonly: r.get(9)?,
            busy: r.get(10)?,
            size: r.get::<_, i64>(17)? as u64,
            dirty: r.get(18)?,
            lost: r.get(19)?,
            sent,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn content(c: &Connection, id: NodeId, version: u64) -> Result<SyncContent> {
    let mut st = c.prepare(
        "SELECT idx, offset, len, hash, remote_ref, block_size, block_hashes, overhead,
                CASE WHEN seal_node < 0 THEN node ELSE seal_node END,
                CASE WHEN seal_version < 0 THEN version ELSE seal_version END, content_hash,
                ref_offset
         FROM parts WHERE node = ?1 AND version = ?2 AND state = 'live' ORDER BY idx",
    )?;
    let parts = st
        .query_map((id as i64, version as i64), |r| {
            Ok(SyncPart {
                idx: r.get(0)?,
                offset: r.get::<_, i64>(1)? as u64,
                len: r.get::<_, i64>(2)? as u64,
                hash: r.get(3)?,
                remote: r.get(4)?,
                block_size: r.get::<_, i64>(5)? as u64,
                block_hashes: r.get(6)?,
                overhead: r.get::<_, i64>(7)? as u64,
                seal_node: r.get::<_, i64>(8)? as u64,
                seal_version: r.get::<_, i64>(9)? as u64,
                content_hash: r.get(10)?,
                ref_offset: r.get::<_, i64>(11)? as u64,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(SyncContent {
        version,
        // the node's size already follows writes that are not published yet
        size: parts.iter().map(|p| p.len).sum(),
        parts,
    })
}

/// The record one node needs now, if any. A moved node sends its new place first and the rest on
/// the next pass, so that each record is based on the one before it.
fn waiting(rows: &[Row]) -> u64 {
    rows.iter()
        .filter(|r| !r.dir && !r.lost && (r.busy || r.dirty))
        .count() as u64
}

fn change(c: &Connection, row: &Row) -> Result<Option<SyncRecord>> {
    let record = |base, change| {
        Ok(Some(SyncRecord {
            uid: row.uid.clone(),
            base,
            change,
        }))
    };
    if let Some(sent) = &row.sent
        && (sent.parent != row.parent || sent.name != row.name)
    {
        let to = SyncChange::Move {
            parent: row.parent.clone(),
            name: row.name.clone(),
        };
        return record(sent.revision, to);
    }
    if row.busy || row.lost {
        return Ok(None);
    }
    let new_content = !row.dir && row.sent.as_ref().is_none_or(|s| s.version != row.version);
    let needed = match &row.sent {
        // an empty file never uploads anything; any other needs a confirmed version to be read
        None => row.dir || row.version > 0 || (row.size == 0 && !row.dirty),
        Some(s) => {
            s.readonly != row.readonly || new_content || (!row.dir && s.mtime_ms != row.mtime_ms)
        }
    };
    if !needed {
        return Ok(None);
    }
    let put = SyncChange::Put {
        parent: row.parent.clone(),
        name: row.name.clone(),
        dir: row.dir,
        mtime_ms: row.mtime_ms,
        ctime_ms: row.ctime_ms,
        readonly: row.readonly,
        content: if new_content {
            Some(content(c, row.id, row.version)?)
        } else {
            None
        },
    };
    record(row.sent.as_ref().map_or(0, |s| s.revision), put)
}

/// Published items that are gone here: `(files, folders)`, folders deepest first.
fn deletions(c: &Connection) -> Result<(Vec<SyncRecord>, Vec<SyncRecord>)> {
    let mut st = c.prepare(
        "WITH RECURSIVE depth(uid, level) AS (
             SELECT uid, 0 FROM sync_nodes WHERE parent NOT IN (SELECT uid FROM sync_nodes)
             UNION ALL
             SELECT s.uid, d.level + 1 FROM sync_nodes s JOIN depth d ON s.parent = d.uid
         )
         SELECT s.uid, s.dir, s.revision FROM sync_nodes s LEFT JOIN depth d ON d.uid = s.uid
         WHERE NOT EXISTS (SELECT 1 FROM nodes n
                           WHERE n.uid = s.uid AND n.uid <> '' AND n.deleted = 0)
         ORDER BY d.level DESC, s.uid",
    )?;
    let (mut files, mut dirs) = (Vec::new(), Vec::new());
    let rows = st.query_map([], |r| {
        let record = SyncRecord {
            uid: r.get(0)?,
            base: r.get(2)?,
            change: SyncChange::Delete,
        };
        Ok((r.get::<_, bool>(1)?, record))
    })?;
    for row in rows {
        let (dir, record) = row?;
        if dir { &mut dirs } else { &mut files }.push(record);
    }
    Ok((files, dirs))
}

fn position(c: &Connection) -> Result<i64> {
    Ok(c.query_row(
        "SELECT value FROM meta WHERE key = 'sync_position'",
        [],
        |r| r.get(0),
    )
    .optional()?
    .unwrap_or(0))
}

fn advance(c: &Connection, revision: i64) -> Result<()> {
    c.execute(
        "INSERT INTO meta(key, value) VALUES ('sync_position', MAX(0, ?1))
         ON CONFLICT(key) DO UPDATE SET value = MAX(value, excluded.value)",
        [revision],
    )?;
    Ok(())
}

pub(super) fn node_of_uid(c: &Connection, uid: &str) -> Result<Option<NodeId>> {
    Ok(c.query_row(
        "SELECT id FROM nodes WHERE uid = ?1 AND uid <> '' AND deleted = 0",
        [uid],
        |r| r.get::<_, i64>(0),
    )
    .optional()?
    .map(|id| id as u64))
}

/// The node with `uid`, if it is exactly what both PCs agreed on at revision `base`.
fn unchanged(c: &Connection, uid: &str, base: i64) -> Result<Option<Row>> {
    let Some(row) = rows(c, Some(uid))?.pop() else {
        return Ok(None);
    };
    let agreed = row.sent.as_ref().is_some_and(|s| s.revision == base);
    let dirty: bool = c.query_row(
        "SELECT EXISTS (SELECT 1 FROM cache_entries WHERE node = ?1 AND dirty = 1)",
        [row.id as i64],
        |r| r.get(0),
    )?;
    Ok((agreed && !row.busy && !dirty && change(c, &row)?.is_none()).then_some(row))
}

/// The folder `parent` if `name` in it is free for node `id` (0: a new one).
fn free_place(c: &Connection, parent: &str, name: &str, id: NodeId) -> Result<Option<NodeId>> {
    validate_component(name)?;
    // the root has a uid like any other node
    let Some(folder) = node_of_uid(c, parent)? else {
        return Ok(None);
    };
    let free: bool = c.query_row(
        "SELECT EXISTS (SELECT 1 FROM nodes WHERE id = ?1 AND kind = 0)
            AND NOT EXISTS (SELECT 1 FROM nodes
                            WHERE parent = ?1 AND name_key = ?2 AND deleted = 0 AND id <> ?3)",
        (folder as i64, name_key(name), id as i64),
        |r| r.get(0),
    )?;
    Ok(free.then_some(folder))
}

/// Is `folder` the node `id` or somewhere below it?
pub(super) fn inside(c: &Connection, mut folder: NodeId, id: NodeId) -> Result<bool> {
    while folder != ROOT_ID {
        if folder == id {
            return Ok(true);
        }
        folder = c.query_row(
            "SELECT parent FROM nodes WHERE id = ?1",
            [folder as i64],
            |r| r.get::<_, i64>(0),
        )? as u64;
    }
    Ok(false)
}

/// Point node `id` at another PC's parts, as its content version `version`.
pub(super) fn adopt(c: &Connection, id: NodeId, version: u64, content: &SyncContent) -> Result<()> {
    validate_sync_content(content)?;
    c.execute(
        "UPDATE parts SET state = 'obsolete', obsolete_at = ?2 WHERE node = ?1 AND state = 'live'",
        (id as i64, next_retention_timestamp_tx(c)?),
    )?;
    for part in &content.parts {
        c.execute(
            "INSERT INTO parts(node, version, idx, offset, len, hash, remote_ref, state, block_size,
                               block_hashes, overhead, seal_node, seal_version, content_hash, ref_offset)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'live', ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            rusqlite::params![
                id as i64,
                version as i64,
                part.idx,
                part.offset as i64,
                part.len as i64,
                part.hash,
                part.remote,
                part.block_size as i64,
                part.block_hashes,
                part.overhead as i64,
                part.seal_node as i64,
                part.seal_version as i64,
                part.content_hash,
                part.ref_offset as i64,
            ],
        )?;
    }
    c.execute(
        "UPDATE nodes SET version = ?2, size = ?3 WHERE id = ?1",
        (id as i64, version as i64, content.size as i64),
    )?;
    Ok(())
}

fn validate_sync_content(content: &SyncContent) -> Result<()> {
    let mut offset = 0u64;
    for (idx, part) in content.parts.iter().enumerate() {
        if part.idx as usize != idx || part.offset != offset || part.len == 0 {
            return Err(CoreError::Integrity(
                "sync parts do not cover the file".into(),
            ));
        }
        offset = offset.checked_add(part.len).ok_or_else(|| {
            CoreError::Integrity("sync parts exceed the supported file size".into())
        })?;
    }
    if offset != content.size {
        return Err(CoreError::Integrity(
            "sync parts do not cover the file".into(),
        ));
    }
    Ok(())
}

/// Every check comes before the first write. Returns the node whose cached bytes went stale.
fn apply(c: &Connection, record: &SyncRecord, revision: i64) -> Result<(Applied, Option<NodeId>)> {
    const CONFLICT: (Applied, Option<NodeId>) = (Applied::Conflict, None);
    let uid = record.uid.as_str();
    // a catalog made from a snapshot already holds what was published before it
    let held: bool = c.query_row(
        "SELECT EXISTS (SELECT 1 FROM sync_history WHERE revision = ?1)",
        [revision],
        |r| r.get(0),
    )?;
    if held {
        return Ok((Applied::Done, None));
    }
    if record.change == SyncChange::Ack {
        sync_gate::acked(c, uid, record.base)?;
        return Ok((Applied::Done, None));
    }
    if let SyncChange::Put {
        content: Some(content),
        ..
    } = &record.change
        && validate_sync_content(content).is_err()
    {
        // Unreadable remote content must not replace the local file or block later revisions.
        sync_gate::seen(c, revision)?;
        return Ok((Applied::Done, None));
    }
    let published: bool = c.query_row(
        "SELECT EXISTS (SELECT 1 FROM sync_nodes WHERE uid = ?1)",
        [uid],
        |r| r.get(0),
    )?;
    let mut stale = None;
    match &record.change {
        SyncChange::Put {
            parent,
            name,
            dir,
            mtime_ms,
            ctime_ms,
            readonly,
            content,
        } => {
            let (id, version) = if record.base == 0 {
                let Some(folder) = free_place(c, parent, name, 0)? else {
                    return Ok(CONFLICT);
                };
                // a folder deleted here before it was published still holds its uid
                let held: bool = c.query_row(
                    "SELECT EXISTS (SELECT 1 FROM nodes WHERE uid = ?1 AND uid <> '')",
                    [uid],
                    |r| r.get(0),
                )?;
                if published || held {
                    return Ok(CONFLICT);
                }
                c.execute(
                    "INSERT INTO nodes(parent, name, name_key, kind, mtime, ctime, atime, readonly, uid)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?5, ?7, ?8)",
                    (
                        folder as i64,
                        name,
                        name_key(name),
                        i64::from(!*dir),
                        mtime_ms,
                        ctime_ms,
                        readonly,
                        uid,
                    ),
                )?;
                (c.last_insert_rowid() as u64, 1)
            } else {
                let Some(row) = unchanged(c, uid, record.base)? else {
                    return Ok(CONFLICT);
                };
                stale = content.is_some().then_some(row.id);
                (row.id, row.version + 1)
            };
            let version = match content {
                Some(content) => {
                    adopt(c, id, version, content)?;
                    Cache::forget_tx(c, id)?;
                    Some(version as i64)
                }
                None => None,
            };
            c.execute(
                "UPDATE nodes SET mtime = ?2, readonly = ?3 WHERE id = ?1",
                (id as i64, mtime_ms, readonly),
            )?;
            c.execute(
                "INSERT INTO sync_nodes(uid, parent, name, dir, version, mtime, readonly, revision)
                 VALUES (?1, ?2, ?3, ?4, COALESCE(?5, 0), ?6, ?7, ?8)
                 ON CONFLICT(uid) DO UPDATE SET version = COALESCE(?5, version),
                     mtime = ?6, readonly = ?7, revision = ?8",
                (
                    uid, parent, name, dir, version, mtime_ms, readonly, revision,
                ),
            )?;
            if content.is_some() || record.base == 0 {
                mark(c, uid, CONTENT, revision)?;
            }
            if record.base == 0 {
                mark(c, uid, PLACE, revision)?;
            }
        }
        SyncChange::Move { parent, name } => {
            let Some(row) = unchanged(c, uid, record.base)? else {
                return Ok(CONFLICT);
            };
            let Some(folder) = free_place(c, parent, name, row.id)? else {
                return Ok(CONFLICT);
            };
            if inside(c, folder, row.id)? {
                return Ok(CONFLICT);
            }
            c.execute(
                "UPDATE nodes SET parent = ?2, name = ?3, name_key = ?4 WHERE id = ?1",
                (row.id as i64, folder as i64, name, name_key(name)),
            )?;
            c.execute(
                "UPDATE sync_nodes SET parent = ?2, name = ?3, revision = ?4 WHERE uid = ?1",
                (uid, parent, name, revision),
            )?;
            mark(c, uid, PLACE, revision)?;
        }
        SyncChange::Delete => {
            // gone on both PCs already: nothing to compare
            if node_of_uid(c, uid)?.is_some() {
                let Some(row) = unchanged(c, uid, record.base)? else {
                    return Ok(CONFLICT);
                };
                if !delete_if_empty(c, row.id)? {
                    return Ok(CONFLICT);
                }
                Cache::forget_tx(c, row.id)?;
                stale = Some(row.id);
            }
            c.execute("DELETE FROM sync_nodes WHERE uid = ?1", [uid])?;
        }
        SyncChange::Ack => {}
    }
    sync_gate::seen(c, revision)?;
    Ok((Applied::Done, stale))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applied {
    Done,
    /// It collides with something changed here; nothing was touched.
    Conflict,
}

impl<S: RemoteStorage> Volume<S> {
    /// Serialize sync-log passes across every clone of this volume.
    pub async fn sync_lock(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.inner.sync_lock.lock().await
    }

    /// Apply a record another PC published as message `revision`. Records are applied in that
    /// order; one already applied is ignored.
    pub fn sync_apply(&self, record: &SyncRecord, revision: i64) -> Result<Applied> {
        let id = self.inner.db.with(|c| node_of_uid(c, &record.uid))?;
        let guard = id.map(|id| self.guard(id));
        // writers take this lock, so the node cannot change between the check and the update
        let mut state = guard.as_ref().map(|g| lock(g));
        let (applied, stale) = self.inner.db.tx_durable(|c| {
            if revision <= position(c)? {
                return Ok((Applied::Done, None));
            }
            let outcome = apply(c, record, revision)?;
            if outcome.0 == Applied::Done {
                advance(c, revision)?;
            }
            Ok(outcome)
        })?;
        // the content this PC cached is no longer the file's
        if let Some(id) = stale {
            if let Some(state) = state.as_mut() {
                state.bump_all();
            }
            self.inner.cache.discard_file(id)?;
            self.cancel_node(id);
        }
        Ok(applied)
    }

    /// [`Volume::sync_apply`], settling a collision so both PCs keep everything.
    pub fn sync_merge(
        &self,
        record: &SyncRecord,
        revision: i64,
        from: &str,
        me: &str,
    ) -> Result<()> {
        if self.sync_apply(record, revision)? == Applied::Done {
            return Ok(());
        }
        let id = self
            .inner
            .db
            .with(|c| node_of_uid(c, &sync_merge::target(c, record)?))?;
        let guard = id.map(|id| self.guard(id));
        let mut state = guard.as_ref().map(|g| lock(g));
        let stale = self.inner.db.tx_durable(|c| {
            let stale = sync_merge::merge(c, record, revision, from, me)?;
            sync_gate::seen(c, revision)?;
            advance(c, revision)?;
            Ok(stale)
        })?;
        if let Some(stale) = stale {
            if let Some(state) = state.as_mut() {
                state.bump_all();
            }
            self.inner.cache.discard_file(stale)?;
            self.cancel_node(stale);
        }
        Ok(())
    }

    /// How many files and folders are conflict copies waiting to be looked at.
    pub fn sync_conflicts(&self) -> Result<u64> {
        self.inner.db.with(|c| {
            // earlier versions of a conflict copy are not something to look at
            let versions: Vec<String> = crate::catalog::version_roots(c)?
                .iter()
                .map(u64::to_string)
                .collect();
            Ok(c.query_row(
                &format!(
                    "SELECT COUNT(*) FROM nodes WHERE deleted = 0 AND name LIKE '% (conflict from %'
                       AND parent NOT IN ({})",
                    versions.join(",")
                ),
                [],
                |r| r.get::<_, i64>(0),
            )? as u64)
        })
    }

    /// This PC read back its own record, posted as `revision`. Usually it was noted when it was
    /// sent; a PC that stopped in between notes it now, or it would not know the others have it.
    pub fn sync_read_own(&self, record: &SyncRecord, revision: i64) -> Result<()> {
        if record.change != SyncChange::Ack {
            let (noted, known): (Option<i64>, bool) = self.inner.db.with(|c| {
                Ok((
                    c.query_row(
                        "SELECT revision FROM sync_nodes WHERE uid = ?1",
                        [&record.uid],
                        |r| r.get(0),
                    )
                    .optional()?,
                    c.query_row(
                        "SELECT EXISTS (SELECT 1 FROM sync_history WHERE revision = ?1)",
                        [revision],
                        |r| r.get(0),
                    )?,
                ))
            })?;
            let unnoted = match record.change {
                SyncChange::Put { .. } => !known && noted.is_none_or(|at| at < revision),
                _ => noted.is_some_and(|at| at < revision),
            };
            if unnoted {
                self.sync_sent(record, revision)?;
            }
        }
        self.sync_skip(revision)
    }

    /// Message `revision` is this PC's own: read, with nothing to apply.
    pub fn sync_skip(&self, revision: i64) -> Result<()> {
        self.inner.db.tx(|c| advance(c, revision))
    }

    /// The last record read from the log (0: none).
    pub fn sync_position(&self) -> Result<i64> {
        self.inner.db.with(position)
    }

    /// The newest log record this PC has read or published.
    pub fn sync_seen_position(&self) -> Result<i64> {
        self.inner.db.with(|c| {
            Ok(
                c.query_row("SELECT value FROM meta WHERE key = 'sync_seen'", [], |r| {
                    r.get(0)
                })
                .optional()?
                .unwrap_or(0),
            )
        })
    }

    /// What changed here since it was last published, in an order another PC can apply: deleted
    /// files (their names are free again), then folders before what is inside them, then deleted
    /// folders (now empty). A file still uploading is held back until the remote confirms it.
    /// Publish and call again until it returns nothing.
    pub fn sync_pending(&self) -> Result<Vec<SyncRecord>> {
        Ok(self.sync_unsent()?.0)
    }

    /// [`Volume::sync_pending`] and [`Volume::sync_waiting`] from one read of the catalog: read
    /// apart, a file whose upload is confirmed in between is in neither.
    pub fn sync_unsent(&self) -> Result<(Vec<SyncRecord>, u64)> {
        self.inner.db.with(|c| {
            let rows = rows(c, None)?;
            let parents: HashMap<NodeId, NodeId> =
                rows.iter().map(|r| (r.id, r.parent_id)).collect();
            let depth = |mut id| {
                let mut level = 0;
                while let Some(&parent) = parents.get(&id) {
                    (id, level) = (parent, level + 1);
                }
                level
            };
            let mut order: Vec<&Row> = rows.iter().collect();
            // versions go first: the other PC holds its reference before it lets the content go
            let versions = crate::catalog::version_roots(c)?;
            let later = |r: &Row| !versions.contains(&r.id) && !versions.contains(&r.parent_id);
            order.sort_by_key(|r| (later(r), depth(r.id), r.id));
            let (mut records, dirs) = deletions(c)?;
            for row in order {
                records.extend(change(c, row)?);
            }
            records.extend(dirs);
            if records.is_empty() {
                sync_gate::checkpoint(c)?;
            }
            Ok((records, waiting(&rows)))
        })
    }

    /// Files whose content here is not confirmed on the remote yet: the other PCs cannot be told
    /// about it, so [`Volume::sync_pending`] leaves it out.
    pub fn sync_waiting(&self) -> Result<u64> {
        self.inner.db.with(|c| Ok(waiting(&rows(c, None)?)))
    }

    /// `record` is in the channel as message `revision`.
    pub fn sync_sent(&self, record: &SyncRecord, revision: i64) -> Result<()> {
        self.inner.db.tx_durable(|c| {
            match &record.change {
                SyncChange::Put {
                    parent,
                    name,
                    dir,
                    mtime_ms,
                    readonly,
                    content,
                    ..
                } => {
                    c.execute(
                        "INSERT INTO sync_nodes(uid, parent, name, dir, version, mtime, readonly, revision)
                         VALUES (?1, ?2, ?3, ?4, COALESCE(?5, 0), ?6, ?7, ?8)
                         ON CONFLICT(uid) DO UPDATE SET version = COALESCE(?5, version),
                             mtime = ?6, readonly = ?7, revision = ?8",
                        (
                            &record.uid,
                            parent,
                            name,
                            dir,
                            content.as_ref().map(|x| x.version as i64),
                            mtime_ms,
                            readonly,
                            revision,
                        ),
                    )?;
                    if content.is_some() || record.base == 0 {
                        mark(c, &record.uid, CONTENT, revision)?;
                    }
                    if record.base == 0 {
                        mark(c, &record.uid, PLACE, revision)?;
                    }
                }
                SyncChange::Move { parent, name } => {
                    c.execute(
                        "UPDATE sync_nodes SET parent = ?2, name = ?3, revision = ?4 WHERE uid = ?1",
                        (&record.uid, parent, name, revision),
                    )?;
                    mark(c, &record.uid, PLACE, revision)?;
                }
                SyncChange::Delete => {
                    c.execute("DELETE FROM sync_nodes WHERE uid = ?1", [&record.uid])?;
                }
                SyncChange::Ack => return sync_gate::ack_sent(c, record.base),
            }
            sync_gate::seen(c, revision)
        })
    }
}
