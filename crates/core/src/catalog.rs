//! Namespace catalog: nodes with stable ids, tombstones and transactional mutations.

use crate::db::{Db, now_ms};
use crate::error::{CoreError, Result};
use crate::path::{VPath, name_key, validate_component};
use crate::storage::RemoteRef;
use rusqlite::{Connection, OptionalExtension, Row};
use std::collections::{HashMap, HashSet};

pub type NodeId = u64;
pub const ROOT_ID: NodeId = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Dir,
    File,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub name: String,
    pub kind: NodeKind,
    pub size: u64,
    pub mtime_ms: i64,
    pub ctime_ms: i64,
    /// Published content version (0 = never uploaded).
    pub version: u64,
    /// Last access time (ms since the Unix epoch); only changes through `set_times`.
    pub atime_ms: i64,
    /// Read-only attribute: stored and reported, enforced by the adapter.
    pub readonly: bool,
}

/// One file in a read-only view backed by an existing remote object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteViewFile {
    /// Path relative to the root passed to `replace_readonly_remote_tree`.
    pub path: String,
    pub size: u64,
    pub remote: RemoteRef,
}

#[derive(Clone)]
pub struct Catalog {
    db: Db,
}

const COLS: &str = "id, parent, name, kind, size, mtime, ctime, version, atime, readonly";

fn ensure_remote_view_directory(c: &Connection, path: &VPath) -> Result<Node> {
    let Some(parent_path) = path.parent() else {
        return Err(CoreError::InvalidMove(
            "the volume root cannot be a remote view",
        ));
    };
    let name = path.name().ok_or(CoreError::InvalidMove(
        "the volume root cannot be a remote view",
    ))?;
    let parent = match resolve(c, &parent_path) {
        Ok(parent) => parent,
        Err(CoreError::NotFound) => ensure_remote_view_directory(c, &parent_path)?,
        Err(error) => return Err(error),
    };
    if parent.kind != NodeKind::Dir {
        return Err(CoreError::NotADirectory);
    }
    let node = match find(c, parent.id, name)? {
        Some(node) if node.kind == NodeKind::Dir => {
            let managed: bool = c.query_row(
                "SELECT EXISTS(SELECT 1 FROM remote_view_directories WHERE node = ?1)",
                [node.id as i64],
                |row| row.get(0),
            )?;
            if !managed {
                return Err(CoreError::AlreadyExists);
            }
            node
        }
        Some(_) => return Err(CoreError::AlreadyExists),
        None => mkdir(c, parent.id, name)?,
    };
    c.execute(
        "UPDATE nodes SET readonly = 1 WHERE id = ?1 AND readonly = 0",
        [node.id as i64],
    )?;
    c.execute(
        "INSERT OR IGNORE INTO remote_view_directories(node) VALUES (?1)",
        [node.id as i64],
    )?;
    get(c, node.id)
}

fn replace_remote_tree(
    c: &Connection,
    root: &VPath,
    directories: &[String],
    files: &[RemoteViewFile],
) -> Result<()> {
    let mut desired_dirs = HashSet::new();
    let mut dir_nodes = HashMap::new();
    let root_node = ensure_remote_view_directory(c, root)?;
    desired_dirs.insert(root_node.id);
    dir_nodes.insert(root.key(), root_node.id);

    for relative in directories {
        let relative = VPath::parse(relative)?;
        let mut path = root.clone();
        for component in relative.components() {
            path = path.join(component)?;
            let node = ensure_remote_view_directory(c, &path)?;
            desired_dirs.insert(node.id);
            dir_nodes.insert(path.key(), node.id);
        }
    }

    let mut desired_files = HashSet::new();
    let mut seen_paths = HashSet::new();
    for file in files {
        if file.size > crate::volume::MAX_FILE_SIZE {
            return Err(CoreError::TooLarge);
        }
        let relative = VPath::parse(&file.path)?;
        let Some(name) = relative.name() else {
            return Err(CoreError::InvalidName("remote file path is empty".into()));
        };
        let mut parent_path = root.clone();
        for component in &relative.components()[..relative.components().len() - 1] {
            parent_path = parent_path.join(component)?;
            let node = ensure_remote_view_directory(c, &parent_path)?;
            desired_dirs.insert(node.id);
            dir_nodes.insert(parent_path.key(), node.id);
        }
        let path = parent_path.join(name)?;
        if !seen_paths.insert(path.key()) {
            return Err(CoreError::AlreadyExists);
        }
        let parent = *dir_nodes
            .get(&parent_path.key())
            .ok_or(CoreError::NotFound)?;
        let node = match find(c, parent, name)? {
            Some(node) if node.kind == NodeKind::Dir => {
                return Err(CoreError::AlreadyExists);
            }
            Some(node) => {
                let current: Option<String> = c
                    .query_row(
                        "SELECT remote_ref FROM remote_view_files WHERE node = ?1",
                        [node.id as i64],
                        |row| row.get(0),
                    )
                    .optional()?;
                let Some(current) = current else {
                    return Err(CoreError::AlreadyExists);
                };
                if current == file.remote.0 && node.size == file.size {
                    node
                } else {
                    // Another document behind the same name is another file: open
                    // handles must fail rather than splice the two together.
                    c.execute(
                        "DELETE FROM remote_view_files WHERE node = ?1",
                        [node.id as i64],
                    )?;
                    tombstone(c, node.id)?;
                    create(c, parent, name)?
                }
            }
            None => create(c, parent, name)?,
        };
        c.execute(
            "UPDATE nodes SET size = ?1, readonly = 1
             WHERE id = ?2 AND (size <> ?1 OR readonly = 0)",
            (file.size as i64, node.id as i64),
        )?;
        c.execute(
            "INSERT OR IGNORE INTO remote_view_files(node, remote_ref) VALUES (?1, ?2)",
            (node.id as i64, &file.remote.0),
        )?;
        desired_files.insert(node.id);
    }

    let descendants = remote_view_descendants(c, root_node.id)?;
    for (id, _) in &descendants {
        let is_remote_file: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM remote_view_files WHERE node = ?1)",
            [*id as i64],
            |row| row.get(0),
        )?;
        if is_remote_file && !desired_files.contains(id) {
            c.execute(
                "DELETE FROM remote_view_files WHERE node = ?1",
                [*id as i64],
            )?;
            tombstone(c, *id)?;
        }
    }
    for (id, _) in descendants.into_iter().rev() {
        let is_remote_dir: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM remote_view_directories WHERE node = ?1)",
            [id as i64],
            |row| row.get(0),
        )?;
        if !is_remote_dir || desired_dirs.contains(&id) {
            continue;
        }
        let children: i64 = c.query_row(
            "SELECT COUNT(*) FROM nodes WHERE parent = ?1 AND deleted = 0",
            [id as i64],
            |row| row.get(0),
        )?;
        if children != 0 {
            return Err(CoreError::NotEmpty);
        }
        c.execute(
            "DELETE FROM remote_view_directories WHERE node = ?1",
            [id as i64],
        )?;
        tombstone(c, id)?;
    }
    Ok(())
}

fn remote_view_descendants(c: &Connection, root: NodeId) -> Result<Vec<(NodeId, u64)>> {
    let mut statement = c.prepare(
        "WITH RECURSIVE tree(id, depth) AS (
             SELECT id, 0 FROM nodes WHERE id = ?1 AND deleted = 0
             UNION ALL
             SELECT child.id, tree.depth + 1
             FROM nodes child JOIN tree ON child.parent = tree.id
             WHERE child.deleted = 0
         )
         SELECT id, depth FROM tree ORDER BY depth, id",
    )?;
    Ok(statement
        .query_map([root as i64], |row| {
            Ok((row.get::<_, i64>(0)? as u64, row.get::<_, u64>(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

fn row_node(r: &Row) -> rusqlite::Result<Node> {
    Ok(Node {
        id: r.get::<_, i64>(0)? as u64,
        parent: r.get::<_, Option<i64>>(1)?.map(|p| p as u64),
        name: r.get(2)?,
        kind: if r.get::<_, i64>(3)? == 0 {
            NodeKind::Dir
        } else {
            NodeKind::File
        },
        size: r.get::<_, i64>(4)? as u64,
        mtime_ms: r.get(5)?,
        ctime_ms: r.get(6)?,
        version: r.get::<_, i64>(7)? as u64,
        atime_ms: r.get(8)?,
        readonly: r.get::<_, i64>(9)? != 0,
    })
}

fn get(c: &Connection, id: NodeId) -> Result<Node> {
    c.query_row(
        &format!("SELECT {COLS} FROM nodes WHERE id = ?1 AND deleted = 0"),
        [id as i64],
        row_node,
    )
    .optional()?
    .ok_or(CoreError::NotFound)
}

fn find(c: &Connection, parent: NodeId, name: &str) -> Result<Option<Node>> {
    Ok(c.query_row(
        &format!("SELECT {COLS} FROM nodes WHERE parent = ?1 AND name_key = ?2 AND deleted = 0"),
        (parent as i64, name_key(name)),
        row_node,
    )
    .optional()?)
}

fn dir(c: &Connection, id: NodeId) -> Result<Node> {
    let n = get(c, id)?;
    if n.kind == NodeKind::Dir {
        Ok(n)
    } else {
        Err(CoreError::NotADirectory)
    }
}

fn insert(c: &Connection, parent: NodeId, name: &str, kind: NodeKind) -> Result<Node> {
    validate_component(name)?;
    dir(c, parent)?;
    if find(c, parent, name)?.is_some() {
        return Err(CoreError::AlreadyExists);
    }
    let now = now_ms();
    c.execute(
        "INSERT INTO nodes(parent, name, name_key, kind, mtime, ctime, atime) VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?5)",
        (parent as i64, name, name_key(name), kind as i64, now),
    )?;
    get(c, c.last_insert_rowid() as u64)
}

fn mkdir(c: &Connection, parent: NodeId, name: &str) -> Result<Node> {
    insert(c, parent, name, NodeKind::Dir)
}

fn create(c: &Connection, parent: NodeId, name: &str) -> Result<Node> {
    insert(c, parent, name, NodeKind::File)
}

fn resolve(c: &Connection, path: &VPath) -> Result<Node> {
    path.components()
        .iter()
        .try_fold(get(c, ROOT_ID)?, |cur, name| {
            if cur.kind != NodeKind::Dir {
                return Err(CoreError::NotADirectory);
            }
            find(c, cur.id, name)?.ok_or(CoreError::NotFound)
        })
}

fn tombstone(c: &Connection, id: NodeId) -> Result<()> {
    c.execute(
        "UPDATE nodes SET deleted = 1, deleted_at = ?2 WHERE id = ?1",
        (id as i64, now_ms()),
    )?;
    c.execute("DELETE FROM upload_jobs WHERE node = ?1", [id as i64])?;
    // Unpublished uploads of a dead node become remote garbage; live parts stay until a purge policy exists.
    c.execute(
        "UPDATE parts SET state = 'obsolete' WHERE node = ?1 AND state = 'staged'",
        [id as i64],
    )?;
    Ok(())
}

fn rename(
    c: &Connection,
    id: NodeId,
    new_parent: NodeId,
    new_name: &str,
    replace: bool,
) -> Result<(Node, Option<NodeId>)> {
    validate_component(new_name)?;
    let node = get(c, id)?;
    if id == ROOT_ID {
        return Err(CoreError::InvalidMove("the root cannot be renamed"));
    }
    let target = dir(c, new_parent)?;
    if node.kind == NodeKind::Dir {
        let mut cur = Some(target.id);
        while let Some(a) = cur {
            if a == id {
                return Err(CoreError::InvalidMove(
                    "a directory cannot move into its own subtree",
                ));
            }
            cur = get(c, a)?.parent;
        }
    }
    let mut replaced = None;
    if let Some(existing) = find(c, new_parent, new_name)?
        && existing.id != id
    {
        let both_files = existing.kind == NodeKind::File && node.kind == NodeKind::File;
        if !(replace && both_files) {
            return Err(CoreError::AlreadyExists);
        }
        if existing.readonly {
            return Err(CoreError::InvalidMove(
                "a read-only file cannot be replaced",
            ));
        }
        // Keep this check in the rename transaction: a concurrent write or upload must not
        // change source recoverability between the decision and target tombstone.
        let source_has_volatile_changes: bool = c.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM cache_entries
                WHERE node = ?1 AND dirty = 1 AND volatile = 1
            )",
            [id as i64],
            |row| row.get(0),
        )?;
        if source_has_volatile_changes {
            return Err(CoreError::InvalidMove(
                "a file with RAM-only changes cannot replace an existing file",
            ));
        }
        tombstone(c, existing.id)?;
        // saving by replacing must not lose "keep offline": the mark moves to the new node
        c.execute(
            "UPDATE OR IGNORE offline_pins SET node = ?1 WHERE node = ?2",
            (id as i64, existing.id as i64),
        )?;
        c.execute(
            "DELETE FROM offline_pins WHERE node = ?1",
            [existing.id as i64],
        )?;
        replaced = Some(existing.id);
    }
    c.execute(
        "UPDATE nodes SET parent = ?1, name = ?2, name_key = ?3 WHERE id = ?4",
        (new_parent as i64, new_name, name_key(new_name), id as i64),
    )?;
    Ok((get(c, id)?, replaced))
}

/// Whether `node` belongs to a read-only remote view. The read-only attribute alone does not
/// count; testing it first spares writable nodes the lookup.
fn in_remote_view(c: &Connection, node: &Node) -> Result<bool> {
    if !node.readonly {
        return Ok(false);
    }
    c.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM remote_view_directories WHERE node = ?1
            UNION ALL
            SELECT 1 FROM remote_view_files WHERE node = ?1
        )",
        [node.id as i64],
        |row| row.get(0),
    )
    .map_err(CoreError::from)
}

/// [`Catalog::delete_within`], inside the caller's transaction.
pub(crate) fn delete_within(c: &Connection, id: NodeId, parent: NodeId, top: NodeId) -> Result<()> {
    let mut at = get(c, id)?.parent;
    if at != Some(parent) {
        return Err(CoreError::NotFound);
    }
    while at != Some(top) {
        let Some(folder) = at else {
            return Err(CoreError::NotFound);
        };
        at = get(c, folder)?.parent;
    }
    delete(c, id)
}

pub(crate) fn delete(c: &Connection, id: NodeId) -> Result<()> {
    if id == ROOT_ID {
        return Err(CoreError::InvalidMove("the root cannot be deleted"));
    }
    let node = get(c, id)?;
    if in_remote_view(c, &node)? {
        return Err(CoreError::InvalidMove(
            "a read-only remote view cannot be changed",
        ));
    }
    if node.kind == NodeKind::Dir {
        let has_local_child: bool = c.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM nodes child
                WHERE child.parent = ?1 AND child.deleted = 0
                  AND NOT EXISTS(SELECT 1 FROM remote_view_directories d WHERE d.node = child.id)
                  AND NOT EXISTS(SELECT 1 FROM remote_view_files f WHERE f.node = child.id)
            )",
            [id as i64],
            |row| row.get(0),
        )?;
        if has_local_child {
            return Err(CoreError::NotEmpty);
        }
        for (child, _) in remote_view_descendants(c, id)?.into_iter().rev() {
            if child == id {
                continue;
            }
            let remote_file: bool = c.query_row(
                "SELECT EXISTS(SELECT 1 FROM remote_view_files WHERE node = ?1)",
                [child as i64],
                |row| row.get(0),
            )?;
            if remote_file {
                c.execute(
                    "DELETE FROM remote_view_files WHERE node = ?1",
                    [child as i64],
                )?;
                tombstone(c, child)?;
                continue;
            }
            let remote_directory: bool = c.query_row(
                "SELECT EXISTS(SELECT 1 FROM remote_view_directories WHERE node = ?1)",
                [child as i64],
                |row| row.get(0),
            )?;
            if remote_directory {
                let remaining: i64 = c.query_row(
                    "SELECT COUNT(*) FROM nodes WHERE parent = ?1 AND deleted = 0",
                    [child as i64],
                    |row| row.get(0),
                )?;
                if remaining != 0 {
                    return Err(CoreError::NotEmpty);
                }
                c.execute(
                    "DELETE FROM remote_view_directories WHERE node = ?1",
                    [child as i64],
                )?;
                tombstone(c, child)?;
            }
        }
    }
    let children: i64 = c.query_row(
        "SELECT COUNT(*) FROM nodes WHERE parent = ?1 AND deleted = 0",
        [id as i64],
        |r| r.get(0),
    )?;
    if children > 0 {
        return Err(CoreError::NotEmpty);
    }
    tombstone(c, id)
}

/// [`delete`] for a change received from another PC: a folder goes by the same rules as here.
/// `false` leaves everything as it was, because the folder holds something of this PC's.
pub(crate) fn delete_if_empty(c: &Connection, id: NodeId) -> Result<bool> {
    c.execute_batch("SAVEPOINT delete_node")?;
    match delete(c, id) {
        Ok(()) => {
            c.execute_batch("RELEASE delete_node")?;
            Ok(true)
        }
        Err(error) => {
            c.execute_batch("ROLLBACK TO delete_node; RELEASE delete_node")?;
            match error {
                CoreError::NotEmpty => Ok(false),
                error => Err(error),
            }
        }
    }
}

impl Catalog {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    /// Total size of the live files (confirmed or still pending upload), from a counter the
    /// database keeps; it never walks the nodes.
    pub fn used_bytes(&self) -> Result<u64> {
        // Explorer asks while listing and deleting: never queue behind the writer
        self.db.read(|c| {
            let bytes: i64 =
                c.query_row("SELECT bytes FROM usage WHERE id = 1", [], |r| r.get(0))?;
            Ok(bytes as u64)
        })
    }

    pub fn get(&self, id: NodeId) -> Result<Node> {
        self.db.read(|c| get(c, id))
    }

    /// Identity of a node that is the same on every PC sharing the drive (node ids are not).
    pub fn uid(&self, id: NodeId) -> Result<String> {
        self.db.with(|c| {
            c.query_row(
                "SELECT uid FROM nodes WHERE id = ?1 AND deleted = 0",
                [id as i64],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(CoreError::NotFound)
        })
    }

    pub fn by_uid(&self, uid: &str) -> Result<Node> {
        self.db.with(|c| {
            c.query_row(
                &format!("SELECT {COLS} FROM nodes WHERE uid = ?1 AND deleted = 0"),
                [uid],
                row_node,
            )
            .optional()?
            .ok_or(CoreError::NotFound)
        })
    }

    pub fn lookup(&self, parent: NodeId, name: &str) -> Result<Node> {
        self.db
            .read(|c| find(c, parent, name)?.ok_or(CoreError::NotFound))
    }

    pub fn resolve(&self, path: &VPath) -> Result<Node> {
        self.db.read(|c| resolve(c, path))
    }

    /// Parent directory node and leaf name of a non-root path.
    pub fn resolve_parent(&self, path: &VPath) -> Result<(Node, String)> {
        let (Some(parent), Some(name)) = (path.parent(), path.name()) else {
            return Err(CoreError::InvalidMove("the root has no parent"));
        };
        let parent = self
            .db
            .read(|c| resolve(c, &parent).and_then(|p| dir(c, p.id)))?;
        Ok((parent, name.to_owned()))
    }

    pub fn mkdir(&self, parent: NodeId, name: &str) -> Result<Node> {
        self.db.tx(|c| mkdir(c, parent, name))
    }

    /// [`Catalog::mkdir`] with a given [`Catalog::uid`], or `None` if a node, deleted or not,
    /// already has it.
    pub fn mkdir_with_uid(&self, parent: NodeId, name: &str, uid: &str) -> Result<Option<Node>> {
        self.db.tx(|c| {
            let held: bool = c.query_row(
                "SELECT EXISTS (SELECT 1 FROM nodes WHERE uid = ?1)",
                [uid],
                |r| r.get(0),
            )?;
            if held {
                return Ok(None);
            }
            let node = mkdir(c, parent, name)?;
            c.execute(
                "UPDATE nodes SET uid = ?2 WHERE id = ?1",
                (node.id as i64, uid),
            )?;
            // where it was made: sync tells a folder still there from one the person moved
            c.execute(
                "INSERT OR REPLACE INTO meta_text(key, value)
                 SELECT 'made:' || ?2, uid || '/' || ?3 FROM nodes WHERE id = ?1",
                (parent as i64, uid, &node.name),
            )?;
            Ok(Some(node))
        })
    }

    pub fn create(&self, parent: NodeId, name: &str) -> Result<Node> {
        self.db.tx(|c| create(c, parent, name))
    }

    /// Like [`Catalog::create`], for a file whose content is still to come: it is marked in the
    /// same transaction, so neither a sync pass nor a crash ever sees it as an empty file.
    pub(crate) fn create_incomplete(&self, parent: NodeId, name: &str) -> Result<Node> {
        self.create_marked(parent, name, 2)
    }

    /// [`Catalog::create_incomplete`] for a file an import is about to send. The import cannot
    /// go on after its process ends, so such a node is removed when the volume opens again.
    pub(crate) fn create_import_placeholder(&self, parent: NodeId, name: &str) -> Result<Node> {
        self.create_marked(parent, name, 4)
    }

    fn create_marked(&self, parent: NodeId, name: &str, content_lost: u8) -> Result<Node> {
        self.db.tx(|c| {
            let node = create(c, parent, name)?;
            c.execute(
                "UPDATE nodes SET content_lost = ?2 WHERE id = ?1",
                (node.id as i64, content_lost),
            )?;
            Ok(node)
        })
    }

    /// Placeholders of imports that never published.
    pub(crate) fn import_placeholders(&self) -> Result<Vec<NodeId>> {
        self.db.with(|c| {
            let mut query = c.prepare(
                "SELECT id FROM nodes WHERE content_lost = 4 AND version = 0 AND deleted = 0",
            )?;
            let ids = query.query_map([], |row| row.get::<_, i64>(0))?;
            Ok(ids
                .map(|id| id.map(|id| id as u64))
                .collect::<std::result::Result<_, _>>()?)
        })
    }

    /// Whether the content of `id` never arrived: it is being created or imported, or was lost.
    pub(crate) fn is_incomplete(&self, id: NodeId) -> Result<bool> {
        self.db.with(|c| {
            Ok(c.query_row(
                "SELECT EXISTS(SELECT 1 FROM nodes
                               WHERE id = ?1 AND content_lost <> 0 AND version = 0)",
                [id as i64],
                |row| row.get(0),
            )?)
        })
    }

    pub fn list(&self, dir_id: NodeId) -> Result<Vec<Node>> {
        self.db.read(|c| {
            dir(c, dir_id)?;
            let mut st = c.prepare(&format!(
                "SELECT {COLS} FROM nodes WHERE parent = ?1 AND deleted = 0 ORDER BY name_key"
            ))?;
            Ok(st
                .query_map([dir_id as i64], row_node)?
                .collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Move/rename. With `replace`, an existing *file* at the destination is tombstoned and
    /// replaced by a *file*; any other collision is `AlreadyExists`. Replacing is refused while
    /// the source has RAM-only dirty bytes, because those bytes could roll back after the target
    /// name is removed. Renaming a node onto itself with different case is always allowed.
    pub fn rename(
        &self,
        id: NodeId,
        new_parent: NodeId,
        new_name: &str,
        replace: bool,
    ) -> Result<Node> {
        Ok(self.rename_replacing(id, new_parent, new_name, replace)?.0)
    }

    /// Like [`Catalog::rename`], also returning the node that was replaced (decided inside
    /// the transaction, so it is exactly the node that got tombstoned).
    pub fn rename_replacing(
        &self,
        id: NodeId,
        new_parent: NodeId,
        new_name: &str,
        replace: bool,
    ) -> Result<(Node, Option<NodeId>)> {
        self.db.tx(|c| {
            let before = get(c, id)?;
            if replace {
                versions::keep_overwritten(c, &before, new_parent, new_name)?;
            }
            let old_path = versions::path_before_rename(c, &before, new_name)?;
            let done = rename(c, id, new_parent, new_name, replace)?;
            if let Some(old_path) = old_path {
                versions::keep_renamed(c, id, &old_path)?;
            }
            Ok(done)
        })
    }

    /// Logical delete. Non-empty directories fail with `NotEmpty`.
    pub fn delete(&self, id: NodeId) -> Result<()> {
        self.db.tx(|c| delete(c, id))
    }

    /// [`Catalog::delete`], only while `id` is still in `parent` and `parent` still in `top` (or is
    /// `top`); `NotFound` once moved away. Checked and deleted in one transaction.
    pub fn delete_within(&self, id: NodeId, parent: NodeId, top: NodeId) -> Result<()> {
        self.db.tx(|c| delete_within(c, id, parent, top))
    }

    /// Set any of the creation, modification and access times (ms since the Unix epoch);
    /// `None` leaves a time alone. Later writes still bump the modification time.
    pub fn set_times(
        &self,
        id: NodeId,
        created: Option<i64>,
        modified: Option<i64>,
        accessed: Option<i64>,
    ) -> Result<()> {
        self.db.with(|c| {
            let n = c.execute(
                "UPDATE nodes SET ctime = COALESCE(?1, ctime), mtime = COALESCE(?2, mtime),
                     atime = COALESCE(?3, atime) WHERE id = ?4 AND deleted = 0",
                (created, modified, accessed, id as i64),
            )?;
            if n == 0 {
                Err(CoreError::NotFound)
            } else {
                Ok(())
            }
        })
    }

    pub fn set_readonly(&self, id: NodeId, readonly: bool) -> Result<()> {
        self.db.with(|c| {
            let n = c.execute(
                "UPDATE nodes SET readonly = ?1 WHERE id = ?2 AND deleted = 0",
                (readonly, id as i64),
            )?;
            if n == 0 {
                Err(CoreError::NotFound)
            } else {
                Ok(())
            }
        })
    }

    pub fn remote_view_file(&self, id: NodeId) -> Result<Option<RemoteRef>> {
        self.db.read(|c| {
            Ok(c.query_row(
                "SELECT remote_ref FROM remote_view_files WHERE node = ?1",
                [id as i64],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .map(RemoteRef))
        })
    }

    /// Every existing remote document some read-only view is backed by.
    pub fn remote_view_refs(&self) -> Result<Vec<RemoteRef>> {
        self.db.with(|c| {
            let mut query = c.prepare("SELECT remote_ref FROM remote_view_files")?;
            let refs = query.query_map([], |row| row.get::<_, String>(0).map(RemoteRef))?;
            Ok(refs.collect::<std::result::Result<_, _>>()?)
        })
    }

    pub fn in_remote_view(&self, node: &Node) -> Result<bool> {
        self.db.read(|c| in_remote_view(c, node))
    }

    /// Reconcile a subtree backed by existing remote documents. Stale local entries are
    /// tombstoned without calling remote delete; every directory and file stays read-only.
    pub fn replace_readonly_remote_tree(
        &self,
        root: &str,
        directories: &[String],
        files: &[RemoteViewFile],
    ) -> Result<()> {
        let root = VPath::parse(root)?;
        if root.is_root() {
            return Err(CoreError::InvalidMove(
                "a remote view cannot replace the volume root",
            ));
        }
        self.db
            .tx(|c| replace_remote_tree(c, &root, directories, files))
    }

    /// [`Self::replace_readonly_remote_tree`] for the view `child` of a top-level folder known by
    /// node. The folder's name is read in the same transaction, so a rename or removal meanwhile
    /// cannot bring the old folder back. Returns that name.
    pub fn replace_readonly_remote_view(
        &self,
        folder: NodeId,
        child: &str,
        directories: &[String],
        files: &[RemoteViewFile],
    ) -> Result<String> {
        self.db.tx(|c| {
            let node = get(c, folder)?;
            if node.parent != Some(ROOT_ID) || node.kind != NodeKind::Dir {
                return Err(CoreError::NotFound);
            }
            let root = VPath::parse(&format!("/{}/{child}", node.name))?;
            replace_remote_tree(c, &root, directories, files)?;
            Ok(node.name)
        })
    }

    /// Remove one read-only remote subtree while retaining all remote messages.
    pub fn remove_readonly_remote_tree(&self, root: &str) -> Result<()> {
        let root = VPath::parse(root)?;
        self.remove_remote_view(self.db.with(|c| resolve(c, &root)))
    }

    /// Like [`Catalog::remove_readonly_remote_tree`], for the subtree called `name` under
    /// `parent`, wherever that folder is now.
    pub fn remove_readonly_remote_child(&self, parent: NodeId, name: &str) -> Result<()> {
        self.remove_remote_view(self.lookup(parent, name))
    }

    fn remove_remote_view(&self, root: Result<Node>) -> Result<()> {
        let root_node = match root {
            Ok(node) => node,
            Err(CoreError::NotFound | CoreError::NotADirectory) => return Ok(()),
            Err(error) => return Err(error),
        };
        self.db.tx(|c| {
            let managed: bool = c.query_row(
                "SELECT EXISTS(SELECT 1 FROM remote_view_directories WHERE node = ?1)",
                [root_node.id as i64],
                |row| row.get(0),
            )?;
            if !managed {
                return Ok(()); // the person's own folder or file: nothing of ours is there
            }
            let descendants = remote_view_descendants(c, root_node.id)?;
            for (id, _) in &descendants {
                let is_remote_file: bool = c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM remote_view_files WHERE node = ?1)",
                    [*id as i64],
                    |row| row.get(0),
                )?;
                if is_remote_file {
                    c.execute(
                        "DELETE FROM remote_view_files WHERE node = ?1",
                        [*id as i64],
                    )?;
                    tombstone(c, *id)?;
                }
            }
            for (id, _) in descendants.into_iter().rev() {
                let is_remote_dir: bool = c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM remote_view_directories WHERE node = ?1)",
                    [id as i64],
                    |row| row.get(0),
                )?;
                if !is_remote_dir {
                    continue;
                }
                let children: i64 = c.query_row(
                    "SELECT COUNT(*) FROM nodes WHERE parent = ?1 AND deleted = 0",
                    [id as i64],
                    |row| row.get(0),
                )?;
                if children != 0 {
                    return Err(CoreError::NotEmpty);
                }
                c.execute(
                    "DELETE FROM remote_view_directories WHERE node = ?1",
                    [id as i64],
                )?;
                tombstone(c, id)?;
            }
            Ok(())
        })
    }

    pub fn set_size(&self, id: NodeId, size: u64) -> Result<()> {
        self.db.with(|c| set_size_tx(c, id, size))
    }
}

/// [`Catalog::set_size`] inside a caller's transaction.
pub(crate) fn set_size_tx(c: &Connection, id: NodeId, size: u64) -> Result<()> {
    let n = c.execute(
        "UPDATE nodes SET size = ?1, mtime = ?2 WHERE id = ?3 AND deleted = 0",
        (size as i64, now_ms(), id as i64),
    )?;
    if n == 0 {
        Err(CoreError::NotFound)
    } else {
        Ok(())
    }
}

mod trash;
pub use trash::TRASH_DIR;
pub(crate) use trash::{holds_trash, in_trash, is_trash_uid, restore};
mod versions;
pub(crate) use versions::INDEXES as VERSION_INDEXES;
pub use versions::{VERSIONS_DIR, VersionEntry, VersionRules};
pub(crate) use versions::{keep_replaced, restore_version, roots as version_roots, version_target};

#[cfg(test)]
mod tests;
