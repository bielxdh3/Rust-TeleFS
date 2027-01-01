//! Earlier versions of files (docs/rust/VERSIONS.md): ordinary files in `/.Versions` whose part
//! rows are copies of the replaced ones, so whatever counts the references to a remote message,
//! here or in an older release, counts them too.

use super::trash::{folders, free_name, names};
use super::*;
use crate::cache::Cache;
use crate::db::next_retention_timestamp_tx;
use crate::path::MAX_COMPONENT_UTF16;
use std::collections::BTreeSet;

pub const VERSIONS_DIR: &str = ".Versions";
/// What every PC calls the folder, so sync sees one.
const ROOT_UID: &str = "versions:/.versions";
const DAY_MS: i64 = 24 * 3600 * 1000;
const MINUTE_MS: i64 = 60 * 1000;

// A version's uid is `version:<16 hex tag>:<path key>:<path>:<uid of the file>`; names cannot hold a
// colon. These read it in SQL, so that an index answers without going through every version. Only
// built-in functions: an older release keeps the indexes up to date too.
macro_rules! a_version {
    () => {
        "deleted = 0 AND uid >= 'version:' AND uid < 'version;'"
    };
}
macro_rules! key {
    () => {
        "substr(uid, 26, instr(substr(uid, 26), ':') - 1)"
    };
}
// the path key has as many characters as the path (`name_key` maps one to one)
macro_rules! owner {
    () => {
        "substr(uid, 28 + 2 * (instr(substr(uid, 26), ':') - 1))"
    };
}
pub(crate) const INDEXES: &str = concat!(
    "CREATE INDEX IF NOT EXISTS nodes_version_key ON nodes(",
    key!(),
    ") WHERE ",
    a_version!(),
    "; CREATE INDEX IF NOT EXISTS nodes_version_owner ON nodes(",
    owner!(),
    ") WHERE ",
    a_version!(),
    "; CREATE INDEX IF NOT EXISTS nodes_version_age ON nodes(mtime, id, parent, size) WHERE ",
    a_version!(),
    "; CREATE INDEX IF NOT EXISTS nodes_version_size ON nodes(size, mtime, id, parent) WHERE ",
    a_version!(),
    ";",
    // What was written since the last periodic pass, which is all that can have put versions over
    // a count or size limit since. 0: anything may have. Kept by triggers, so that an older
    // release's writes count too; noted only once the rules were saved. No `OR IGNORE`: a trigger
    // takes the conflict clause of the statement that fired it. Every node gets a uid by an update,
    // so another uid only matters where versions are left under the old one.
    "CREATE TABLE IF NOT EXISTS versions_due(node INTEGER PRIMARY KEY);
     INSERT INTO versions_due SELECT 0 WHERE NOT EXISTS
         (SELECT 1 FROM sqlite_master WHERE type = 'trigger' AND name = 'versions_due_new')
         AND NOT EXISTS (SELECT 1 FROM versions_due WHERE node = 0);
     CREATE TRIGGER IF NOT EXISTS versions_due_new AFTER INSERT ON nodes
     WHEN EXISTS (SELECT 1 FROM meta_text WHERE key = 'versions') BEGIN
         INSERT INTO versions_due SELECT NEW.id
             WHERE NOT EXISTS (SELECT 1 FROM versions_due WHERE node = NEW.id);
     END;
     CREATE TRIGGER IF NOT EXISTS versions_due_node
     AFTER UPDATE OF parent, name_key, deleted, uid, size ON nodes
     WHEN (OLD.parent IS NOT NEW.parent OR OLD.name_key <> NEW.name_key
             OR OLD.deleted <> NEW.deleted OR OLD.uid <> NEW.uid
             OR (OLD.size <> NEW.size AND NEW.uid >= 'version:' AND NEW.uid < 'version;'))
         AND EXISTS (SELECT 1 FROM meta_text WHERE key = 'versions') BEGIN
         -- a folder takes the paths of what is in it along
         INSERT INTO versions_due SELECT n FROM (SELECT CASE
                 WHEN NEW.kind = 0 AND (OLD.parent IS NOT NEW.parent
                     OR OLD.name_key <> NEW.name_key OR OLD.deleted <> NEW.deleted) THEN 0
                 WHEN OLD.uid <> NEW.uid AND EXISTS (SELECT 1 FROM nodes WHERE ",
    a_version!(),
    " AND ",
    owner!(),
    " = OLD.uid) THEN 0
                 ELSE NEW.id END AS n)
             WHERE NOT EXISTS (SELECT 1 FROM versions_due WHERE node = n);
     END;
     CREATE TRIGGER IF NOT EXISTS versions_due_rules_new AFTER INSERT ON meta_text
     WHEN NEW.key = 'versions' BEGIN
         INSERT INTO versions_due SELECT 0
             WHERE NOT EXISTS (SELECT 1 FROM versions_due WHERE node = 0);
     END;
     CREATE TRIGGER IF NOT EXISTS versions_due_rules AFTER UPDATE ON meta_text
     WHEN NEW.key = 'versions' BEGIN
         INSERT INTO versions_due SELECT 0
             WHERE NOT EXISTS (SELECT 1 FROM versions_due WHERE node = 0);
     END;"
);
const BY_SIZE: &str = "nodes INDEXED BY nodes_version_size";
const BY_KEY: &str = "nodes INDEXED BY nodes_version_key";
const BY_OWNER: &str = "nodes INDEXED BY nodes_version_owner";
const BY_AGE: &str = "nodes INDEXED BY nodes_version_age";

/// When to keep the content a change replaces, and for how long.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionRules {
    pub on: bool,
    /// Versions kept for one file (0: no limit).
    pub per_file: u32,
    /// A change this soon after the last version makes none.
    pub minutes_apart: u32,
    /// How long a version is kept (0: no limit).
    pub days: u32,
    /// All versions together (`None`: no limit).
    pub max_bytes: Option<u64>,
    /// Only files inside these folders; empty: the whole drive.
    pub folders: Vec<NodeId>,
    /// Extensions left out, lower case and without the dot.
    pub ignored: BTreeSet<String>,
    /// A new name also makes a version.
    pub count_renames: bool,
}

impl Default for VersionRules {
    fn default() -> Self {
        Self {
            on: false,
            per_file: 20,
            minutes_apart: 5,
            days: 30,
            max_bytes: None,
            folders: Vec::new(),
            ignored: ["log", "tmp", "temp"].map(String::from).into(),
            count_renames: false,
        }
    }
}

/// An earlier content of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionEntry {
    pub id: NodeId,
    /// The file's name and path when it had this content.
    pub name: String,
    pub path: String,
    pub size: u64,
    /// When it was kept, in ms since the Unix epoch.
    pub saved_ms: i64,
    /// Bytes more or fewer than the version before it; `None` for the first.
    pub change: Option<i64>,
}

/// A version as the catalog holds it.
struct Found {
    id: NodeId,
    path: String,
    /// Uid of the file it was made from.
    owner: String,
    size: u64,
    made: i64,
}

/// What tells whether two contents are the same.
struct Piece {
    offset: i64,
    len: i64,
    remote: String,
    ref_offset: i64,
    hash: Option<Vec<u8>>,
}

// ---------- rules ----------

fn text(c: &Connection, key: &str) -> Result<Option<String>> {
    Ok(
        c.query_row("SELECT value FROM meta_text WHERE key = ?1", [key], |r| {
            r.get(0)
        })
        .optional()?,
    )
}

fn set_text(c: &Connection, key: &str, value: &str) -> Result<()> {
    c.execute(
        "INSERT INTO meta_text(key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = ?2",
        (key, value),
    )?;
    Ok(())
}

fn number<T: std::str::FromStr>(field: &str) -> Result<T> {
    field
        .parse()
        .map_err(|_| CoreError::Integrity("invalid version settings".into()))
}

/// The saved rules, without their folders, and the uids of those. `None`: never saved.
fn load(c: &Connection) -> Result<Option<(VersionRules, Vec<String>)>> {
    let Some(line) = text(c, "versions")? else {
        return Ok(None);
    };
    let fields: Vec<&str> = line.split(' ').collect();
    // a later release may add fields
    let [
        on,
        per_file,
        minutes_apart,
        days,
        max_bytes,
        count_renames,
        ..,
    ] = fields[..]
    else {
        return Err(CoreError::Integrity("invalid version settings".into()));
    };
    let lines = |key: &str| -> Result<Vec<String>> {
        Ok(text(c, key)?
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect())
    };
    let rules = VersionRules {
        on: on == "1",
        per_file: number(per_file)?,
        minutes_apart: number(minutes_apart)?,
        days: number(days)?,
        max_bytes: match max_bytes {
            "-" => None,
            bytes => Some(number(bytes)?),
        },
        folders: Vec::new(),
        ignored: lines("versions_ignored")?.into_iter().collect(),
        count_renames: count_renames == "1",
    };
    Ok(Some((rules, lines("versions_folders")?)))
}

fn enabled(c: &Connection) -> Result<Option<(VersionRules, Vec<String>)>> {
    Ok(load(c)?.filter(|(rules, _)| rules.on))
}

fn save(c: &Connection, rules: &VersionRules) -> Result<()> {
    let line = format!(
        "{} {} {} {} {} {}",
        u8::from(rules.on),
        rules.per_file,
        rules.minutes_apart,
        rules.days,
        rules
            .max_bytes
            .map_or("-".to_owned(), |bytes| bytes.to_string()),
        u8::from(rules.count_renames),
    );
    let folders = rules
        .folders
        .iter()
        .map(|&id| uid(c, id))
        .collect::<Result<Vec<_>>>()?;
    let ignored: BTreeSet<String> = rules
        .ignored
        .iter()
        .map(|e| e.trim_start_matches('.').to_lowercase())
        .filter(|e| !e.is_empty() && !e.contains('\n'))
        .collect();
    set_text(c, "versions", &line)?;
    set_text(c, "versions_folders", &folders.join("\n"))?;
    set_text(
        c,
        "versions_ignored",
        &ignored.into_iter().collect::<Vec<_>>().join("\n"),
    )
}

// ---------- where they are ----------

fn uid(c: &Connection, id: NodeId) -> Result<String> {
    c.query_row(
        "SELECT uid FROM nodes WHERE id = ?1 AND deleted = 0",
        [id as i64],
        |r| r.get(0),
    )
    .optional()?
    .ok_or(CoreError::NotFound)
}

fn live_by_uid(c: &Connection, uid: &str) -> Result<Option<NodeId>> {
    Ok(c.query_row(
        "SELECT id FROM nodes WHERE uid = ?1 AND uid <> '' AND deleted = 0",
        [uid],
        |r| r.get::<_, i64>(0),
    )
    .optional()?
    .map(|id| id as u64))
}

/// The folders of the root that hold versions. Each has a uid of ours, which a folder the person
/// made never has, and only counts under its name, numbered or not.
pub(crate) fn roots(c: &Connection) -> Result<Vec<NodeId>> {
    let prefix = name_key(VERSIONS_DIR);
    let numbered = format!("{prefix} (");
    let mut st = c.prepare(
        "SELECT id, name_key FROM nodes INDEXED BY nodes_uid
         WHERE uid <> '' AND uid >= 'versions:' AND uid < 'versions;'
           AND parent = ?1 AND kind = 0 AND deleted = 0
         ORDER BY uid <> ?2, id",
    )?;
    let found = st
        .query_map((ROOT_ID as i64, ROOT_UID), |r| {
            Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(found
        .into_iter()
        .filter(|(_, key)| *key == prefix || key.starts_with(&numbered))
        .map(|(id, _)| id)
        .collect())
}

/// A node is a version only while it sits in the folder: one moved out is an ordinary file.
pub(crate) fn is_version(c: &Connection, node: &Node) -> Result<bool> {
    Ok(node.kind == NodeKind::File
        && node.parent.is_some_and(|p| p != ROOT_ID)
        && uid(c, node.id)?.starts_with("version:")
        && roots(c)?.iter().any(|&root| Some(root) == node.parent))
}

/// Whether `node` is anywhere inside a versions folder, a version or not.
fn inside_versions(c: &Connection, node: &Node) -> Result<bool> {
    let roots = roots(c)?;
    let mut at = node.parent;
    while let Some(id) = at {
        if roots.contains(&id) {
            return Ok(true);
        }
        at = get(c, id)?.parent;
    }
    Ok(false)
}

fn query(from: &str, condition: &str) -> String {
    format!(
        "SELECT id, parent, uid, size, mtime FROM {from} WHERE {} AND {condition}",
        a_version!()
    )
}

/// One row of [`query`]; `None` when it is not a version.
fn read_row(r: &rusqlite::Row, roots: &[NodeId]) -> rusqlite::Result<Option<Found>> {
    let id = r.get::<_, i64>(0)? as u64;
    let parent = r.get::<_, i64>(1)? as u64;
    let uid = r.get::<_, String>(2)?;
    let size = r.get::<_, i64>(3)? as u64;
    let made = r.get::<_, i64>(4)?;
    #[cfg(test)]
    tests::READ.set(tests::READ.get() + 1);
    let mut fields = uid.splitn(5, ':').skip(3);
    Ok(match (fields.next(), fields.next()) {
        (Some(path), Some(owner)) if roots.contains(&parent) => Some(Found {
            id,
            path: path.to_owned(),
            owner: owner.to_owned(),
            size,
            made,
        }),
        _ => None,
    })
}

/// The versions that match `condition`, newest first.
fn select(
    c: &Connection,
    from: &str,
    condition: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<Found>> {
    let roots = roots(c)?;
    let mut out = Vec::new();
    if roots.is_empty() {
        return Ok(out);
    }
    let mut st = c.prepare(&query(from, condition))?;
    for row in st.query_map(params, |r| read_row(r, &roots))? {
        out.extend(row?);
    }
    out.sort_by_key(|v| std::cmp::Reverse((v.made, v.id)));
    Ok(out)
}

/// Every version, newest first.
fn all(c: &Connection) -> Result<Vec<Found>> {
    select(c, BY_AGE, "1", [])
}

/// The versions made from the file with this uid.
fn owned_by(c: &Connection, uid: &str) -> Result<Vec<Found>> {
    select(c, BY_OWNER, concat!(owner!(), " = ?1"), [uid])
}

/// The versions of what had `path`, whatever its case.
fn at_path(c: &Connection, path: &str) -> Result<Vec<Found>> {
    select(c, BY_KEY, concat!(key!(), " = ?1"), [name_key(path)])
}

fn found(c: &Connection, id: NodeId) -> Result<Found> {
    select(c, "nodes", "id = ?1", [id as i64])?
        .pop()
        .ok_or(CoreError::NotFound)
}

/// The file a version belongs to: the one it was made from, while that is outside the recycle
/// bin, else the one that now has its path.
fn file_of(c: &Connection, version: &Found) -> Result<Option<NodeId>> {
    if let Some(id) = live_by_uid(c, &version.owner)? {
        let node = get(c, id)?;
        if node.kind == NodeKind::File && !trash::in_trash(c, id)? && !is_version(c, &node)? {
            return Ok(Some(id));
        }
    }
    match VPath::parse(&version.path).and_then(|path| resolve(c, &path)) {
        Ok(node) => Ok((node.kind == NodeKind::File).then_some(node.id)),
        Err(CoreError::NotFound | CoreError::NotADirectory) => Ok(None),
        Err(e) => Err(e),
    }
}

/// The newest version of `file` dated `until` or before.
fn newest_of(c: &Connection, file: NodeId, until: i64) -> Result<Option<Found>> {
    let mine = owned_by(c, &uid(c, file)?)?
        .into_iter()
        .find(|v| v.made <= until);
    let mut named = None;
    for version in at_path(c, &path_of(c, file)?)? {
        if version.made <= until && file_of(c, &version)? == Some(file) {
            named = Some(version);
            break;
        }
    }
    Ok(mine.into_iter().chain(named).max_by_key(|v| (v.made, v.id)))
}

/// The versions of the file `file`, newest first.
fn versions_of(c: &Connection, file: NodeId) -> Result<Vec<Found>> {
    match get(c, file) {
        Ok(_) => {}
        Err(CoreError::NotFound) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    }
    let mut candidates = owned_by(c, &uid(c, file)?)?;
    candidates.extend(at_path(c, &path_of(c, file)?)?);
    candidates.sort_by_key(|v| std::cmp::Reverse((v.made, v.id)));
    candidates.dedup_by_key(|v| v.id);
    let mut seen = HashMap::new();
    let mut out = Vec::new();
    for version in candidates {
        if group(c, &version, &mut seen)? == file.to_string() {
            out.push(version);
        }
    }
    Ok(out)
}

/// The path of `id` below the root; for a file in the recycle bin, where it was.
fn path_of(c: &Connection, id: NodeId) -> Result<String> {
    let mut names = names(c, id)?;
    if !names.is_empty() && trash::in_trash(c, id)? {
        names.remove(0);
    }
    Ok(format!("/{}", names.join("/")))
}

// ---------- content ----------

fn pieces(c: &Connection, id: NodeId, version: u64, state: &str) -> Result<Vec<Piece>> {
    let mut st = c.prepare(
        "SELECT offset, len, remote_ref, ref_offset,
                COALESCE(content_hash, CASE WHEN overhead = 0 THEN hash END)
         FROM parts WHERE node = ?1 AND version = ?2 AND state = ?3 ORDER BY idx",
    )?;
    let rows = st.query_map((id as i64, version as i64, state), |r| {
        Ok(Piece {
            offset: r.get(0)?,
            len: r.get(1)?,
            remote: r.get(2)?,
            ref_offset: r.get(3)?,
            hash: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn content_of(c: &Connection, id: NodeId) -> Result<Vec<Piece>> {
    pieces(c, id, get(c, id)?.version, "live")
}

// shortcut: the same bytes cut into other part sizes count as different
fn same(a: &[Piece], b: &[Piece]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            (x.offset, x.len) == (y.offset, y.len)
                && ((&x.remote, x.ref_offset) == (&y.remote, y.ref_offset)
                    || (x.hash.is_some() && x.hash == y.hash))
        })
}

/// Give `to` its own rows for the published parts of `from`: the same messages, read under the
/// identity they were sealed with.
fn copy_parts(c: &Connection, from: &Node, to: NodeId, version: u64) -> Result<()> {
    c.execute(
        "INSERT INTO parts(node, version, idx, offset, len, hash, remote_ref, state, block_size,
                           block_hashes, overhead, content_hash, seal_node, seal_version, ref_offset)
         SELECT ?3, ?4, idx, offset, len, hash, remote_ref, 'live', block_size, block_hashes,
                overhead, content_hash,
                CASE WHEN seal_node < 0 THEN node ELSE seal_node END,
                CASE WHEN seal_version < 0 THEN version ELSE seal_version END, ref_offset
         FROM parts WHERE node = ?1 AND version = ?2 AND state = 'live'",
        (from.id as i64, from.version as i64, to as i64, version as i64),
    )?;
    Ok(())
}

/// `stem [tag].ext`, cut to fit the longest name. The tag keeps two PCs from colliding.
fn version_name(name: &str, tag: &str) -> String {
    let (stem, ext) = match name.rfind('.') {
        // an extension too long to keep beside the tag is cut with the rest
        Some(dot) if dot > 0 && name.len() - dot < 200 => name.split_at(dot),
        _ => (name, ""),
    };
    let tail = format!(" [{tag}]{ext}");
    let mut stem = stem.to_owned();
    while stem.encode_utf16().count() + tail.encode_utf16().count() > MAX_COMPONENT_UTF16
        && stem.pop().is_some()
    {}
    stem + &tail
}

fn make_root(c: &Connection) -> Result<NodeId> {
    let mut name = VERSIONS_DIR.to_owned();
    let mut n = 0;
    // a folder of the person's own is never taken over
    while find(c, ROOT_ID, &name)?.is_some() {
        n += 1;
        name = format!("{VERSIONS_DIR} ({n})");
    }
    let made = mkdir(c, ROOT_ID, &name)?.id;
    // the usual uid, so that sync sees one folder; another while a renamed or deleted one has it
    c.execute(
        "UPDATE nodes SET uid = CASE
             WHEN EXISTS (SELECT 1 FROM nodes WHERE uid = ?2 AND uid <> '')
             THEN 'versions:' || lower(hex(randomblob(16))) ELSE ?2 END
         WHERE id = ?1",
        (made as i64, ROOT_UID),
    )?;
    Ok(made)
}

/// Keep the published content of `node`, which had `path`, and say which version holds it. Nothing
/// is made when there is none; when the newest version already holds it, that one counts from now.
fn keep(c: &Connection, node: &Node, path: &str) -> Result<Option<NodeId>> {
    let content = pieces(c, node.id, node.version, "live")?;
    if content.is_empty() {
        return Ok(None);
    }
    if let Some(newest) = newest_of(c, node.id, i64::MAX)?
        && newest.path == path
        && same(&content_of(c, newest.id)?, &content)
    {
        c.execute(
            "UPDATE nodes SET mtime = ?2 WHERE id = ?1",
            (newest.id as i64, now_ms()),
        )?;
        return Ok(Some(newest.id));
    }
    let root = match roots(c)?.first() {
        Some(&root) => root,
        None => make_root(c)?,
    };
    let tag: String = c.query_row("SELECT lower(hex(randomblob(8)))", [], |r| r.get(0))?;
    let name = path.rsplit('/').next().unwrap_or_default();
    let made = create(c, root, &version_name(name, &tag[..12]))?.id;
    copy_parts(c, node, made, 1)?;
    c.execute(
        "UPDATE nodes SET uid = ?2, version = 1, readonly = 1,
             size = (SELECT COALESCE(SUM(len), 0) FROM parts WHERE node = ?1 AND state = 'live')
         WHERE id = ?1",
        (
            made as i64,
            format!(
                "version:{tag}:{}:{path}:{}",
                name_key(path),
                uid(c, node.id)?
            ),
        ),
    )?;
    Ok(Some(made))
}

/// Whether the rules take a file at `path`: not of an ignored type, and inside a chosen folder. By
/// path, so that an upload which ends in the recycle bin counts where the file was.
fn allowed(c: &Connection, rules: &VersionRules, folders: &[String], path: &str) -> Result<bool> {
    let name = path.rsplit('/').next().unwrap_or_default();
    if let Some((_, ext)) = name.rsplit_once('.')
        && rules.ignored.contains(&ext.to_lowercase())
    {
        return Ok(false);
    }
    // none chosen, or none of them left: the whole drive, as the settings then show
    let mut any = false;
    for folder in folders {
        if let Some(folder) = live_by_uid(c, folder)? {
            any = true;
            let inside = name_key(path_of(c, folder)?.trim_end_matches('/')) + "/";
            if name_key(path).starts_with(&inside) {
                return Ok(true);
            }
        }
    }
    Ok(!any)
}

/// A version of `node` if the rules ask for one. `next` is the content about to replace it.
fn by_rules(c: &Connection, node: &Node, next: Option<&[Piece]>, path: &str) -> Result<()> {
    let Some((rules, folders)) = enabled(c)? else {
        return Ok(());
    };
    if inside_versions(c, node)? || !allowed(c, &rules, &folders, path)? {
        return Ok(());
    }
    if let Some(next) = next
        && same(next, &content_of(c, node.id)?)
    {
        return Ok(());
    }
    let apart = i64::from(rules.minutes_apart) * MINUTE_MS;
    let now = now_ms();
    // one dated further ahead, by another PC's clock, must not stop new ones
    if apart > 0 && newest_of(c, node.id, now + apart)?.is_some_and(|v| now - v.made < apart) {
        return Ok(());
    }
    if keep(c, node, path)?.is_some() {
        prune(c, &rules, now_ms(), Some(&|| versions_of(c, node.id)), None)?;
    }
    Ok(())
}

/// A publication is about to replace the live parts of `id` with the staged ones of `new`.
pub(crate) fn keep_replaced(c: &Connection, id: NodeId, new: u64) -> Result<()> {
    if enabled(c)?.is_none() {
        return Ok(());
    }
    let node = match get(c, id) {
        Ok(node) => node,
        Err(CoreError::NotFound) => return Ok(()),
        Err(e) => return Err(e),
    };
    let next = pieces(c, id, new, "staged")?;
    let path = path_of(c, id)?;
    // A new file that took another's name, saved without a change: nothing was replaced.
    if new == 1
        && let Some(newest) = newest_of(c, id, i64::MAX)?
        && newest.path == path
        && same(&next, &content_of(c, newest.id)?)
        // one of a file still in the recycle bin is its history, and stays
        && live_by_uid(c, &newest.owner)?.is_none()
    {
        return tombstone(c, newest.id);
    }
    by_rules(c, &node, Some(&next), &path)
}

/// `source` is about to take the name `name` in `parent`, replacing what is there.
pub(crate) fn keep_overwritten(
    c: &Connection,
    source: &Node,
    parent: NodeId,
    name: &str,
) -> Result<()> {
    if source.kind != NodeKind::File || enabled(c)?.is_none() {
        return Ok(());
    }
    let Some(target) = find(c, parent, name)? else {
        return Ok(());
    };
    if target.id == source.id || target.kind != NodeKind::File {
        return Ok(());
    }
    let dirty: bool = c.query_row(
        "SELECT EXISTS (SELECT 1 FROM cache_entries WHERE node = ?1 AND dirty = 1)",
        [source.id as i64],
        |r| r.get(0),
    )?;
    // what is not confirmed yet is compared when it is published
    let next = if dirty || source.version == 0 {
        None
    } else {
        Some(content_of(c, source.id)?)
    };
    by_rules(c, &target, next.as_deref(), &path_of(c, target.id)?)
}

/// `id`, once at `old_path`, has a new name.
pub(crate) fn keep_renamed(c: &Connection, id: NodeId, old_path: &str) -> Result<()> {
    by_rules(c, &get(c, id)?, None, old_path)
}

/// The path to remember if renaming `node` to `name` is to count. Asked before the rename, while
/// the node is still where it was.
pub(crate) fn path_before_rename(
    c: &Connection,
    node: &Node,
    name: &str,
) -> Result<Option<String>> {
    if node.kind != NodeKind::File
        || node.name == name
        || enabled(c)?.is_none_or(|(rules, _)| !rules.count_renames)
        || inside_versions(c, node)?
    {
        return Ok(None);
    }
    path_of(c, node.id).map(Some)
}

/// The file `node` is leaving the recycle bin for good: its history goes with it, unless another
/// file has its name by now.
pub(crate) fn file_gone(c: &Connection, node: &Node) -> Result<()> {
    if roots(c)?.is_empty() {
        return Ok(());
    }
    let owner = uid(c, node.id)?;
    let path = path_of(c, node.id)?;
    let mut its = owned_by(c, &owner)?;
    for version in at_path(c, &path)? {
        if version.path == path && live_by_uid(c, &version.owner)?.is_none() {
            its.push(version);
        }
    }
    for version in its {
        if file_of(c, &version)?.is_none() {
            tombstone(c, version.id)?;
        }
    }
    Ok(())
}

// ---------- limits, listing, restore ----------

/// What the limits and the listing count as one file. `seen` spares asking again for the versions
/// of one file, which share owner and path.
fn group(
    c: &Connection,
    version: &Found,
    seen: &mut HashMap<(String, String), String>,
) -> Result<String> {
    let key = (version.owner.clone(), version.path.clone());
    if let Some(group) = seen.get(&key) {
        return Ok(group.clone());
    }
    let group = match file_of(c, version)? {
        Some(id) => id.to_string(),
        None => version.path.clone(),
    };
    seen.insert(key, group.clone());
    Ok(group)
}

/// Gives the versions the limit per file is to look at.
type Counted<'a> = &'a dyn Fn() -> Result<Vec<Found>>;

/// Remove what the limits no longer allow, the oldest first. `protect` stays whatever they say.
/// Without `due`, only age: nothing can have gone over another limit. `due` holds whole files, the
/// ones that can be over the limit per file, so that publishing costs the same however many
/// versions the drive holds.
fn prune(
    c: &Connection,
    rules: &VersionRules,
    now: i64,
    due: Option<Counted>,
    protect: Option<NodeId>,
) -> Result<u64> {
    // too old, or too large ever to fit: these go first and push nothing else out
    let cutoff = match rules.days {
        0 => i64::MIN,
        days => now - i64::from(days) * DAY_MS,
    };
    let mut gone = select(c, BY_AGE, "mtime <= ?1", [cutoff])?;
    if due.is_some()
        && let Some(max) = rules.max_bytes
    {
        let max = i64::try_from(max).unwrap_or(i64::MAX);
        gone.extend(select(
            c,
            BY_SIZE,
            "size > ?1 AND mtime > ?2",
            [max, cutoff],
        )?);
    }
    let mut removed = 0;
    for version in gone {
        if protect != Some(version.id) {
            tombstone(c, version.id)?;
            removed += 1;
        }
    }
    let Some(due) = due else {
        return Ok(removed);
    };
    if rules.per_file > 0 {
        let versions = due()?;
        let mut count: HashMap<String, u32> = HashMap::new();
        let mut seen = HashMap::new();
        for version in versions {
            let of_file = count.entry(group(c, &version, &mut seen)?).or_default();
            if *of_file >= rules.per_file && protect != Some(version.id) {
                tombstone(c, version.id)?;
                removed += 1;
            } else {
                *of_file += 1;
            }
        }
    }
    if let Some(max) = rules.max_bytes {
        removed += fit(c, max, protect)?;
    }
    Ok(removed)
}

/// The periodic pass: what has grown too old, and the other limits only for what was written since
/// the last one. A PC where the rules were never saved removes nothing.
fn expire(c: &Connection, now: i64) -> Result<u64> {
    let Some((rules, _)) = load(c)? else {
        return Ok(0);
    };
    let due = c
        .prepare("SELECT node FROM versions_due ORDER BY node")?
        .query_map([], |r| Ok(r.get::<_, i64>(0)? as u64))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let removed = match due.first() {
        None => prune(c, &rules, now, None, None)?,
        Some(0) => prune(c, &rules, now, Some(&|| all(c)), None)?,
        Some(_) => prune(c, &rules, now, Some(&|| grouped_with(c, &due)), None)?,
    };
    // also what this pass itself removed: taking versions away puts none over a limit
    c.execute("DELETE FROM versions_due", [])?;
    Ok(removed)
}

/// Every version, newest first, of each file or name that one of `nodes` is a version or a file of.
fn grouped_with(c: &Connection, nodes: &[NodeId]) -> Result<Vec<Found>> {
    let mut near = Vec::new();
    for &id in nodes {
        let node: Option<(String, bool)> = c
            .query_row(
                "SELECT uid, deleted FROM nodes WHERE id = ?1 AND kind = 1",
                [id as i64],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((uid, deleted)) = node else {
            continue;
        };
        near.extend(owned_by(c, &uid)?);
        if !deleted {
            near.extend(select(c, "nodes", "id = ?1", [id as i64])?);
            near.extend(at_path(c, &path_of(c, id)?)?);
        }
    }
    let mut seen = HashMap::new();
    let mut groups = BTreeSet::new();
    let mut out = Vec::new();
    for version in near {
        let key = group(c, &version, &mut seen)?;
        if !groups.insert(key.clone()) {
            continue;
        }
        match file_of(c, &version)? {
            Some(file) => out.extend(versions_of(c, file)?),
            None => {
                for other in at_path(c, &key)? {
                    if group(c, &other, &mut seen)? == key {
                        out.push(other);
                    }
                }
            }
        }
    }
    out.sort_by_key(|v| std::cmp::Reverse((v.made, v.id)));
    out.dedup_by_key(|v| v.id);
    Ok(out)
}

/// Remove the oldest until all the versions together take `max` bytes or less.
// shortcut: adds every size up, from the index alone; keep a running total if that ever shows
fn fit(c: &Connection, max: u64, protect: Option<NodeId>) -> Result<u64> {
    let roots = roots(c)?;
    if roots.is_empty() {
        return Ok(0);
    }
    let max = i64::try_from(max).unwrap_or(i64::MAX);
    let counted = format!(
        "{BY_AGE} WHERE {} AND {} AND size <= ?1",
        a_version!(),
        in_roots(&roots)
    );
    let mut total: i64 = c.query_row(
        &format!("SELECT COALESCE(SUM(size), 0) FROM {counted}"),
        [max],
        |r| r.get(0),
    )?;
    let oldest = format!("SELECT id, size FROM {counted} AND id <> ?2 ORDER BY mtime, id LIMIT 1");
    let protect = protect.map_or(0, |id| id as i64);
    let mut removed = 0;
    while total > max {
        let Some((id, size)) = c
            .query_row(&oldest, (max, protect), |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
            })
            .optional()?
        else {
            break;
        };
        tombstone(c, id as u64)?;
        total -= size;
        removed += 1;
    }
    Ok(removed)
}

/// Versions newest first: those of the file `of`, or all of them.
fn entries(c: &Connection, of: Option<NodeId>) -> Result<Vec<VersionEntry>> {
    let versions = match of {
        Some(file) => versions_of(c, file)?,
        None => all(c)?,
    };
    listed(c, versions, false)
}

/// `versions`, newest first, as the list shows them. In a part of the list, the oldest of each file
/// is measured against one further down, which is looked up.
fn listed(c: &Connection, versions: Vec<Found>, part: bool) -> Result<Vec<VersionEntry>> {
    let mut before: HashMap<String, u64> = HashMap::new();
    let mut seen = HashMap::new();
    let mut out = Vec::new();
    for version in versions.into_iter().rev() {
        let older = match before.insert(group(c, &version, &mut seen)?, version.size) {
            None if part => size_before(c, &version, &mut seen)?,
            older => older,
        };
        out.push(VersionEntry {
            id: version.id,
            name: version.path.rsplit('/').next().unwrap_or_default().into(),
            path: version.path,
            size: version.size,
            saved_ms: version.made,
            change: older.map(|older| version.size as i64 - older as i64),
        });
    }
    out.reverse();
    Ok(out)
}

/// The size of the version before `version` in what [`group`] counts it with, read from the newest
/// end of the older ones only until one is found.
fn size_before(
    c: &Connection,
    version: &Found,
    seen: &mut HashMap<(String, String), String>,
) -> Result<Option<u64>> {
    let mine = group(c, version, seen)?;
    let roots = roots(c)?;
    // where `versions_of` looks: at the file's uid and its path of today; without a file, the path
    let mut sources = Vec::new();
    let path = match file_of(c, version)? {
        Some(file) => {
            sources.push((BY_OWNER, owner!(), uid(c, file)?));
            path_of(c, file)?
        }
        None => version.path.clone(),
    };
    sources.push((BY_KEY, key!(), name_key(&path)));
    let mut newest: Option<Found> = None;
    for (from, column, value) in sources {
        let sql = query(
            from,
            &format!("{column} = ?1 AND {}", older_than(&in_roots(&roots), 2)),
        );
        let mut st = c.prepare(&sql)?;
        let made_and_id = (value, version.made, version.id as i64);
        for row in st.query_map(made_and_id, |r| read_row(r, &roots))? {
            let Some(found) = row? else {
                continue;
            };
            if group(c, &found, seen)? == mine {
                if newest
                    .as_ref()
                    .is_none_or(|n| (n.made, n.id) < (found.made, found.id))
                {
                    newest = Some(found);
                }
                break;
            }
        }
    }
    Ok(newest.map(|v| v.size))
}

/// A page of the list, the count of all versions, and whether older ones follow the page.
type Page = (Vec<VersionEntry>, u64, bool);

fn in_roots(roots: &[NodeId]) -> String {
    let roots: Vec<String> = roots.iter().map(u64::to_string).collect();
    format!("parent IN ({})", roots.join(","))
}

/// Versions `within` the folders that come after the one kept at `?first` with the id that follows,
/// in the order of the list: newest first, then by id.
fn older_than(within: &str, first: usize) -> String {
    format!(
        "{within} AND (mtime, id) < (?{first}, ?{}) ORDER BY mtime DESC, id DESC",
        first + 1
    )
}

fn page_condition(within: &str) -> String {
    format!("{} LIMIT ?3 OFFSET ?4", older_than(within, 1))
}

/// Up to `limit` of all the versions: those after the entry `after` names (when it was kept, and
/// its id), or else from the one `skip` places down.
fn page(c: &Connection, after: Option<(i64, NodeId)>, skip: u64, limit: usize) -> Result<Page> {
    let roots = roots(c)?;
    if roots.is_empty() {
        return Ok((Vec::new(), 0, false));
    }
    let within = in_roots(&roots);
    // from the index alone; no row of the table is read
    let total: i64 = c.query_row(
        &format!(
            "SELECT COUNT(*) FROM {BY_AGE} WHERE {} AND {within}",
            a_version!()
        ),
        [],
        |r| r.get(0),
    )?;
    let (made, id) = after.map_or((i64::MAX, i64::MAX), |(made, id)| (made, id as i64));
    // one more than asked tells whether anything is older
    let mut versions = select(
        c,
        BY_AGE,
        &page_condition(&within),
        (
            made,
            id,
            limit as i64 + 1,
            i64::try_from(skip).unwrap_or(i64::MAX),
        ),
    )?;
    let older = versions.len() > limit;
    versions.truncate(limit);
    Ok((listed(c, versions, true)?, total as u64, older))
}

/// The file restoring the version `id` would change; `None`: it has to be made again.
pub(crate) fn version_target(c: &Connection, id: NodeId) -> Result<Option<NodeId>> {
    file_of(c, &found(c, id)?)
}

/// Put the content of version `id` in `target`, keeping what it holds now as a version. `false`:
/// it already had that content. One transaction: a crash shows either the old state or the new.
pub(crate) fn restore_version(
    c: &Connection,
    id: NodeId,
    target: Option<NodeId>,
) -> Result<(Node, bool)> {
    let version = found(c, id)?;
    let from = get(c, id)?;
    let node = match target {
        Some(target) => get(c, target)?,
        None => {
            let mut parents: Vec<String> = version
                .path
                .split('/')
                .filter(|name| !name.is_empty())
                .map(String::from)
                .collect();
            let name = parents.pop().ok_or(CoreError::NotFound)?;
            let folder = folders(c, &parents)?;
            create(c, folder, &free_name(c, folder, &name)?)?
        }
    };
    let unconfirmed: bool = c.query_row(
        "SELECT EXISTS (SELECT 1 FROM cache_entries WHERE node = ?1 AND dirty = 1)
             OR EXISTS (SELECT 1 FROM upload_jobs WHERE node = ?1 AND state <> 'remote_confirmed')
             OR EXISTS (SELECT 1 FROM nodes WHERE id = ?1 AND content_lost <> 0 AND version = 0)",
        [node.id as i64],
        |r| r.get(0),
    )?;
    if unconfirmed {
        return Err(CoreError::AlreadyExists);
    }
    if same(&content_of(c, node.id)?, &content_of(c, from.id)?) {
        return Ok((node, false));
    }
    let kept = keep(c, &node, &path_of(c, node.id)?)?;
    c.execute(
        "UPDATE parts SET state = 'obsolete', obsolete_at = ?2 WHERE node = ?1 AND state = 'live'",
        (node.id as i64, next_retention_timestamp_tx(c)?),
    )?;
    copy_parts(c, &from, node.id, node.version + 1)?;
    // the size of what was copied: the version's own may follow an edit that was never sent
    c.execute(
        "UPDATE nodes SET version = ?2, mtime = ?3, content_lost = 0,
             size = (SELECT COALESCE(SUM(len), 0) FROM parts
                     WHERE node = ?1 AND version = ?2 AND state = 'live')
         WHERE id = ?1",
        (node.id as i64, (node.version + 1) as i64, now_ms()),
    )?;
    Cache::forget_tx(c, node.id)?;
    if let Some((rules, _)) = load(c)? {
        prune(c, &rules, now_ms(), Some(&|| versions_of(c, node.id)), kept)?;
    }
    Ok((get(c, node.id)?, true))
}

impl Catalog {
    pub fn version_rules(&self) -> Result<VersionRules> {
        self.db.read(|c| {
            let Some((mut rules, folders)) = load(c)? else {
                return Ok(VersionRules::default());
            };
            for folder in folders {
                rules.folders.extend(live_by_uid(c, &folder)?);
            }
            Ok(rules)
        })
    }

    pub fn set_version_rules(&self, rules: &VersionRules) -> Result<()> {
        self.db.tx(|c| save(c, rules))
    }

    /// The versions of the file `id`, newest first.
    pub(crate) fn versions(&self, id: NodeId) -> Result<Vec<VersionEntry>> {
        self.db.read(|c| entries(c, Some(id)))
    }

    pub(crate) fn all_versions(&self) -> Result<Vec<VersionEntry>> {
        self.db.read(|c| entries(c, None))
    }

    pub(crate) fn version_page(
        &self,
        after: Option<(i64, NodeId)>,
        skip: u64,
        limit: usize,
    ) -> Result<Page> {
        self.db.read(|c| page(c, after, skip, limit))
    }

    pub(crate) fn delete_version(&self, id: NodeId) -> Result<()> {
        self.db.tx(|c| {
            found(c, id)?;
            tombstone(c, id)
        })
    }

    /// Apply the limits at `now`.
    pub(crate) fn expire_versions(&self, now: i64) -> Result<u64> {
        self.db.tx(|c| expire(c, now))
    }

    pub(crate) fn version_folders(&self) -> Result<Vec<NodeId>> {
        self.db.read(roots)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;

    thread_local! {
        /// Versions read from the catalog by this thread.
        pub(super) static READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    fn open() -> (tempfile::TempDir, Db) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("catalog.db")).unwrap();
        (dir, db)
    }

    fn keep_up_to(db: &Db, per_file: u32) {
        let rules = VersionRules {
            on: true,
            per_file,
            max_bytes: Some(1 << 40),
            ..VersionRules::default()
        };
        db.tx(|c| save(c, &rules)).unwrap();
    }

    /// Give the file another content and keep it as a version, past any limit.
    fn add_version(c: &Connection, file: NodeId) -> Result<()> {
        add_sized(c, file, 3)
    }

    fn add_sized(c: &Connection, file: NodeId, size: i64) -> Result<()> {
        let id = file as i64;
        c.execute("DELETE FROM parts WHERE node = ?1", [id])?;
        c.execute(
            "UPDATE nodes SET version = version + 1, size = ?2 WHERE id = ?1",
            [id, size],
        )?;
        c.execute(
            "INSERT INTO parts(node, version, idx, offset, len, hash, remote_ref, state)
             SELECT id, version, 0, 0, size, randomblob(32), hex(randomblob(8)), 'live'
             FROM nodes WHERE id = ?1",
            [id],
        )?;
        keep(c, &get(c, file)?, &path_of(c, file)?)?;
        Ok(())
    }

    fn file_with(db: &Db, name: &str, versions: usize) -> NodeId {
        db.tx(|c| {
            let file = create(c, ROOT_ID, name)?.id;
            for _ in 0..versions {
                add_version(c, file)?;
            }
            Ok(file)
        })
        .unwrap()
    }

    /// One periodic pass: the versions it removed, and how many it read.
    fn pass(db: &Db) -> (u64, usize) {
        READ.set(0);
        let removed = db.tx(|c| expire(c, now_ms())).unwrap();
        (removed, READ.get())
    }

    #[test]
    fn a_pass_with_nothing_due_reads_no_version() {
        let (_dir, db) = open();
        keep_up_to(&db, 3);
        for i in 0..20 {
            file_with(&db, &format!("f{i}"), 3);
        }
        assert_eq!(pass(&db).0, 0);

        assert_eq!(pass(&db), (0, 0));
    }

    #[test]
    fn a_pass_after_a_change_reads_only_the_files_that_changed() {
        let (_dir, db) = open();
        keep_up_to(&db, 3);
        let files: Vec<NodeId> = (0..20)
            .map(|i| file_with(&db, &format!("f{i}"), 3))
            .collect();
        pass(&db);

        db.tx(|c| add_version(c, files[7])).unwrap();

        let (removed, read) = pass(&db);
        assert_eq!(removed, 1);
        assert!(read <= 20, "{read}");
    }

    #[test]
    fn a_lowered_limit_applies_to_every_file_at_the_next_pass() {
        let (_dir, db) = open();
        keep_up_to(&db, 3);
        for i in 0..4 {
            file_with(&db, &format!("f{i}"), 3);
        }
        assert_eq!(pass(&db).0, 0);

        keep_up_to(&db, 1);

        assert_eq!(pass(&db).0, 8);
    }

    /// A deleted file's history goes with the name: a file that takes it joins the two.
    #[test]
    fn a_file_that_takes_a_name_with_history_is_limited_with_it() {
        let (_dir, db) = open();
        keep_up_to(&db, 3);
        let gone = file_with(&db, "a", 2);
        db.tx(|c| tombstone(c, gone)).unwrap();
        let file = file_with(&db, "b", 2);
        assert_eq!(pass(&db).0, 0);

        db.tx(|c| {
            c.execute(
                "UPDATE nodes SET name = 'a', name_key = ?2 WHERE id = ?1",
                (file as i64, name_key("a")),
            )?;
            Ok(())
        })
        .unwrap();

        assert_eq!(pass(&db).0, 1);
    }

    /// Removed, a file leaves the versions made under its old name to that name.
    #[test]
    fn a_removed_file_leaves_its_history_to_be_limited_by_name() {
        let (_dir, db) = open();
        keep_up_to(&db, 3);
        let gone = file_with(&db, "d", 2);
        db.tx(|c| tombstone(c, gone)).unwrap();
        // two versions made as "d", by a file that is "a" by now
        let file = file_with(&db, "d", 0);
        db.tx(|c| {
            add_version(c, file)?;
            add_version(c, file)?;
            c.execute(
                "UPDATE nodes SET name = 'a', name_key = ?2 WHERE id = ?1",
                (file as i64, name_key("a")),
            )?;
            Ok(())
        })
        .unwrap();
        assert_eq!(pass(&db).0, 0);

        db.tx(|c| tombstone(c, file)).unwrap();

        assert_eq!(pass(&db).0, 1);
    }

    fn ids(entries: &[VersionEntry]) -> Vec<NodeId> {
        entries.iter().map(|e| e.id).collect()
    }

    fn page_of(db: &Db, after: Option<(i64, NodeId)>, skip: u64, limit: usize) -> Page {
        db.with(|c| page(c, after, skip, limit)).unwrap()
    }

    fn last_of(entries: &[VersionEntry]) -> Option<(i64, NodeId)> {
        entries.last().map(|e| (e.saved_ms, e.id))
    }

    /// One page costs its own rows and a look back for each file on it, however long the list is.
    #[test]
    fn a_page_of_the_list_reads_the_page_and_not_the_list() {
        let (_dir, db) = open();
        keep_up_to(&db, 0);
        for i in 0..50 {
            file_with(&db, &format!("f{i}"), 4);
        }
        file_with(&db, "long", 100);

        READ.set(0);
        let (first, total, older) = page_of(&db, None, 0, 10);
        assert_eq!((first.len(), total, older), (10, 300, true));
        assert!(READ.get() <= 13, "{}", READ.get());

        // past the long file: two files of four versions each
        let (long, ..) = page_of(&db, None, 0, 100);
        READ.set(0);
        let (next, ..) = page_of(&db, last_of(&long), 0, 8);
        assert_eq!(next.len(), 8);
        assert!(READ.get() <= 13, "{}", READ.get());
    }

    /// Walked page by page, the list is the whole one, each entry with the same difference.
    #[test]
    fn the_pages_together_are_the_whole_list() {
        let (_dir, db) = open();
        keep_up_to(&db, 0);
        let kept = file_with(&db, "a", 0);
        let gone = file_with(&db, "gone", 0);
        let renamed = file_with(&db, "b", 0);
        db.tx(|c| {
            for size in [3, 7, 5] {
                add_sized(c, kept, size)?;
                add_sized(c, gone, size + 1)?;
                add_sized(c, renamed, size * 2)?;
            }
            tombstone(c, gone)?;
            c.execute(
                "UPDATE nodes SET name = 'c', name_key = ?2 WHERE id = ?1",
                (renamed as i64, name_key("c")),
            )?;
            add_sized(c, renamed, 1)
        })
        .unwrap();
        let whole = db.with(|c| entries(c, None)).unwrap();
        assert_eq!(whole.len(), 10);

        for limit in [1, 2, 4, 100] {
            let mut walked = Vec::new();
            for _ in 0..whole.len() {
                let (entries, total, older) = page_of(&db, last_of(&walked), 0, limit);
                assert_eq!(total, 10);
                walked.extend(entries);
                if !older {
                    break;
                }
            }
            assert_eq!(walked, whole, "{limit} a page");
        }
        assert_eq!(page_of(&db, None, 4, 2).0, whole[4..6]);
    }

    /// Deleted or added between two pages, an entry moves none of the others between them.
    #[test]
    fn the_next_page_starts_after_the_last_entry_shown() {
        let (_dir, db) = open();
        keep_up_to(&db, 0);
        let file = file_with(&db, "a", 6);
        let whole = db.with(|c| entries(c, None)).unwrap();
        let (first, ..) = page_of(&db, None, 0, 3);

        db.tx(|c| {
            tombstone(c, first[0].id)?;
            add_version(c, file)
        })
        .unwrap();

        let (next, total, older) = page_of(&db, last_of(&first), 0, 3);
        assert_eq!(ids(&next), ids(&whole[3..]));
        assert_eq!((total, older), (6, false));
    }

    /// A page is a search of the index in its own order: nothing is sorted on the way.
    #[test]
    fn a_page_of_the_list_is_searched_in_order() {
        let (_dir, db) = open();
        db.with(|c| {
            let sql = query(BY_AGE, &page_condition("parent IN (2)"));
            let plan = c
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?
                .query_map((1, 1, 1, 0), |r| r.get::<_, String>(3))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            assert!(
                plan.len() == 1
                    && plan[0].starts_with("SEARCH nodes USING INDEX nodes_version_age ("),
                "{plan:?}"
            );
            Ok(())
        })
        .unwrap();
    }

    /// What a publication asks about versions is answered by a search of an index, not a scan.
    #[test]
    fn each_lookup_a_publication_makes_searches_an_index() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::Db::open(&dir.path().join("catalog.db")).unwrap();
        db.with(|c| {
            for (from, condition, index) in [
                (BY_OWNER, concat!(owner!(), " = ?1"), "nodes_version_owner"),
                (BY_KEY, concat!(key!(), " = ?1"), "nodes_version_key"),
                (BY_AGE, "mtime <= ?1", "nodes_version_age"),
                (
                    "nodes INDEXED BY nodes_version_size",
                    "size > ?1",
                    "nodes_version_size",
                ),
            ] {
                let plan: String = c.query_row(
                    &format!("EXPLAIN QUERY PLAN {}", query(from, condition)),
                    [1],
                    |r| r.get(3),
                )?;
                let search = format!("SEARCH nodes USING INDEX {index} (");
                assert!(plan.starts_with(&search), "{plan}");
            }
            // one changed version at a time, by its id
            let plan: String = c.query_row(
                &format!("EXPLAIN QUERY PLAN {}", query("nodes", "id = ?1")),
                [1],
                |r| r.get(3),
            )?;
            assert!(
                plan.starts_with("SEARCH nodes USING INTEGER PRIMARY KEY"),
                "{plan}"
            );
            Ok(())
        })
        .unwrap();
    }
}
