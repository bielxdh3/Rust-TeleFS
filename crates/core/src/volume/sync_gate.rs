//! When may a part that became unused be deleted? Only once every other PC has applied the record
//! that made it so (docs/rust/SYNC.md).

use super::*;

fn meta(c: &Connection, key: &str) -> Result<i64> {
    Ok(
        c.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()?
            .unwrap_or(0),
    )
}

fn set_meta(c: &Connection, key: &str, value: i64) -> Result<()> {
    c.execute(
        "INSERT INTO meta(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
        (key, value),
    )?;
    Ok(())
}

/// A change record with message id `revision` was published or applied here.
pub(super) fn seen(c: &Connection, revision: i64) -> Result<()> {
    set_meta(c, "sync_seen", revision.max(meta(c, "sync_seen")?))
}

/// Everything changed up to now is in the log.
pub(super) fn checkpoint(c: &Connection) -> Result<()> {
    let revision = meta(c, "sync_seen")?;
    if revision > 0 {
        c.execute(
            "INSERT OR REPLACE INTO sync_checkpoints(revision, at) VALUES (?1, ?2)",
            (revision, next_retention_timestamp_tx(c)?),
        )?;
    }
    floor(c)
}

/// `device` says it has applied every change up to `acked`.
pub(super) fn acked(c: &Connection, device: &str, acked: i64) -> Result<()> {
    let acked = acked.max(0);
    c.execute(
        "INSERT INTO sync_devices(device, acked) VALUES (?1, ?2)
         ON CONFLICT(device) DO UPDATE SET acked = MAX(acked, ?2)",
        (device, acked),
    )?;
    floor(c)
}

/// Recompute the deletion floor: the last checkpoint every other PC has passed. With no other PC
/// there is nothing to wait for.
fn floor(c: &Connection) -> Result<()> {
    let slowest: Option<i64> =
        c.query_row("SELECT MIN(acked) FROM sync_devices", [], |r| r.get(0))?;
    match slowest {
        None => {
            c.execute("DELETE FROM meta WHERE key = 'sync_floor_ms'", [])?;
        }
        Some(slowest) => {
            let at: i64 = c.query_row(
                "SELECT COALESCE(MAX(at), 0) FROM sync_checkpoints WHERE revision <= ?1",
                [slowest],
                |r| r.get(0),
            )?;
            set_meta(c, "sync_floor_ms", at)?;
            c.execute("DELETE FROM sync_checkpoints WHERE at < ?1", [at])?;
        }
    }
    Ok(())
}

fn join_tx(c: &Connection, source: &str) -> Result<()> {
    // The snapshot's node floor distinguishes changes made here from the source's unpublished
    // files. New local files can have no upload job or cache entry.
    const THEIRS: &str = "SELECT id FROM nodes WHERE kind = 1
         AND uid NOT IN (SELECT uid FROM sync_nodes)
         AND id NOT IN (SELECT node FROM upload_jobs)
         AND id NOT IN (SELECT node FROM cache_entries)
         AND id NOT IN (SELECT node FROM remote_view_files)
         AND id <= COALESCE((SELECT value FROM meta WHERE key = 'sync_join_node_floor'), id)";
    c.execute(&format!("DELETE FROM parts WHERE node IN ({THEIRS})"), [])?;
    c.execute(
        &format!(
            "UPDATE nodes SET deleted = 1, uid = lower(hex(randomblob(16)))
             WHERE id IN ({THEIRS})"
        ),
        [],
    )?;
    // A newly enrolled device starts its own acknowledgement stream.
    c.execute_batch(
        "DELETE FROM parts WHERE state <> 'live' AND node NOT IN
             (SELECT node FROM upload_jobs)
             AND node <= COALESCE((SELECT value FROM meta WHERE key = 'sync_join_node_floor'), node);
         DELETE FROM sync_nodes
             WHERE uid NOT IN (SELECT uid FROM nodes WHERE deleted = 0);
         UPDATE sync_nodes SET (parent, name, version, mtime, readonly) =
             (SELECT p.uid, n.name, n.version, n.mtime, n.readonly
              FROM nodes n JOIN nodes p ON p.id = n.parent
              WHERE n.uid = sync_nodes.uid AND n.uid <> '')
             WHERE uid NOT IN (SELECT n.uid FROM nodes n JOIN upload_jobs j ON j.node = n.id);
         DELETE FROM sync_devices;
         DELETE FROM sync_checkpoints;
         DELETE FROM meta WHERE key IN ('sync_acked', 'sync_join_node_floor');",
    )?;
    acked(c, source, 0)
}

impl<S: RemoteStorage> Volume<S> {
    /// The record telling the other PCs what this one has applied, when there is news for them.
    /// `None` while this PC still has something to publish or upload: it may be about to refer to
    /// a part the others are waiting to delete.
    pub fn sync_ack(&self, device: &str) -> Result<Option<SyncRecord>> {
        if !self.sync_pending()?.is_empty() {
            return Ok(None);
        }
        self.inner.db.with(|c| {
            let busy: bool = c.query_row(
                "SELECT EXISTS (SELECT 1 FROM upload_jobs WHERE state <> 'remote_confirmed')",
                [],
                |r| r.get(0),
            )?;
            let seen = meta(c, "sync_seen")?.min(meta(c, "sync_position")?);
            Ok(
                (!busy && seen > meta(c, "sync_acked")?).then(|| SyncRecord {
                    uid: device.to_owned(),
                    base: seen,
                    change: SyncChange::Ack,
                }),
            )
        })
    }

    /// This volume was just made from `source`'s catalog snapshot.
    ///
    /// The catalog holds `source`'s private state. This PC keeps only what was published or is
    /// part of a published item, forgets the rest (`source` publishes it itself), and deletes
    /// nothing until `source` acks.
    pub fn sync_join(&self, source: &str) -> Result<()> {
        self.inner.db.tx_durable(|c| join_tx(c, source))
    }

    /// Call before syncing as `device`: a catalog that was another PC's joins it first.
    pub fn sync_enroll(&self, device: &str) -> Result<()> {
        const OWNER: &str = "sync_device";
        let owner = |c: &Connection| -> Result<Option<String>> {
            Ok(
                c.query_row("SELECT value FROM meta_text WHERE key = ?1", [OWNER], |r| {
                    r.get(0)
                })
                .optional()?,
            )
        };
        // every sync pass enrolls; with nothing to change it must not wait for a grouped send
        if self.inner.db.with(owner)?.as_deref() == Some(device) {
            return Ok(());
        }
        // Compaction moves remote refs without publishing sync records, so enrollment shares
        // its lock and retries if an an in-flight bundle operation still owns the bundle.
        let Ok(_alone) = self.inner.bundling.try_lock() else {
            return Err(CoreError::Cancelled);
        };
        self.inner.db.tx_durable(|c| {
            if let Some(source) = owner(c)?.as_deref().filter(|source| *source != device) {
                join_tx(c, source)?;
            }
            c.execute(
                "INSERT INTO meta_text(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = ?2",
                (OWNER, device),
            )?;
            Ok(())
        })
    }

    /// The other PCs deletions wait for.
    pub fn sync_devices(&self) -> Result<Vec<String>> {
        self.inner.db.with(|c| {
            let mut st = c.prepare("SELECT device FROM sync_devices ORDER BY device")?;
            let names = st.query_map([], |r| r.get(0))?;
            Ok(names.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Stop waiting for a PC that left the drive.
    pub fn sync_forget_device(&self, device: &str) -> Result<()> {
        self.inner.db.tx_durable(|c| {
            c.execute("DELETE FROM sync_devices WHERE device = ?1", [device])?;
            floor(c)
        })
    }
}

/// This PC's own ack is in the log.
pub(super) fn ack_sent(c: &Connection, seen: i64) -> Result<()> {
    set_meta(c, "sync_acked", seen.max(meta(c, "sync_acked")?))
}
