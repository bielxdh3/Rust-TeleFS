//! Records that collide with something here (docs/rust/SYNC.md). Both PCs read the same log in the
//! same order, so the rules below only depend on it: the earlier change keeps the name, and the
//! later one becomes a conflict copy whose identity both sides can derive.

use super::sync::{adopt, inside, node_of_uid};
use super::*;
use crate::catalog::{ROOT_ID, delete_if_empty, holds_trash, in_trash, is_trash_uid, restore};
use crate::path::{MAX_COMPONENT_UTF16, name_key, validate_component};

pub(super) const CONTENT: i64 = 0;
pub(super) const PLACE: i64 = 1;

/// `uid` changed its content or its place in record `revision`.
pub(super) fn mark(c: &Connection, uid: &str, kind: i64, revision: i64) -> Result<()> {
    c.execute(
        "INSERT OR IGNORE INTO sync_history(uid, kind, revision) VALUES (?1, ?2, ?3)",
        (uid, kind, revision),
    )?;
    Ok(())
}

/// The first change of this kind that a sender who had seen up to `base` did not know.
fn unseen(c: &Connection, uid: &str, kind: i64, base: i64) -> Result<Option<i64>> {
    Ok(c.query_row(
        "SELECT MIN(revision) FROM sync_history WHERE uid = ?1 AND kind = ?2 AND revision > ?3",
        (uid, kind, base),
        |r| r.get(0),
    )?)
}

/// The item a record is about: its own, or the conflict copy its base ended up in.
pub(super) fn target(c: &Connection, record: &SyncRecord) -> Result<String> {
    Ok(c.query_row(
        "SELECT uid FROM sync_branches WHERE revision = ?1",
        [record.base],
        |r| r.get(0),
    )
    .optional()?
    .unwrap_or_else(|| record.uid.clone()))
}

fn branch_uid(uid: &str, loser: &str, winner: i64) -> String {
    let hash = blake3::hash(format!("{uid}\0{loser}\0{winner}").as_bytes());
    hash.to_hex()[..32].to_owned()
}

struct Shadow {
    parent: String,
    name: String,
    version: u64,
}

struct Local {
    id: NodeId,
    parent: String,
    name: String,
    dir: bool,
    version: u64,
    /// Content here that the other PCs have not been told about.
    edited: bool,
}

fn shadow(c: &Connection, uid: &str) -> Result<Option<Shadow>> {
    Ok(c.query_row(
        "SELECT parent, name, version FROM sync_nodes WHERE uid = ?1",
        [uid],
        |r| {
            Ok(Shadow {
                parent: r.get(0)?,
                name: r.get(1)?,
                version: r.get::<_, i64>(2)? as u64,
            })
        },
    )
    .optional()?)
}

fn local(c: &Connection, uid: &str, published: Option<&Shadow>) -> Result<Option<Local>> {
    let found = c
        .query_row(
            "SELECT n.id, p.uid, n.name, n.kind, n.version,
                    EXISTS (SELECT 1 FROM upload_jobs j
                            WHERE j.node = n.id AND j.state <> 'remote_confirmed')
                    OR EXISTS (SELECT 1 FROM cache_entries e WHERE e.node = n.id AND e.dirty = 1)
             FROM nodes n JOIN nodes p ON p.id = n.parent
             WHERE n.uid = ?1 AND n.uid <> '' AND n.deleted = 0",
            [uid],
            |r| {
                Ok(Local {
                    id: r.get::<_, i64>(0)? as u64,
                    parent: r.get(1)?,
                    name: r.get(2)?,
                    dir: r.get::<_, i64>(3)? == 0,
                    version: r.get::<_, i64>(4)? as u64,
                    edited: r.get(5)?,
                })
            },
        )
        .optional()?;
    Ok(found.map(|mut node| {
        node.edited |= !node.dir && published.is_some_and(|s| s.version != node.version);
        node
    }))
}

/// The live folder `uid`; a folder deleted here that another PC still uses comes back.
fn folder(c: &Connection, uid: &str) -> Result<NodeId> {
    if let Some(id) = node_of_uid(c, uid)? {
        return Ok(id);
    }
    let gone: Option<(i64, String, String)> = c
        .query_row(
            "SELECT n.id, p.uid, n.name FROM nodes n JOIN nodes p ON p.id = n.parent
             WHERE n.uid = ?1 AND n.kind = 0",
            [uid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((id, parent, name)) = gone else {
        return Ok(ROOT_ID);
    };
    let parent = folder(c, &parent)?;
    let name = free_name(c, parent, &name, "this PC", true, id as u64)?;
    c.execute(
        "UPDATE nodes SET deleted = 0, parent = ?2, name = ?3, name_key = ?4 WHERE id = ?1",
        (id, parent as i64, &name, name_key(&name)),
    )?;
    Ok(id as u64)
}

fn taken(c: &Connection, folder: NodeId, name: &str, except: NodeId) -> Result<Option<String>> {
    Ok(c.query_row(
        "SELECT uid FROM nodes
         WHERE parent = ?1 AND name_key = ?2 AND deleted = 0 AND id <> ?3",
        (folder as i64, name_key(name), except as i64),
        |r| r.get(0),
    )
    .optional()?)
}

/// `name`, or a conflict name naming `pc` if something else in `folder` already has it.
fn free_name(
    c: &Connection,
    folder: NodeId,
    name: &str,
    pc: &str,
    dir: bool,
    except: NodeId,
) -> Result<String> {
    if taken(c, folder, name, except)?.is_none() {
        return Ok(name.to_owned());
    }
    conflict_name(c, folder, name, pc, dir, except)
}

fn take_utf16(s: &str, limit: usize) -> &str {
    let mut units = 0;
    for (at, ch) in s.char_indices() {
        units += ch.len_utf16();
        if units > limit {
            return &s[..at];
        }
    }
    s
}

fn conflict_name(
    c: &Connection,
    folder: NodeId,
    name: &str,
    pc: &str,
    dir: bool,
    except: NodeId,
) -> Result<String> {
    let (stem, ext) = match name.rfind('.') {
        Some(dot) if !dir && dot > 0 => name.split_at(dot),
        _ => (name, ""),
    };
    let pc: String = pc
        .chars()
        .filter(|c| c.is_alphanumeric() || " -_".contains(*c))
        .take(40)
        .collect();
    for n in 1.. {
        let count = if n > 1 {
            format!(" {n}")
        } else {
            String::new()
        };
        let suffix = format!(" (conflict from {pc}){count}");
        let suffix_len = suffix.encode_utf16().count();
        if suffix_len > MAX_COMPONENT_UTF16 {
            return Err(CoreError::InvalidName(
                "conflict name suffix exceeds 255 UTF-16 units".into(),
            ));
        }
        let ext = take_utf16(ext, MAX_COMPONENT_UTF16 - suffix_len).trim_end_matches([' ', '.']);
        let stem = take_utf16(
            stem,
            MAX_COMPONENT_UTF16 - suffix_len - ext.encode_utf16().count(),
        );
        let candidate = format!("{stem}{suffix}{ext}");
        validate_component(&candidate)?;
        if taken(c, folder, &candidate, except)?.is_none() {
            return Ok(candidate);
        }
    }
    unreachable!("some number is free")
}

/// The record being merged: its message id, the PC that wrote it and this one.
struct Arrival<'a> {
    revision: i64,
    from: &'a str,
    me: &'a str,
}

/// Make `name` in `folder` available to the item published as `revision` by `from`, and return
/// the name it gets. Whatever was published earlier keeps the name; anything else steps aside.
fn claim(
    c: &Connection,
    folder: NodeId,
    name: &str,
    dir: bool,
    arrival: &Arrival<'_>,
    except: NodeId,
) -> Result<String> {
    let Some(holder) = taken(c, folder, name, except)? else {
        return Ok(name.to_owned());
    };
    // an imported chat's folder is this PC's own and cannot be renamed under the agent
    let view: bool = c.query_row(
        "SELECT EXISTS (SELECT 1 FROM nodes n JOIN remote_view_directories d ON d.node = n.id
                        WHERE n.uid = ?1 UNION ALL
                        SELECT 1 FROM nodes n JOIN remote_view_files f ON f.node = n.id
                        WHERE n.uid = ?1)",
        [&holder],
        |r| r.get(0),
    )?;
    let earlier: Option<i64> = c.query_row(
        "SELECT MAX(revision) FROM sync_history WHERE uid = ?1 AND kind = ?2",
        (&holder, PLACE),
        |r| r.get(0),
    )?;
    if view || earlier.is_some_and(|theirs| theirs < arrival.revision) {
        return conflict_name(c, folder, name, arrival.from, dir, except);
    }
    let (id, holder_dir): (i64, bool) = c.query_row(
        "SELECT id, kind = 0 FROM nodes WHERE uid = ?1 AND deleted = 0",
        [&holder],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let aside = conflict_name(c, folder, name, arrival.me, holder_dir, id as u64)?;
    c.execute(
        "UPDATE nodes SET name = ?2, name_key = ?3 WHERE id = ?1",
        (id, &aside, name_key(&aside)),
    )?;
    // if it is already in the log, the others give it this same name when they read it
    c.execute(
        "UPDATE sync_nodes SET name = ?2 WHERE uid = ?1",
        (&holder, &aside),
    )?;
    Ok(name.to_owned())
}

/// What a record says an item is.
struct Item<'a> {
    parent: &'a str,
    name: &'a str,
    dir: bool,
    mtime_ms: i64,
    ctime_ms: i64,
    readonly: bool,
    content: Option<&'a SyncContent>,
}

/// Create item `uid` under `name` here and note it as published at `revision`.
fn create(
    c: &Connection,
    uid: &str,
    folder: NodeId,
    name: &str,
    item: &Item<'_>,
    revision: i64,
) -> Result<()> {
    // a deleted node may still hold the uid
    c.execute(
        "UPDATE nodes SET uid = lower(hex(randomblob(16))) WHERE uid = ?1 AND uid <> ''",
        [uid],
    )?;
    c.execute(
        "INSERT INTO nodes(parent, name, name_key, kind, mtime, ctime, atime, readonly, uid)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?5, ?7, ?8)",
        (
            folder as i64,
            name,
            name_key(name),
            i64::from(!item.dir),
            item.mtime_ms,
            item.ctime_ms,
            item.readonly,
            uid,
        ),
    )?;
    let id = c.last_insert_rowid() as u64;
    let version = match item.content {
        Some(content) => {
            adopt(c, id, 1, content)?;
            1
        }
        None => 0,
    };
    let parent: String = c.query_row(
        "SELECT uid FROM nodes WHERE id = ?1",
        [folder as i64],
        |r| r.get(0),
    )?;
    c.execute(
        "INSERT OR REPLACE INTO sync_nodes(uid, parent, name, dir, version, mtime, readonly, revision)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        (
            uid,
            parent,
            name,
            item.dir,
            version,
            item.mtime_ms,
            item.readonly,
            revision,
        ),
    )?;
    mark(c, uid, CONTENT, revision)?;
    mark(c, uid, PLACE, revision)
}

/// Note folder `uid` as published at `revision`, under `name` in the record's parent.
fn note_folder(
    c: &Connection,
    uid: &str,
    item: &Item<'_>,
    name: &str,
    revision: i64,
) -> Result<()> {
    c.execute(
        "INSERT OR REPLACE INTO sync_nodes(uid, parent, name, dir, version, mtime, readonly, revision)
         VALUES (?1, ?2, ?3, 1, 0, ?4, ?5, ?6)",
        (uid, item.parent, name, item.mtime_ms, item.readonly, revision),
    )?;
    mark(c, uid, CONTENT, revision)?;
    mark(c, uid, PLACE, revision)
}

/// Restore the current file version after a tombstone only when its retained parts still cover
/// the whole file. Parts removed by remote collection cannot be reconstructed from a Move.
fn restore_parts(c: &Connection, id: NodeId, version: u64, size: u64) -> Result<bool> {
    let parts = {
        let mut st = c.prepare(
            "SELECT offset, len FROM parts
             WHERE node = ?1 AND version = ?2 AND state IN ('live', 'obsolete') ORDER BY idx",
        )?;
        st.query_map((id as i64, version as i64), |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut end = 0u64;
    for (offset, len) in parts {
        if offset < 0 || len <= 0 || offset as u64 != end {
            return Ok(false);
        }
        let Some(next) = end.checked_add(len as u64) else {
            return Ok(false);
        };
        if next > size {
            return Ok(false);
        }
        end = next;
    }
    if end != size {
        return Ok(false);
    }
    c.execute(
        "UPDATE parts SET state = 'live', obsolete_at = 0
         WHERE node = ?1 AND version = ?2 AND state = 'obsolete'",
        (id as i64, version as i64),
    )?;
    Ok(true)
}

/// This PC's own change to `uid` is the later one: its node and all it published since `base`
/// become the conflict copy `copy`.
fn step_aside(
    c: &Connection,
    uid: &str,
    copy: &str,
    node: &Local,
    me: &str,
    base: i64,
) -> Result<()> {
    let folder: i64 = c.query_row(
        "SELECT parent FROM nodes WHERE id = ?1",
        [node.id as i64],
        |r| r.get(0),
    )?;
    let name = conflict_name(c, folder as u64, &node.name, me, node.dir, node.id)?;
    c.execute(
        "UPDATE nodes SET uid = ?2, name = ?3, name_key = ?4 WHERE id = ?1",
        (node.id as i64, copy, &name, name_key(&name)),
    )?;
    c.execute(
        "UPDATE sync_nodes SET uid = ?2, name = ?3 WHERE uid = ?1",
        (uid, copy, &name),
    )?;
    c.execute(
        "UPDATE sync_history SET uid = ?2 WHERE uid = ?1 AND revision > ?3",
        (uid, copy, base),
    )?;
    Ok(())
}

/// Returns the node whose cached bytes went stale.
///
/// A delete into the recycle bin is a move, so it combines with a concurrent edit instead of
/// losing to it: the edited file is taken back out, or the edit would expire in the bin.
pub(super) fn merge(
    c: &Connection,
    record: &SyncRecord,
    revision: i64,
    from: &str,
    me: &str,
) -> Result<Option<NodeId>> {
    let uid = target(c, record)?;
    // moved here, by a record or not yet published, without the sender of this content knowing
    let moved_unseen = matches!(
        record.change,
        SyncChange::Put {
            content: Some(_),
            ..
        }
    ) && (unseen(c, &uid, PLACE, record.base)?.is_some()
        || local(c, &uid, None)?
            .zip(shadow(c, &uid)?)
            .is_some_and(|(here, sent)| here.parent != sent.parent));
    let stale = merge_record(c, record, revision, from, me)?;
    if moved_unseen
        && let Some(node) = local(c, &uid, None)?
        && !node.dir
        && in_trash(c, node.id)?
    {
        restore(c, node.id)?;
        // the move back is made on top of the move into the bin, which may be newer than the
        // content just merged: based on anything older, the other PCs would ignore it
        c.execute(
            "UPDATE sync_nodes SET revision = MAX(revision, COALESCE(
                 (SELECT MAX(revision) FROM sync_history WHERE uid = ?1), 0)) WHERE uid = ?1",
            [&uid],
        )?;
    }
    Ok(stale)
}

fn merge_record(
    c: &Connection,
    record: &SyncRecord,
    revision: i64,
    from: &str,
    me: &str,
) -> Result<Option<NodeId>> {
    let uid = target(c, record)?;
    let uid = uid.as_str();
    if uid != record.uid {
        c.execute(
            "INSERT OR REPLACE INTO sync_branches(revision, uid) VALUES (?1, ?2)",
            (revision, uid),
        )?;
    }
    let arrival = Arrival { revision, from, me };
    let published = shadow(c, uid)?;
    let here = local(c, uid, published.as_ref())?;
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
            let item = Item {
                parent,
                name,
                dir: *dir,
                mtime_ms: *mtime_ms,
                ctime_ms: *ctime_ms,
                readonly: *readonly,
                content: content.as_ref(),
            };
            validate_component(item.name)?;
            // Two PCs made this folder on their own, under one uid, and may both have published
            // it before reading the other: the place published first is everyone's.
            if let Some(node) = &here
                && record.base == 0
                && item.dir
                && node.dir
            {
                let untouched = match &published {
                    Some(p) => p.parent == node.parent && p.name == node.name,
                    None => c.query_row(
                        "SELECT EXISTS (SELECT 1 FROM meta_text WHERE key = ?1 AND value = ?2)",
                        (
                            format!("made:{uid}"),
                            format!("{}/{}", node.parent, node.name),
                        ),
                        |r| r.get(0),
                    )?,
                };
                let ours: Option<i64> = c.query_row(
                    "SELECT MIN(revision) FROM sync_history WHERE uid = ?1 AND kind = ?2",
                    (uid, PLACE),
                    |r| r.get(0),
                )?;
                if untouched && ours.is_none_or(|ours| revision < ours) {
                    let folder = folder(c, item.parent)?;
                    // shortcut: two folders moved into each other stay as each PC has them
                    if !inside(c, folder, node.id)? {
                        let name = claim(c, folder, item.name, true, &arrival, node.id)?;
                        c.execute(
                            "UPDATE nodes SET parent = ?2, name = ?3, name_key = ?4 WHERE id = ?1",
                            (node.id as i64, folder as i64, &name, name_key(&name)),
                        )?;
                        note_folder(c, uid, &item, &name, revision)?;
                        return Ok(None);
                    }
                }
                // moved here before it was ever published: that is a change on top of theirs,
                // so it goes out as a move
                if published.is_none() && !untouched {
                    note_folder(c, uid, &item, item.name, revision)?;
                    return Ok(None);
                }
            }
            // made on both PCs under one uid and deleted here before it was ever published: theirs
            // is noted as published, so the deletion goes out to them
            if here.is_none() && published.is_none() && record.base == 0 && item.dir {
                let deleted: bool = c.query_row(
                    "SELECT EXISTS (SELECT 1 FROM nodes WHERE uid = ?1)
                        AND EXISTS (SELECT 1 FROM meta_text WHERE key = 'made:' || ?1)",
                    [uid],
                    |r| r.get(0),
                )?;
                if deleted {
                    note_folder(c, uid, &item, item.name, revision)?;
                    return Ok(None);
                }
            }
            let Some(published) = published else {
                // new, or changed by another PC while this one deleted it: a change survives
                if here.is_none() && (record.base == 0 || item.content.is_some()) {
                    let folder = folder(c, item.parent)?;
                    let name = claim(c, folder, item.name, item.dir, &arrival, 0)?;
                    create(c, uid, folder, &name, &item, revision)?;
                }
                return Ok(None);
            };
            if let Some(content) = item.content {
                match unseen(c, uid, CONTENT, record.base)? {
                    Some(winner) if winner < revision => {
                        // theirs is the later one: it becomes the copy
                        let copy = branch_uid(uid, from, winner);
                        c.execute(
                            "INSERT OR REPLACE INTO sync_branches(revision, uid) VALUES (?1, ?2)",
                            (revision, &copy),
                        )?;
                        let folder = folder(c, &published.parent)?;
                        let name = conflict_name(c, folder, &published.name, from, false, 0)?;
                        create(c, &copy, folder, &name, &item, revision)?;
                        return Ok(None);
                    }
                    Some(_) => {
                        // theirs came first, so this PC's is the later one
                        if let Some(node) = &here {
                            let copy = branch_uid(uid, me, revision);
                            step_aside(c, uid, &copy, node, me, record.base)?;
                        }
                        c.execute("DELETE FROM sync_nodes WHERE uid = ?1", [uid])?;
                    }
                    None if here.as_ref().is_some_and(|n| n.edited) => {
                        // an edit nobody has seen yet: it goes on as a new file
                        let node = here.as_ref().expect("checked above");
                        let fresh: String =
                            c.query_row("SELECT lower(hex(randomblob(16)))", [], |r| r.get(0))?;
                        let folder = folder(c, &node.parent)?;
                        let aside = conflict_name(c, folder, &node.name, me, false, node.id)?;
                        c.execute(
                            "UPDATE nodes SET uid = ?2, name = ?3, name_key = ?4 WHERE id = ?1",
                            (node.id as i64, fresh, &aside, name_key(&aside)),
                        )?;
                        c.execute("DELETE FROM sync_nodes WHERE uid = ?1", [uid])?;
                    }
                    None => {
                        if let Some(node) = &here {
                            adopt(c, node.id, node.version + 1, content)?;
                            Cache::forget_tx(c, node.id)?;
                            c.execute(
                                "UPDATE nodes SET mtime = ?2, readonly = ?3 WHERE id = ?1",
                                (node.id as i64, item.mtime_ms, item.readonly),
                            )?;
                            c.execute(
                                "UPDATE sync_nodes SET version = ?2, mtime = ?3, readonly = ?4,
                                     revision = ?5 WHERE uid = ?1",
                                (
                                    uid,
                                    (node.version + 1) as i64,
                                    item.mtime_ms,
                                    item.readonly,
                                    revision,
                                ),
                            )?;
                            mark(c, uid, CONTENT, revision)?;
                            return Ok(Some(node.id));
                        }
                        // deleted here, not yet published: the change survives
                    }
                }
                // the winning content takes the original's place
                let folder = folder(c, &published.parent)?;
                let name = claim(c, folder, &published.name, false, &arrival, 0)?;
                create(c, uid, folder, &name, &item, revision)?;
            } else if let Some(node) = here.filter(|n| !n.edited) {
                c.execute(
                    "UPDATE nodes SET mtime = ?2, readonly = ?3 WHERE id = ?1",
                    (node.id as i64, item.mtime_ms, item.readonly),
                )?;
                c.execute(
                    "UPDATE sync_nodes SET mtime = ?2, readonly = ?3, revision = ?4 WHERE uid = ?1",
                    (uid, item.mtime_ms, item.readonly, revision),
                )?;
            }
        }
        SyncChange::Move { parent, name } => {
            validate_component(name)?;
            if unseen(c, uid, PLACE, record.base)?.is_some_and(|winner| winner < revision) {
                return Ok(None);
            }
            // into the recycle bin of a PC that has not seen the edit made here
            let into_bin = is_trash_uid(parent)
                || match node_of_uid(c, parent)? {
                    Some(id) => holds_trash(c, id)?,
                    None => false,
                };
            if into_bin && here.as_ref().is_some_and(|n| !n.dir && n.edited) {
                return Ok(None);
            }
            // a move of something deleted here brings it back
            let found: Option<(i64, bool, bool, i64, i64)> = c
                .query_row(
                    "SELECT id, kind = 0, deleted = 1, version, size
                     FROM nodes WHERE uid = ?1 AND uid <> ''",
                    [uid],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()?;
            let Some((id, dir, deleted, version, size)) = found else {
                return Ok(None);
            };
            let folder = folder(c, parent)?;
            // shortcut: two folders moved into each other stay as each PC has them
            if inside(c, folder, id as u64)? {
                return Ok(None);
            }
            if deleted && !dir && !restore_parts(c, id as u64, version as u64, size as u64)? {
                // Collected parts cannot return, so leave the tombstone and consume this move.
                return Ok(None);
            }
            let name = claim(c, folder, name, dir, &arrival, id as u64)?;
            c.execute(
                "UPDATE nodes SET deleted = 0, parent = ?2, name = ?3, name_key = ?4 WHERE id = ?1",
                (id, folder as i64, &name, name_key(&name)),
            )?;
            c.execute(
                "INSERT INTO sync_nodes(uid, parent, name, dir, version, mtime, readonly, revision)
                 SELECT uid, ?2, ?3, kind = 0, version, mtime, readonly, ?4 FROM nodes WHERE id = ?1
                 ON CONFLICT(uid) DO UPDATE SET parent = ?2, name = ?3, revision = ?4",
                (id, parent, &name, revision),
            )?;
            mark(c, uid, PLACE, revision)?;
        }
        SyncChange::Delete => {
            let Some(node) = here else {
                c.execute("DELETE FROM sync_nodes WHERE uid = ?1", [uid])?;
                return Ok(None);
            };
            let Some(published) = published else {
                return Ok(None);
            };
            if unseen(c, uid, CONTENT, record.base)?.is_some()
                || unseen(c, uid, PLACE, record.base)?.is_some()
            {
                // changed since the deleter looked: it survives, and the deleter gets it back
                return Ok(None);
            }
            c.execute("DELETE FROM sync_nodes WHERE uid = ?1", [uid])?;
            let renamed = node.parent != published.parent || node.name != published.name;
            if node.edited || renamed || !delete_if_empty(c, node.id)? {
                // in use here: publish it again as a new item
                return Ok(None);
            }
            Cache::forget_tx(c, node.id)?;
            return Ok(Some(node.id));
        }
        // never collides: `sync_apply` takes it
        SyncChange::Ack => {}
    }
    Ok(None)
}
