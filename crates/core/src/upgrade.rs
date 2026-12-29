//! Upgrading a drive's volume folder without touching what an older TeleFS reads.
//!
//! Releases up to 1.0.2 open `<drive>/vol` and refuse a newer catalog. This release works in a
//! folder named after its catalog schema, made from a copy of the previous one, which stays as it
//! was so installing the older release again just works. At most one previous folder is kept.

use crate::db::CURRENT_SCHEMA_VERSION;
use crate::error::{CoreError, Result};
use crate::volume::try_holds_a_catalog;
use rusqlite::{Connection, OpenFlags};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Where this release keeps what it knows about the remote backups, in the drive's folder. Named
/// after the catalog schema, so no release takes another's head for its own.
pub const BACKUP_CURSOR: &str = "backup-cursor-v30.json";
pub const BACKUP_PENDING: &str = "backup-pending-v30.json";
pub const BACKUP_LEDGER: &str = "backup-ledger-v30.json";

/// Newest catalog schema of a released version that works in `vol` itself.
const LAST_IN_PLACE: i64 = 16;
/// Kept free on top of what the copy takes.
const SPARE_BYTES: u64 = 16 * 1024 * 1024;
/// What the older volume held when it was copied.
const MARKER: &str = "upgraded-from";
const NEWEST_NODE: &str = "SELECT COALESCE(MAX(id), 0) FROM nodes";
const NEWEST_PART: &str = "SELECT COALESCE(MAX(id), 0) FROM parts";
const PENDING: &str = "SELECT (SELECT COUNT(*) FROM upload_jobs WHERE state <> 'remote_confirmed')
                             + (SELECT COUNT(*) FROM cache_entries WHERE dirty = 1)";
/// Each unconfirmed item as `node:upload id`. Every change of content gets a new upload id.
const PENDING_ITEMS: &str = "SELECT node || ':' || hex(upload_id) FROM upload_jobs
                              WHERE state <> 'remote_confirmed'
                             UNION SELECT e.node || ':' || hex(j.upload_id) FROM cache_entries e
                              LEFT JOIN upload_jobs j ON j.node = e.node WHERE e.dirty = 1";
/// The same `node:upload id` of each node that got a part after the given one.
const ITEMS_WITH_NEW_PARTS: &str = "SELECT DISTINCT p.node || ':' || hex(j.upload_id) FROM parts p
                                     LEFT JOIN upload_jobs j ON j.node = p.node WHERE p.id > ?1";

/// The volume folder this release works in.
pub fn volume_dir(drive_dir: &Path) -> PathBuf {
    drive_dir.join(format!("vol-v{CURRENT_SCHEMA_VERSION}"))
}

/// The folder this release uses under a custom cache location, next to the older release's
/// `custom` (cache files are named by node id, which both catalogs hand out independently).
pub fn custom_cache_dir(custom: &Path) -> PathBuf {
    let mut name = custom.as_os_str().to_os_string();
    name.push(format!("-v{CURRENT_SCHEMA_VERSION}"));
    PathBuf::from(name)
}

/// Make [`volume_dir`] from the newest older volume, if it does not exist yet. `custom` is the
/// drive's folder under a custom cache location and `free` the bytes free for the copy. The new
/// folder appears in one rename, so an interrupted or failed upgrade is simply started over.
pub fn upgrade_volume(drive_dir: &Path, custom: Option<&Path>, free: Option<u64>) -> Result<()> {
    upgrade_catalog(drive_dir, custom, free)?;
    adopt_backup_state(drive_dir)?;
    Ok(())
}

/// Take over the newest older release's backup state under names it does not read. An older
/// release publishes over any head its own cursor names, so this one must never write there.
fn adopt_backup_state(drive_dir: &Path) -> std::io::Result<()> {
    let cursor = drive_dir.join(BACKUP_CURSOR);
    // the cursor comes last: once it is there, what an older release writes is left alone
    if !volume_dir(drive_dir).exists() || cursor.exists() {
        return Ok(());
    }
    // newest first: releases by schema, then 1.2, then up to 1.0.2; each pending, ledger, cursor
    let releases = (29..CURRENT_SCHEMA_VERSION)
        .rev()
        .map(|v| ["pending", "ledger", "cursor"].map(|what| format!("backup-{what}-v{v}.json")));
    let unnumbered = [
        [
            "backup-pending.json",
            "backup-ledger.json",
            "backup-cursor.json",
        ],
        [
            "snapshot-publish.pending.json",
            "snapshots.json",
            "snapshot-state.json",
        ],
    ]
    .map(|set| set.map(String::from));
    // one release's files only: never a ledger or pending publish from a staler one
    let Some([pending, ledger, seen]) = releases
        .chain(unnumbered)
        .find(|set| set.iter().any(|name| drive_dir.join(name).exists()))
    else {
        return Ok(());
    };
    // moved: without its ledger the older release deletes no remote part
    for (old, new) in [(pending, BACKUP_PENDING), (ledger, BACKUP_LEDGER)] {
        let (old, new) = (drive_dir.join(old), drive_dir.join(new));
        if old.exists() && !new.exists() {
            std::fs::rename(old, new)?;
        }
    }
    // copied: the older release keeps the head it saw, so a newer one stops its backups
    let seen = drive_dir.join(seen);
    if seen.exists() {
        let tmp = cursor.with_extension("json.tmp");
        crate::write_synced(&tmp, &std::fs::read(seen)?)?;
        std::fs::rename(tmp, cursor)?;
    }
    Ok(())
}

fn upgrade_catalog(drive_dir: &Path, custom: Option<&Path>, free: Option<u64>) -> Result<()> {
    let target = volume_dir(drive_dir);
    if target.exists() {
        return Ok(());
    }
    let mut source = None;
    for (schema, dir) in older_volumes(drive_dir)?.into_iter().rev() {
        if try_holds_a_catalog(&dir)? {
            source = Some((schema, dir));
            break;
        }
    }
    let Some((schema, source)) = source else {
        return Ok(());
    };
    let old_custom = custom.map(|c| cache_of(c, schema));
    let new_custom = custom.map(custom_cache_dir);
    let catalog = source.join("catalog.db");
    let old = read_only(&catalog)?;
    let version = number(
        &old,
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
    )?;

    // A development build already migrated `vol` in place: no released version can read it,
    // so a copy would help nobody.
    if schema == 0 && version > LAST_IN_PLACE {
        drop(old);
        if let (Some(from), Some(to)) = (&old_custom, &new_custom)
            && from.exists()
            && !to.exists()
        {
            std::fs::rename(from, to)?;
        }
        std::fs::rename(&source, &target)?;
        return Ok(());
    }

    let old_cache = old_custom.unwrap_or_else(|| source.join("cache"));
    let entries: Vec<(i64, bool)> = old
        .prepare("SELECT node, dirty FROM cache_entries")?
        .query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0)))?
        .collect::<rusqlite::Result<_>>()?;
    let cached = |node: i64| old_cache.join(format!("{node:016x}.dat"));
    let size = |path: PathBuf| std::fs::metadata(path).map_or(0, |m| m.len());
    let needed = SPARE_BYTES
        + 2 * (size(catalog.clone()) + size(source.join("catalog.db-wal")))
        + entries
            .iter()
            .filter(|(_, dirty)| *dirty)
            .map(|(node, _)| size(cached(*node)))
            .sum::<u64>();
    if let Some(free) = free
        && free < needed
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::StorageFull,
            format!("upgrading needs {needed} bytes free and there are {free}"),
        )
        .into());
    }

    let mut tmp = target.clone().into_os_string();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    if tmp.exists() {
        std::fs::remove_dir_all(&tmp)?;
    }
    std::fs::create_dir_all(&tmp)?;
    // journals of an interrupted restore and the like; backups set aside are not copied
    for item in std::fs::read_dir(&source)? {
        let item = item?;
        let name = item.file_name().to_string_lossy().into_owned();
        let database = ["catalog.db", "catalog.db-wal", "catalog.db-shm"];
        if item.file_type()?.is_file()
            && !database.contains(&name.as_str())
            && !name.ends_with(".before-restore")
        {
            std::fs::copy(item.path(), tmp.join(&name))?;
        }
    }
    let copy = tmp.join("catalog.db");
    let dest = copy
        .to_str()
        .ok_or_else(|| CoreError::InvalidName("non-UTF-8 path".into()))?;
    // one consistent snapshot, the WAL included, that leaves the source as it was
    old.execute("VACUUM INTO ?1", [dest])?;
    std::fs::File::options()
        .write(true)
        .open(&copy)?
        .sync_all()?;

    // Unconfirmed bytes are copied, so both releases have them. Clean ones are moved and take
    // no extra space: the older release forgets them and downloads them again.
    let new_cache = new_custom.unwrap_or_else(|| tmp.join("cache"));
    std::fs::create_dir_all(&new_cache)?;
    for (node, dirty) in entries {
        let from = cached(node);
        if !from.is_file() {
            continue;
        }
        let to = new_cache.join(format!("{node:016x}.dat"));
        if dirty {
            std::fs::copy(&from, &to)?;
            std::fs::File::options().write(true).open(&to)?.sync_all()?;
        } else {
            std::fs::rename(&from, &to)?;
        }
    }
    let previews = old_cache.join(crate::volume::PREVIEW_DIR);
    if previews.is_dir() {
        // rebuildable: not worth failing the upgrade for
        let _ = std::fs::rename(previews, new_cache.join(crate::volume::PREVIEW_DIR));
    }
    let mut marker = format!(
        "{}\n{}\n{}",
        source.file_name().unwrap_or_default().to_string_lossy(),
        number(&old, NEWEST_NODE)?,
        number(&old, NEWEST_PART)?,
    );
    // copied above, so this release's own folder answers for them from now on
    for item in pending_items(&old)? {
        marker.push('\n');
        marker.push_str(&item);
    }
    crate::write_synced(&tmp.join(MARKER), marker.as_bytes())?;
    drop(old);
    std::fs::rename(&tmp, &target)?;
    remove_older_than(drive_dir, custom, &source);
    Ok(())
}

/// Delete every older volume but `keep`, so copies never pile up. One that still holds
/// unconfirmed data, or changed since `keep` was copied from it, stays: it is never dropped
/// silently.
fn remove_older_than(drive_dir: &Path, custom: Option<&Path>, keep: &Path) {
    let Ok(older) = older_volumes(drive_dir) else {
        return;
    };
    for (schema, dir) in older {
        // `keep` still carries the note of what it was copied from
        if dir == keep || changed_since_copy(drive_dir, keep).as_ref() == Some(&dir) {
            continue;
        }
        let confirmed = !matches!(try_holds_a_catalog(&dir), Ok(true))
            || read_only(&dir.join("catalog.db"))
                .and_then(|c| number(&c, PENDING))
                .is_ok_and(|pending| pending == 0);
        if !confirmed {
            tracing::warn!("{} still holds pending data and is kept", dir.display());
            continue;
        }
        let cache = custom.map(|c| cache_of(c, schema));
        for path in cache.into_iter().chain([dir]) {
            if let Err(e) = std::fs::remove_dir_all(&path)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!("could not remove {}: {e}", path.display());
            }
        }
    }
}

/// Volume folders of older releases, oldest first.
fn older_volumes(drive_dir: &Path) -> std::io::Result<Vec<(u32, PathBuf)>> {
    let mut found = other_volumes(drive_dir)?;
    found.retain(|(schema, _)| *schema < CURRENT_SCHEMA_VERSION);
    Ok(found)
}

/// Volume folders of other releases, older or newer, by schema: `vol` (0 here) and `vol-vN`.
fn other_volumes(drive_dir: &Path) -> std::io::Result<Vec<(u32, PathBuf)>> {
    let items = match std::fs::read_dir(drive_dir) {
        Ok(items) => items,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut found = Vec::new();
    for item in items {
        let item = item?;
        let name = item.file_name().to_string_lossy().into_owned();
        let schema = if name == "vol" {
            Some(0)
        } else {
            name.strip_prefix("vol-v").and_then(|n| n.parse().ok())
        };
        if let Some(schema) = schema
            && schema != CURRENT_SCHEMA_VERSION
            && item.file_type()?.is_dir()
        {
            found.push((schema, item.path()));
        }
    }
    found.sort();
    Ok(found)
}

/// The folder under a custom cache location of the release with catalog `schema` (0 for `vol`).
pub fn cache_of(custom: &Path, schema: u32) -> PathBuf {
    if schema == 0 {
        return custom.to_path_buf();
    }
    let mut name = custom.as_os_str().to_os_string();
    name.push(format!("-v{schema}"));
    PathBuf::from(name)
}

fn read_only(catalog: &Path) -> Result<Connection> {
    let c = Connection::open_with_flags(catalog, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    c.busy_timeout(std::time::Duration::from_secs(10))?;
    Ok(c)
}

fn number(c: &Connection, sql: &str) -> Result<i64> {
    Ok(c.query_row(sql, [], |r| r.get(0))?)
}

fn pending_items(c: &Connection) -> Result<Vec<String>> {
    let items = c
        .prepare(PENDING_ITEMS)?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(items)
}

/// Whether this release has yet to copy the drive's data from an older volume.
pub fn not_upgraded(drive_dir: &Path) -> std::io::Result<bool> {
    if volume_dir(drive_dir).exists() {
        return Ok(false);
    }
    for (_, dir) in older_volumes(drive_dir)? {
        if try_holds_a_catalog(&dir)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Another release's volume folder that may be the only list of some files: it has unconfirmed
/// data that was not copied from it, it changed since this release copied it, or this release never copied it. A folder
/// whose catalog cannot be read counts too.
pub fn only_copy_elsewhere(drive_dir: &Path) -> std::io::Result<Option<PathBuf>> {
    let marker = std::fs::read_to_string(volume_dir(drive_dir).join(MARKER)).unwrap_or_default();
    let mut lines = marker.lines();
    let source = lines.next().map(|name| drive_dir.join(name));
    // after the newest node and part: what was pending when `source` was copied
    let copied_pending: HashSet<&str> = lines.skip(2).collect();
    let changed = changed_by_older_release(drive_dir);
    for (_, dir) in other_volumes(drive_dir)? {
        if !try_holds_a_catalog(&dir)? {
            continue;
        }
        let copied = source.as_ref() == Some(&dir);
        let needed = read_only(&dir.join("catalog.db")).and_then(|c| {
            let pending = pending_items(&c)?;
            Ok(pending
                .iter()
                .any(|item| !(copied && copied_pending.contains(item.as_str())))
                || (!copied && number(&c, "SELECT COUNT(*) FROM nodes WHERE id <> 1")? > 0))
        });
        if changed.as_ref() == Some(&dir) || needed.unwrap_or(true) {
            return Ok(Some(dir));
        }
    }
    Ok(None)
}

/// The folder of the older release when it has added files or content since the copy was made.
pub fn changed_by_older_release(drive_dir: &Path) -> Option<PathBuf> {
    changed_since_copy(drive_dir, &volume_dir(drive_dir))
}

/// The folder `copy` was made from, when files or content were added to it since.
fn changed_since_copy(drive_dir: &Path, copy: &Path) -> Option<PathBuf> {
    let marker = std::fs::read_to_string(copy.join(MARKER)).ok()?;
    let mut lines = marker.lines();
    let source = drive_dir.join(lines.next()?);
    let node: i64 = lines.next()?.parse().ok()?;
    let part: i64 = lines.next()?.parse().ok()?;
    let copied_pending: HashSet<&str> = lines.collect();
    let c = read_only(&source.join("catalog.db")).ok()?;
    // the older release sending what was pending adds parts, but no content this release lacks
    let new_content = c
        .prepare(ITEMS_WITH_NEW_PARTS)
        .ok()?
        .query_map([part], |r| r.get::<_, String>(0))
        .ok()?
        .any(|item| !item.is_ok_and(|item| copied_pending.contains(item.as_str())));
    let changed = number(&c, NEWEST_NODE).ok()? > node || new_content;
    changed.then_some(source)
}

#[cfg(test)]
mod tests;
