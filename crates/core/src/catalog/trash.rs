//! The trash is an ordinary folder, `/.Trash`, that mirrors the path a file was deleted from: a
//! delete is a move, so nothing is uploaded again, pending data stays queued and the move reaches
//! the other PCs like any other.

use super::*;
use crate::path::MAX_COMPONENT_UTF16;

pub const TRASH_DIR: &str = ".Trash";
const DAY_MS: i64 = 24 * 3600 * 1000;

fn days(c: &Connection) -> Result<i64> {
    Ok(
        c.query_row("SELECT value FROM meta WHERE key = 'trash_days'", [], |r| {
            r.get(0)
        })
        .optional()?
        .unwrap_or(0),
    )
}

/// Names from below the root down to `id`.
pub(super) fn names(c: &Connection, id: NodeId) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut node = get(c, id)?;
    let trashed = in_trash(c, id)?;
    while let Some(parent) = node.parent {
        let folder = trashed && node.id != id;
        out.push(if folder {
            unnumbered(c, node.id, node.name)?
        } else {
            node.name
        });
        node = get(c, parent)?;
    }
    out.reverse();
    Ok(out)
}

/// A folder of the trash is numbered when a file holds its name; its uid keeps the name it
/// mirrors.
fn unnumbered(c: &Connection, id: NodeId, name: String) -> Result<String> {
    let uid: Option<String> =
        c.query_row("SELECT uid FROM nodes WHERE id = ?1", [id as i64], |r| {
            r.get(0)
        })?;
    let mirrored = uid
        .as_deref()
        .and_then(|uid| uid.strip_prefix("trash:")?.rsplit('/').next());
    Ok(match name.rsplit_once(" (") {
        Some((stem, _)) if mirrored == Some(name_key(stem).as_str()) => stem.to_owned(),
        _ => name,
    })
}

/// What every PC calls the trash folder of the root, in [`folders`].
fn root_uid() -> String {
    format!("trash:/{}", name_key(TRASH_DIR))
}

/// The folders of the root that are the trash: the one a delete moves into, numbered when a file
/// holds the name, and one made as such before that file went away.
fn trash_roots(c: &Connection) -> Result<Vec<NodeId>> {
    let mut roots = Vec::new();
    let mut n = 0;
    while let Some(node) = find(c, ROOT_ID, &numbered(TRASH_DIR, n, true))? {
        if node.kind == NodeKind::Dir {
            roots.push(node.id);
            break;
        }
        n += 1;
    }
    let marked = c
        .query_row(
            "SELECT id FROM nodes WHERE uid = ?1 AND parent = ?2 AND deleted = 0",
            (root_uid(), ROOT_ID as i64),
            |r| r.get::<_, i64>(0),
        )
        .optional()?;
    if let Some(id) = marked.map(|id| id as u64)
        && !roots.contains(&id)
    {
        roots.push(id);
    }
    Ok(roots)
}

/// Whether `id` is somewhere inside the trash.
pub(crate) fn in_trash(c: &Connection, mut id: NodeId) -> Result<bool> {
    let roots = trash_roots(c)?;
    while let Some(parent) = get(c, id)?.parent {
        if roots.contains(&parent) {
            return Ok(true);
        }
        id = parent;
    }
    Ok(false)
}

/// Whether what is put in folder `id` goes into the trash. The place decides, not the uid: a trash
/// folder made again after the trash was emptied has an ordinary one.
pub(crate) fn holds_trash(c: &Connection, id: NodeId) -> Result<bool> {
    Ok(trash_roots(c)?.contains(&id) || in_trash(c, id)?)
}

/// `name` itself for 0, else `stem (n).ext`, cut to fit the longest name.
fn numbered(name: &str, n: u32, dir: bool) -> String {
    if n == 0 {
        return name.to_owned();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(dot) if !dir && dot > 0 => name.split_at(dot),
        _ => (name, ""),
    };
    let tail = format!(" ({n}){ext}");
    let mut stem = stem.to_owned();
    while stem.encode_utf16().count() + tail.encode_utf16().count() > MAX_COMPONENT_UTF16
        && stem.pop().is_some()
    {}
    stem + &tail
}

pub(super) fn free_name(c: &Connection, parent: NodeId, name: &str) -> Result<String> {
    let mut n = 0;
    loop {
        let candidate = numbered(name, n, false);
        if find(c, parent, &candidate)?.is_none() {
            return Ok(candidate);
        }
        n += 1;
    }
}

/// The folder `path` below the root, made as needed; a file in the way is stepped around. Trash
/// folders get a uid that every PC derives alike, so sync sees one folder.
pub(super) fn folders(c: &Connection, path: &[String]) -> Result<NodeId> {
    let mut at = ROOT_ID;
    let mut key = String::new();
    for name in path {
        key.push('/');
        key.push_str(&name_key(name));
        let mut n = 0;
        at = loop {
            let candidate = numbered(name, n, true);
            match find(c, at, &candidate)? {
                Some(node) if node.kind == NodeKind::Dir => break node.id,
                Some(_) => n += 1,
                None => {
                    let made = mkdir(c, at, &candidate)?.id;
                    if in_trash(c, made)? || format!("trash:{key}") == root_uid() {
                        c.execute(
                            "UPDATE nodes SET uid = ?2 WHERE id = ?1
                             AND NOT EXISTS (SELECT 1 FROM nodes WHERE uid = ?2)",
                            (made as i64, format!("trash:{key}")),
                        )?;
                    }
                    break made;
                }
            }
        };
    }
    Ok(at)
}

fn move_to(c: &Connection, id: NodeId, folder: NodeId, stamp: i64) -> Result<Node> {
    let name = free_name(c, folder, &get(c, id)?.name)?;
    let (node, _) = rename(c, id, folder, &name, false)?;
    c.execute(
        "UPDATE nodes SET trashed_at = ?2 WHERE id = ?1",
        (id as i64, stamp),
    )?;
    Ok(node)
}

/// Every live node inside the trash, parents before children.
fn contents(c: &Connection) -> Result<Vec<Node>> {
    let mut out = Vec::new();
    for root in trash_roots(c)? {
        // the walk is of any live subtree
        for (id, _) in remote_view_descendants(c, root)? {
            if id != root {
                out.push(get(c, id)?);
            }
        }
    }
    Ok(out)
}

/// Put the trashed file `id` back where it was.
pub(crate) fn restore(c: &Connection, id: NodeId) -> Result<Node> {
    if !in_trash(c, id)? || get(c, id)?.kind != NodeKind::File {
        return Err(CoreError::NotFound);
    }
    let path = names(c, id)?;
    let folder = folders(c, &path[1..path.len() - 1])?;
    let node = move_to(c, id, folder, 0)?;
    prune(c)?;
    Ok(node)
}

/// Whether `uid` is one every PC gives a folder of the trash.
pub(crate) fn is_trash_uid(uid: &str) -> bool {
    uid.starts_with("trash:")
}

/// Drop the folders of the trash that hold nothing any more.
fn prune(c: &Connection) -> Result<()> {
    for node in contents(c)?.into_iter().rev() {
        if node.kind == NodeKind::Dir {
            let used: bool = c.query_row(
                "SELECT EXISTS (SELECT 1 FROM nodes WHERE parent = ?1 AND deleted = 0)",
                [node.id as i64],
                |r| r.get(0),
            )?;
            if !used {
                tombstone(c, node.id)?;
            }
        }
    }
    Ok(())
}

impl Catalog {
    pub fn set_trash_days(&self, value: u32) -> Result<()> {
        self.db.with(|c| {
            c.execute(
                "INSERT OR REPLACE INTO meta(key, value) VALUES ('trash_days', ?1)",
                [value],
            )?;
            Ok(())
        })
    }

    pub(crate) fn is_trash_root(&self, id: NodeId) -> Result<bool> {
        self.db.with(|c| Ok(trash_roots(c)?.contains(&id)))
    }

    pub fn default_trash_days(&self, value: u32) -> Result<()> {
        self.db.with(|c| {
            c.execute(
                "INSERT OR IGNORE INTO meta(key, value) VALUES ('trash_days', ?1)",
                [value],
            )?;
            Ok(())
        })
    }

    /// Move the file `id` to the trash instead of deleting it. `false`: delete it as usual (the
    /// trash is off, it is already there, or there is nothing to keep). `within` is the check of
    /// [`Catalog::delete_within`]. Inside the caller's transaction, so that a delete is one commit.
    pub(crate) fn trash_tx(
        c: &Connection,
        id: NodeId,
        within: Option<(NodeId, NodeId)>,
    ) -> Result<bool> {
        let node = get(c, id)?;
        if node.kind == NodeKind::File {
            // a version is deleted for good
            if versions::is_version(c, &node)? {
                return Ok(false);
            }
            // gone for good from the bin, with its history
            if in_trash(c, id)? {
                versions::file_gone(c, &node)?;
                return Ok(false);
            }
        }
        // never published and empty or still arriving (a cancelled copy): nothing to keep
        let nothing: bool = c.query_row(
            "SELECT version = 0 AND (size = 0 OR content_lost <> 0) FROM nodes WHERE id = ?1",
            [id as i64],
            |r| r.get(0),
        )?;
        if days(c)? == 0 || node.kind == NodeKind::Dir || nothing {
            return Ok(false);
        }
        if let Some((parent, top)) = within {
            let mut at = node.parent;
            if at != Some(parent) {
                return Err(CoreError::NotFound);
            }
            while at != Some(top) {
                let Some(folder) = at else {
                    return Err(CoreError::NotFound);
                };
                at = get(c, folder)?.parent;
            }
        }
        let mut path = names(c, id)?;
        path.pop();
        path.insert(0, TRASH_DIR.to_owned());
        let folder = folders(c, &path)?;
        move_to(c, id, folder, now_ms())?;
        Ok(true)
    }

    /// The files in the trash: node, the path it was deleted from, and when.
    pub(crate) fn trashed(&self) -> Result<Vec<(Node, String, i64)>> {
        self.db.tx(|c| {
            let mut out = Vec::new();
            for node in contents(c)? {
                if node.kind != NodeKind::File {
                    continue;
                }
                let at: i64 = c.query_row(
                    "SELECT trashed_at FROM nodes WHERE id = ?1",
                    [node.id as i64],
                    |r| r.get(0),
                )?;
                let path = format!("/{}", names(c, node.id)?[1..].join("/"));
                out.push((node, path, at));
            }
            Ok(out)
        })
    }

    pub(crate) fn restore(&self, id: NodeId) -> Result<Node> {
        self.db.tx(|c| restore(c, id))
    }

    pub(crate) fn prune_trash(&self) -> Result<()> {
        self.db.tx(prune)
    }

    /// Forget the stamp of the files moved out of the trash, and return those the recycle bin
    /// moved there longer than the retention ago. Anything else in the folder, such as one the
    /// person already had, is theirs and never expires; nor does a file still to be uploaded.
    pub(crate) fn expired_trash(&self, now: i64) -> Result<Vec<NodeId>> {
        self.db.tx(|c| {
            let days = days(c)?;
            let files: Vec<NodeId> = contents(c)?
                .into_iter()
                .filter(|n| n.kind == NodeKind::File)
                .map(|n| n.id)
                .collect();
            let inside: HashSet<NodeId> = files.iter().copied().collect();
            let stamped: Vec<i64> = c
                .prepare("SELECT id FROM nodes WHERE trashed_at <> 0 AND deleted = 0")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            for id in stamped {
                if !inside.contains(&(id as u64)) {
                    c.execute("UPDATE nodes SET trashed_at = 0 WHERE id = ?1", [id])?;
                }
            }
            // Sync carries the move but not the stamp: a file another PC put in a folder the
            // recycle bin made starts its retention when this PC first sees it.
            for id in &files {
                c.execute(
                    "UPDATE nodes SET trashed_at = ?2 WHERE id = ?1 AND trashed_at = 0
                     AND parent IN (SELECT id FROM nodes WHERE uid LIKE 'trash:%')",
                    (*id as i64, now),
                )?;
            }
            let mut expired = Vec::new();
            for id in files {
                let old: bool = c.query_row(
                    "SELECT trashed_at <> 0 AND trashed_at <= ?2
                        AND NOT EXISTS (SELECT 1 FROM cache_entries WHERE node = ?1 AND dirty = 1)
                     FROM nodes WHERE id = ?1",
                    (id as i64, now - days * DAY_MS),
                    |r| r.get(0),
                )?;
                if days > 0 && old {
                    expired.push(id);
                }
            }
            Ok(expired)
        })
    }
}
