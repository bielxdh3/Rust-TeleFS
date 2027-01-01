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
    let [on, per_file, minutes_apart, days, max_bytes, count_renames] = fields[..] else {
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

/// The folders of the root that hold versions: ours by uid, or holding versions already (one made
/// again after the first was deleted has an ordinary uid).
pub(crate) fn roots(c: &Connection) -> Result<Vec<NodeId>> {
    let prefix = name_key(VERSIONS_DIR);
    let mut st = c.prepare(
        "SELECT id, name_key FROM nodes p WHERE parent = ?1 AND kind = 0 AND deleted = 0
           AND (uid = ?2 OR EXISTS (
               SELECT 1 FROM nodes n WHERE n.parent = p.id AND n.deleted = 0
                 AND n.uid >= 'version:' AND n.uid < 'version;'))",
    )?;
    let found = st
        .query_map((ROOT_ID as i64, ROOT_UID), |r| {
            Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(found
        .into_iter()
        .filter(|(_, key)| key.starts_with(&prefix))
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

/// Every version, newest first.
fn all(c: &Connection) -> Result<Vec<Found>> {
    // shortcut: reads them all each time; index them by file if drives hold many thousands
    let mut out = Vec::new();
    for root in roots(c)? {
        let mut st = c.prepare(
            "SELECT id, uid, size, mtime FROM nodes WHERE parent = ?1 AND kind = 1 AND deleted = 0
               AND uid >= 'version:' AND uid < 'version;'",
        )?;
        let rows = st.query_map([root as i64], |r| {
            Ok((
                r.get::<_, i64>(0)? as u64,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)? as u64,
                r.get::<_, i64>(3)?,
            ))
        })?;
        for row in rows {
            let (id, uid, size, made) = row?;
            // version:<tag>:<path>:<uid of the file>; names cannot hold a colon
            let mut fields = uid.splitn(4, ':').skip(2);
            if let (Some(path), Some(owner)) = (fields.next(), fields.next()) {
                out.push(Found {
                    id,
                    path: path.to_owned(),
                    owner: owner.to_owned(),
                    size,
                    made,
                });
            }
        }
    }
    out.sort_by_key(|v| std::cmp::Reverse((v.made, v.id)));
    Ok(out)
}

fn found(c: &Connection, id: NodeId) -> Result<Found> {
    all(c)?
        .into_iter()
        .find(|v| v.id == id)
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

fn newest_of(c: &Connection, file: NodeId) -> Result<Option<Found>> {
    let versions = all(c)?;
    if versions.is_empty() {
        return Ok(None);
    }
    let (owner, path) = (uid(c, file)?, name_key(&path_of(c, file)?));
    for version in versions {
        // looked up only for the few that can be this file's: every publication asks
        if version.owner == owner
            || (name_key(&version.path) == path && file_of(c, &version)? == Some(file))
        {
            return Ok(Some(version));
        }
    }
    Ok(None)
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
        Some(dot) if dot > 0 => name.split_at(dot),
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
    c.execute(
        "UPDATE nodes SET uid = ?2 WHERE id = ?1
         AND NOT EXISTS (SELECT 1 FROM nodes WHERE uid = ?2)",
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
    if let Some(newest) = newest_of(c, node.id)?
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
    let made = create(c, root, &version_name(name, &tag[..6]))?.id;
    copy_parts(c, node, made, 1)?;
    c.execute(
        "UPDATE nodes SET uid = ?2, version = 1, readonly = 1,
             size = (SELECT COALESCE(SUM(len), 0) FROM parts WHERE node = ?1 AND state = 'live')
         WHERE id = ?1",
        (
            made as i64,
            format!("version:{tag}:{path}:{}", uid(c, node.id)?),
        ),
    )?;
    Ok(Some(made))
}

fn allowed(
    c: &Connection,
    rules: &VersionRules,
    folders: &[String],
    node: &Node,
    path: &str,
) -> Result<bool> {
    let name = path.rsplit('/').next().unwrap_or_default();
    if let Some((_, ext)) = name.rsplit_once('.')
        && rules.ignored.contains(&ext.to_lowercase())
    {
        return Ok(false);
    }
    if folders.is_empty() {
        return Ok(true);
    }
    let mut at = node.parent;
    while let Some(id) = at {
        if folders.contains(&uid(c, id)?) {
            return Ok(true);
        }
        at = get(c, id)?.parent;
    }
    Ok(false)
}

/// A version of `node` if the rules ask for one. `next` is the content about to replace it.
fn by_rules(c: &Connection, node: &Node, next: Option<&[Piece]>, path: &str) -> Result<()> {
    let Some((rules, folders)) = enabled(c)? else {
        return Ok(());
    };
    if is_version(c, node)? || !allowed(c, &rules, &folders, node, path)? {
        return Ok(());
    }
    if let Some(next) = next
        && same(next, &content_of(c, node.id)?)
    {
        return Ok(());
    }
    let apart = i64::from(rules.minutes_apart) * MINUTE_MS;
    if apart > 0 && newest_of(c, node.id)?.is_some_and(|v| now_ms() - v.made < apart) {
        return Ok(());
    }
    if keep(c, node, path)?.is_some() {
        prune(c, &rules, now_ms(), None)?;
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
        && let Some(newest) = newest_of(c, id)?
        && newest.path == path
        && same(&next, &content_of(c, newest.id)?)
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
    let in_versions = name_key(old_path).starts_with(&name_key(&format!("/{VERSIONS_DIR}")));
    if in_versions || enabled(c)?.is_none_or(|(rules, _)| !rules.count_renames) {
        return Ok(());
    }
    by_rules(c, &get(c, id)?, None, old_path)
}

/// The path to remember if renaming `node` to `name` is to count.
pub(crate) fn path_before_rename(
    c: &Connection,
    node: &Node,
    name: &str,
) -> Result<Option<String>> {
    (node.kind == NodeKind::File && node.name != name)
        .then(|| path_of(c, node.id))
        .transpose()
}

/// The file `node` is leaving the recycle bin for good: its history goes with it, unless another
/// file has its name by now.
pub(crate) fn file_gone(c: &Connection, node: &Node) -> Result<()> {
    let versions = all(c)?;
    if versions.is_empty() {
        return Ok(());
    }
    let owner = uid(c, node.id)?;
    let path = path_of(c, node.id)?;
    for version in versions {
        let its = version.owner == owner
            || (version.path == path && live_by_uid(c, &version.owner)?.is_none());
        if its && file_of(c, &version)?.is_none() {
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

/// Remove what the limits no longer allow, the oldest first. `protect` stays whatever they say.
fn prune(c: &Connection, rules: &VersionRules, now: i64, protect: Option<NodeId>) -> Result<u64> {
    let mut count: HashMap<String, u32> = HashMap::new();
    let mut seen = HashMap::new();
    let (mut total, mut full, mut removed) = (0u64, false, 0);
    for version in all(c)? {
        let of_file = count.entry(group(c, &version, &mut seen)?).or_default();
        let expired = rules.days > 0 && now - version.made >= i64::from(rules.days) * DAY_MS;
        let over = rules.per_file > 0 && *of_file >= rules.per_file;
        full |= rules
            .max_bytes
            .is_some_and(|max| total.saturating_add(version.size) > max);
        if protect != Some(version.id) && (expired || over || full) {
            tombstone(c, version.id)?;
            removed += 1;
        } else {
            *of_file += 1;
            total = total.saturating_add(version.size);
        }
    }
    Ok(removed)
}

/// Versions newest first: those of the file `of`, or all of them.
fn entries(c: &Connection, of: Option<NodeId>) -> Result<Vec<VersionEntry>> {
    let mut before: HashMap<String, u64> = HashMap::new();
    let mut seen = HashMap::new();
    let mut out = Vec::new();
    for version in all(c)?.into_iter().rev() {
        let group = group(c, &version, &mut seen)?;
        let wanted = of.is_none_or(|of| group == of.to_string());
        let older = before.insert(group, version.size);
        if wanted {
            out.push(VersionEntry {
                id: version.id,
                name: version.path.rsplit('/').next().unwrap_or_default().into(),
                path: version.path,
                size: version.size,
                saved_ms: version.made,
                change: older.map(|older| version.size as i64 - older as i64),
            });
        }
    }
    out.reverse();
    Ok(out)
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
    c.execute(
        "UPDATE nodes SET version = ?2, size = ?3, mtime = ?4, content_lost = 0 WHERE id = ?1",
        (
            node.id as i64,
            (node.version + 1) as i64,
            from.size as i64,
            now_ms(),
        ),
    )?;
    Cache::forget_tx(c, node.id)?;
    if let Some((rules, _)) = load(c)? {
        prune(c, &rules, now_ms(), kept)?;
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

    pub(crate) fn delete_version(&self, id: NodeId) -> Result<()> {
        self.db.tx(|c| {
            found(c, id)?;
            tombstone(c, id)
        })
    }

    /// Apply the limits at `now`. A PC where the rules were never saved removes nothing.
    pub(crate) fn expire_versions(&self, now: i64) -> Result<u64> {
        self.db.tx(|c| match load(c)? {
            Some((rules, _)) => prune(c, &rules, now, None),
            None => Ok(0),
        })
    }

    pub(crate) fn version_folders(&self) -> Result<Vec<NodeId>> {
        self.db.read(roots)
    }
}
