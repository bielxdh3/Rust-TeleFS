//! Changes to tell the other PCs that share this drive (docs/rust/SYNC.md).

use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncContent {
    /// Local version this content was published as; the receiver ignores it.
    pub version: u64,
    pub size: u64,
    pub parts: Vec<SyncPart>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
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
    readonly: bool,
    /// An upload of newer content is not confirmed yet.
    busy: bool,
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

fn rows(c: &Connection) -> Result<Vec<Row>> {
    // shortcut: compares every node on each pass; keep a dirty list if large drives make it slow
    let mut st = c.prepare(
        "SELECT n.id, n.parent, n.uid, p.uid, n.name, n.kind, n.mtime, n.ctime, n.version, n.readonly,
                EXISTS (SELECT 1 FROM upload_jobs j
                        WHERE j.node = n.id AND j.state <> 'remote_confirmed'),
                s.parent, s.name, s.version, s.mtime, s.readonly, s.revision
         FROM nodes n JOIN nodes p ON p.id = n.parent LEFT JOIN sync_nodes s ON s.uid = n.uid
         WHERE n.deleted = 0",
    )?;
    let rows = st.query_map([], |r| {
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
            sent,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn content(c: &Connection, id: NodeId, version: u64) -> Result<SyncContent> {
    let mut st = c.prepare(
        "SELECT idx, offset, len, hash, remote_ref, block_size, block_hashes, overhead,
                CASE WHEN seal_node < 0 THEN node ELSE seal_node END,
                CASE WHEN seal_version < 0 THEN version ELSE seal_version END, content_hash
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
    if row.busy {
        return Ok(None);
    }
    let new_content = !row.dir && row.sent.as_ref().is_none_or(|s| s.version != row.version);
    let needed = match &row.sent {
        // a file that was never published has nothing another PC could read
        None => row.dir || row.version > 0,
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

impl<S: RemoteStorage> Volume<S> {
    /// What changed here since it was last published, in an order another PC can apply: deleted
    /// files (their names are free again), then folders before what is inside them, then deleted
    /// folders (now empty). A file still uploading is held back until the remote confirms it.
    /// Publish and call again until it returns nothing.
    pub fn sync_pending(&self) -> Result<Vec<SyncRecord>> {
        self.inner.db.with(|c| {
            let rows = rows(c)?;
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
            order.sort_by_key(|r| (depth(r.id), r.id));
            let (mut records, dirs) = deletions(c)?;
            for row in order {
                records.extend(change(c, row)?);
            }
            records.extend(dirs);
            Ok(records)
        })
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
                }
                SyncChange::Move { parent, name } => {
                    c.execute(
                        "UPDATE sync_nodes SET parent = ?2, name = ?3, revision = ?4 WHERE uid = ?1",
                        (&record.uid, parent, name, revision),
                    )?;
                }
                SyncChange::Delete => {
                    c.execute("DELETE FROM sync_nodes WHERE uid = ?1", [&record.uid])?;
                }
            }
            Ok(())
        })
    }
}
