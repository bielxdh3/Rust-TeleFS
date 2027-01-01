//! Earlier versions of files, as the window asks for them: see docs/rust/VERSIONS.md.

use super::*;
use telefs_core::storage::RemoteStorage;
use telefs_core::volume::{VersionEntry, VersionRules};

const LOG: &str = "log";
const TEMP: [&str; 2] = ["tmp", "temp"];

pub(super) fn settings<S: RemoteStorage>(vol: &Volume<S>) -> Result<ResponseBody, ErrorBody> {
    let rules = vol.version_rules().map_err(core_err)?;
    Ok(ResponseBody::VersionSettings(VersionSettings {
        on: rules.on,
        per_file: rules.per_file,
        minutes_apart: rules.minutes_apart,
        days: rules.days,
        include_log: !rules.ignored.contains(LOG),
        include_temp: !TEMP.iter().any(|e| rules.ignored.contains(*e)),
    }))
}

/// Change what the window shows and nothing else: the phone sets more than that.
pub(super) fn set_settings<S: RemoteStorage>(
    vol: &Volume<S>,
    new: VersionSettings,
) -> Result<ResponseBody, ErrorBody> {
    let mut rules = vol.version_rules().map_err(core_err)?;
    apply(&mut rules, new);
    vol.set_version_rules(&rules).map_err(core_err)?;
    Ok(ResponseBody::Ack)
}

pub(super) fn apply(rules: &mut VersionRules, new: VersionSettings) {
    rules.on = new.on;
    rules.per_file = new.per_file;
    rules.minutes_apart = new.minutes_apart;
    rules.days = new.days;
    // one switch for two types, which may differ: both change only when the switch did
    let temp_moved = new.include_temp == TEMP.iter().any(|e| rules.ignored.contains(*e));
    let temp = TEMP.into_iter().filter(|_| temp_moved);
    let left_out = [(LOG, new.include_log)]
        .into_iter()
        .chain(temp.map(|e| (e, new.include_temp)));
    for (extension, include) in left_out {
        if include {
            rules.ignored.remove(extension);
        } else {
            rules.ignored.insert(extension.to_owned());
        }
    }
}

/// Where the pages of the list being read start, by their offset: after the last entry of the page
/// before, as (when it was kept, id). The window asks by offset, and the list may have changed
/// since, so a place counted from the top would repeat entries or pass over them.
pub(super) type Walk = BTreeMap<u64, (i64, u64)>;

/// The page of the versions the window calls `offset`, read off the async thread.
pub(super) async fn list<S: RemoteStorage>(
    vol: Volume<S>,
    walks: &Mutex<BTreeMap<String, Walk>>,
    drive: String,
    offset: u64,
) -> Result<ResponseBody, ErrorBody> {
    let after = {
        let mut walks = lock(walks);
        // the first page starts a walk afresh
        if offset == 0 {
            walks.remove(&drive);
        }
        walks
            .get(&drive)
            .and_then(|walk| walk.get(&offset).copied())
    };
    let skip = if after.is_some() { 0 } else { offset };
    let (entries, total, older) =
        tokio::task::spawn_blocking(move || vol.version_page(after, skip, VERSIONS_PAGE))
            .await
            .map_err(|e| err(ErrorCode::Internal, e.to_string()))?
            .map_err(core_err)?;
    if let Some(last) = entries.last() {
        lock(walks).entry(drive).or_default().insert(
            offset.saturating_add(VERSIONS_PAGE as u64),
            (last.saved_ms, last.id),
        );
    }
    let total = shown_total(total, offset, entries.len(), older);
    Ok(page(entries, total))
}

/// `entries`, which are newest first, as one reply: all of them may not fit in one frame.
pub(super) fn page(entries: Vec<VersionEntry>, total: u64) -> ResponseBody {
    let entries = entries
        .into_iter()
        .take(VERSIONS_PAGE)
        .map(|e| VersionItem {
            id: e.id,
            path: e.path,
            size: e.size,
            saved_ms: e.saved_ms,
            change: e.change,
        })
        .collect();
    ResponseBody::Versions { entries, total }
}

/// The count to send with a page. Entries gone from above it may leave the count short of the ones
/// still below, and the window goes on only while the count says there are more.
pub(super) fn shown_total(total: u64, offset: u64, len: usize, older: bool) -> u64 {
    let through = offset.saturating_add(len as u64);
    if older {
        total.max(through.saturating_add(1))
    } else {
        total
    }
}

pub(super) fn restore<S: RemoteStorage>(
    vol: &Volume<S>,
    id: u64,
) -> Result<ResponseBody, ErrorBody> {
    match vol.restore_version(id) {
        Ok(_) => Ok(ResponseBody::Ack),
        // what the engine answers while the file has changes not yet confirmed
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Err(err(
            ErrorCode::Conflict,
            "this file is still being sent; restore it after the upload ends",
        )),
        Err(e) => Err(core_err(e)),
    }
}
