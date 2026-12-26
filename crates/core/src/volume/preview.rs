//! Thumbnail and icon cache: the blocks Explorer asks for to draw a file (the start of photos,
//! videos and documents; a program's headers and icon resources), kept on disk apart from the
//! read cache and filled in the background.
//!
//! An entry is named after the block's verified hash, so it can never be stale: changed content
//! has another hash. That hash covers the stored bytes, so on an encrypted drive the name also
//! carries the hash of the plaintext kept here (`stored.plain`), to detect a damaged entry. Nothing is evicted to make room; entries of content that no longer exists
//! are removed at the next preload pass, and preloading stops when the cache is full.

use super::{PartRec, Volume, lock, parts_in};
use crate::cache::FreeSpace;
use crate::catalog::NodeId;
use crate::error::Result;
use crate::storage::RemoteStorage;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;
use tokio_util::sync::CancellationToken;

/// Folder of this cache inside the drive's cache folder.
pub(crate) const PREVIEW_DIR: &str = "previews";
/// How much of the start of a media file or document is preloaded.
const HEAD_BYTES: u64 = 1 << 20;
/// Most icon data preloaded for one program (its headers come on top).
const ICON_BYTES: u64 = 4 << 20;
/// A pass gives up after this many files in a row fail (the network is probably down).
const MAX_FAILURES: u32 = 3;

const MEDIA: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "bmp", "webp", "heic", "tif", "tiff", "mp4", "m4v", "mov", "mkv",
    "avi", "webm", "wmv", "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp",
];

pub(super) struct Previews {
    dir: PathBuf,
    limit: u64,
    reserve: Option<(u8, FreeSpace)>,
    /// Every stored entry, by the block's hash.
    entries: Mutex<HashMap<String, Entry>>,
    /// Files (node, version) already preloaded in this session.
    done: Mutex<HashSet<(NodeId, u64)>>,
}

struct Entry {
    len: u64,
    /// Hash of the file's bytes, when it is not the block's hash (encrypted drives).
    check: Option<blake3::Hash>,
}

fn file_name(key: &str, check: Option<blake3::Hash>) -> String {
    check.map_or_else(|| key.to_owned(), |c| format!("{key}.{}", c.to_hex()))
}

impl Previews {
    /// `limit` 0 turns the cache off and deletes what it held. A lowered limit drops entries.
    pub(super) fn open(dir: PathBuf, limit: u64, reserve: Option<(u8, FreeSpace)>) -> Result<Self> {
        let mut entries = HashMap::new();
        if limit == 0 {
            match std::fs::remove_dir_all(&dir) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        } else {
            std::fs::create_dir_all(&dir)?;
            let mut total = 0;
            for item in std::fs::read_dir(&dir)? {
                let item = item?;
                let len = item.metadata()?.len();
                let name = item.file_name().into_string().unwrap_or_default();
                // a `.tmp` file is a write cut short
                if name.ends_with(".tmp") || total + len > limit {
                    std::fs::remove_file(item.path())?;
                } else {
                    total += len;
                    let (key, check) = match name.split_once('.') {
                        Some((key, check)) => (key, blake3::Hash::from_hex(check).ok()),
                        None => (name.as_str(), None),
                    };
                    let entry = Entry { len, check };
                    if let Some(old) = entries.insert(key.to_owned(), entry) {
                        total -= old.len;
                        std::fs::remove_file(dir.join(file_name(key, old.check)))?;
                    }
                }
            }
        }
        Ok(Self {
            dir,
            limit,
            reserve,
            entries: Mutex::new(entries),
            done: Mutex::default(),
        })
    }

    fn contains(&self, key: &str) -> bool {
        lock(&self.entries).contains_key(key)
    }

    fn get(&self, key: &str, hash: &[u8], len: u64) -> Option<Vec<u8>> {
        let check = lock(&self.entries).get(key)?.check;
        let data = std::fs::read(self.dir.join(file_name(key, check))).ok()?;
        let expected = check.as_ref().map_or(hash, |c| c.as_bytes());
        (data.len() as u64 == len && blake3::hash(&data).as_bytes() == expected).then_some(data)
    }

    /// Whether an entry of `len` bytes still fits, within the limit and the disk's reserve.
    fn has_room(&self, key: &str, len: u64) -> bool {
        self.has_room_in(&lock(&self.entries), key, len)
    }

    fn has_room_in(&self, entries: &HashMap<String, Entry>, key: &str, len: u64) -> bool {
        let used: u64 = entries
            .iter()
            .filter(|(k, _)| *k != key)
            .map(|(_, e)| e.len)
            .sum();
        used + len <= self.limit
            && !matches!(&self.reserve, Some((percent, space))
                if space.get().is_some_and(|(free, total)|
                    free.saturating_sub(len) < total / 100 * u64::from(*percent)))
    }

    #[cfg(test)]
    fn put(&self, key: &str, data: &[u8]) -> bool {
        self.put_after_preflight(key, data, || {})
    }

    #[cfg(test)]
    fn put_after_preflight(&self, key: &str, data: &[u8], after_preflight: impl FnOnce()) -> bool {
        self.store(key, None, data, after_preflight)
    }

    /// `false` when there is no room (or the file cannot be written).
    fn store(
        &self,
        key: &str,
        check: Option<blake3::Hash>,
        data: &[u8],
        after_preflight: impl FnOnce(),
    ) -> bool {
        let len = data.len() as u64;
        if !self.has_room(key, len) {
            return false;
        }
        after_preflight();
        let mut entries = lock(&self.entries);
        if !self.has_room_in(&entries, key, len) {
            return false;
        }
        let tmp = self.dir.join(format!("{key}.tmp"));
        let stored = std::fs::write(&tmp, data)
            .and_then(|()| std::fs::rename(&tmp, self.dir.join(file_name(key, check))))
            .is_ok();
        if stored {
            let old = entries.insert(key.to_owned(), Entry { len, check });
            if let Some(old) = old.filter(|old| old.check != check) {
                let _ = std::fs::remove_file(self.dir.join(file_name(key, old.check)));
            }
        } else {
            let _ = std::fs::remove_file(tmp);
        }
        stored
    }

    fn retain(&self, live: &HashSet<String>) {
        lock(&self.entries).retain(|key, entry| {
            live.contains(key)
                || std::fs::remove_file(self.dir.join(file_name(key, entry.check))).is_err()
        });
    }
}

fn key(hash: &[u8]) -> Option<String> {
    Some(blake3::Hash::from_slice(hash).ok()?.to_hex().to_string())
}

fn block_key(p: &PartRec, k: u64) -> Option<String> {
    key(p.block_hashes.get(k as usize * 32..(k as usize + 1) * 32)?)
}

fn le16(b: &[u8], at: usize) -> Option<u32> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?).into())
}

fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

impl<S: RemoteStorage> Volume<S> {
    /// Block `k` of `p`, when the preview cache holds it.
    pub(super) fn preview_hit(&self, p: &PartRec, k: u64) -> Option<Vec<u8>> {
        let hash = p.block_hashes.get(k as usize * 32..(k as usize + 1) * 32)?;
        self.inner.previews.get(&key(hash)?, hash, p.block_len(k))
    }

    pub(super) fn preview_has(&self, p: &PartRec, k: u64) -> bool {
        block_key(p, k).is_some_and(|key| self.inner.previews.contains(&key))
    }

    /// One pass over the drive's files, newest first, downloading what is missing from the
    /// thumbnail and icon cache. Stops when the cache is full, when `token` is cancelled, and
    /// while uploads are waiting (they come first).
    pub async fn preload_previews(&self, token: &CancellationToken) -> Result<()> {
        tokio::select! {
            biased;
            () = token.cancelled() => Ok(()),
            () = self.inner.quiesce.cancelled() => Ok(()),
            r = self.preload_pass() => r,
        }
    }

    fn uploads_waiting(&self) -> Result<bool> {
        let q = self.inner.queue.stats()?;
        Ok(q.staged + q.queued + q.uploading > 0)
    }

    async fn preload_pass(&self) -> Result<()> {
        if self.inner.previews.limit == 0 {
            return Ok(());
        }
        let (live, files) = self.inner.db.with(|c| {
            let live: HashSet<String> = c
                .prepare(
                    "SELECT p.block_hashes FROM parts p JOIN nodes n
                       ON n.id = p.node AND n.version = p.version
                     WHERE n.deleted = 0 AND p.state = 'live'",
                )?
                .query_map([], |r| r.get::<_, Vec<u8>>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
                .iter()
                .flat_map(|hashes| hashes.chunks(32).filter_map(key))
                .collect();
            let files: Vec<(i64, String, i64, i64)> = c
                .prepare(
                    "SELECT id, name, version, size FROM nodes
                     WHERE deleted = 0 AND kind = 1 AND version > 0 AND size > 0
                     ORDER BY mtime DESC",
                )?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                .collect::<rusqlite::Result<_>>()?;
            Ok((live, files))
        })?;
        self.inner.previews.retain(&live);
        let current: HashSet<_> = files
            .iter()
            .map(|(id, _, version, _)| (*id as NodeId, *version as u64))
            .collect();
        lock(&self.inner.previews.done).retain(|entry| current.contains(entry));
        let mut failures = 0;
        for (id, name, version, size) in files {
            let (id, version, size) = (id as u64, version as u64, size as u64);
            let ext = name
                .rsplit_once('.')
                .map_or_else(String::new, |(_, e)| e.to_ascii_lowercase());
            let program = ext == "exe";
            if !program && !MEDIA.contains(&ext.as_str()) {
                continue;
            }
            if lock(&self.inner.previews.done).contains(&(id, version)) {
                continue;
            }
            if self.uploads_waiting()? {
                break;
            }
            if self.inner.cache.entry(id)?.is_some_and(|e| e.dirty) {
                continue;
            }
            let outcome = if program {
                self.preload_icon(id, version, size).await
            } else {
                self.preview_range(id, version, size, 0, HEAD_BYTES)
                    .await
                    .map(|head| head.is_some())
            };
            match outcome {
                Ok(true) => {
                    failures = 0;
                    lock(&self.inner.previews.done).insert((id, version));
                }
                Ok(false) => break, // full
                Err(e) => {
                    failures += 1;
                    if failures >= MAX_FAILURES {
                        return Err(e);
                    }
                }
            }
        }
        Ok(())
    }

    /// Bytes `[offset, offset + len)` of the published file, cut at its end, keeping the blocks
    /// they are in. `None` when the cache has no room for one of them.
    async fn preview_range(
        &self,
        id: NodeId,
        version: u64,
        size: u64,
        offset: u64,
        len: u64,
    ) -> Result<Option<Vec<u8>>> {
        let end = size.min(offset.saturating_add(len));
        let mut out = Vec::new();
        if offset >= end {
            return Ok(Some(out));
        }
        let parts = self
            .inner
            .db
            .with(|c| parts_in(c, id, version, "live", offset, end))?;
        for p in parts {
            let (from, to) = (offset.max(p.offset), end.min(p.offset + p.len));
            for k in (from - p.offset) / p.block_size..=(to - 1 - p.offset) / p.block_size {
                let start = p.offset + k * p.block_size;
                let stop = start + p.block_len(k);
                let block = match self.preview_hit(&p, k) {
                    Some(block) => block,
                    None => {
                        let Some(key) = block_key(&p, k) else {
                            return Ok(None);
                        };
                        // ask before downloading: a full cache must not cost any traffic
                        if !self.inner.previews.has_room(&key, p.block_len(k)) {
                            return Ok(None);
                        }
                        let block =
                            match self.read_cached(id, version, (start, stop), start, stop)? {
                                Some(block) => block,
                                None => self.fetch_run(&p, k, k).await?,
                            };
                        let check = (p.overhead > 0).then(|| blake3::hash(&block));
                        if !self.inner.previews.store(&key, check, &block, || {}) {
                            return Ok(None);
                        }
                        block
                    }
                };
                out.extend_from_slice(
                    &block[(from.max(start) - start) as usize..(to.min(stop) - start) as usize],
                );
            }
        }
        Ok(Some(out))
    }

    /// Keep what Explorer reads to show a program's icon: the PE headers, the resource
    /// directory and the icon resources. The file is untrusted, so every count is bounded and a
    /// malformed one is simply left alone. `false` when the cache is full.
    async fn preload_icon(&self, id: NodeId, version: u64, size: u64) -> Result<bool> {
        macro_rules! read {
            ($offset:expr, $len:expr) => {
                match self
                    .preview_range(id, version, size, $offset as u64, $len as u64)
                    .await?
                {
                    Some(bytes) => bytes,
                    None => return Ok(false),
                }
            };
        }
        macro_rules! need {
            ($value:expr) => {
                match $value {
                    Some(value) => value,
                    None => return Ok(true),
                }
            };
        }
        let dos = read!(0, 64);
        if !dos.starts_with(b"MZ") {
            return Ok(true);
        }
        let pe = u64::from(need!(le32(&dos, 0x3c)));
        let header = read!(pe, 24);
        if !header.starts_with(b"PE\0\0") {
            return Ok(true);
        }
        let sections = need!(le16(&header, 6)).min(96);
        let optional_len = u64::from(need!(le16(&header, 20)));
        let optional = read!(pe + 24, optional_len.min(240));
        let directories = match need!(le16(&optional, 0)) {
            0x10b => 96,
            0x20b => 112,
            _ => return Ok(true),
        };
        let resources = need!(le32(&optional, directories + 16));
        let table = read!(pe + 24 + optional_len, sections * 40);
        // File offset of a virtual address.
        let raw = |rva: u32| {
            table.as_chunks::<40>().0.iter().find_map(|s| {
                let (vsize, vaddr) = (le32(s, 8)?, le32(s, 12)?);
                let (rsize, rptr) = (le32(s, 16)?, le32(s, 20)?);
                let delta = rva.checked_sub(vaddr)?;
                (delta < vsize.max(rsize)).then(|| u64::from(rptr) + u64::from(delta))
            })
        };
        let root = need!(raw(resources));
        let mut budget = ICON_BYTES;
        // Directory levels: resource type, then name, then language.
        let mut pending = vec![(0u32, 0u8)];
        let mut visited = 0;
        while let Some((at, level)) = pending.pop() {
            visited += 1;
            if visited > 256 {
                break;
            }
            let dir = read!(root + u64::from(at), 16);
            let count = (need!(le16(&dir, 12)) + need!(le16(&dir, 14))).min(128);
            let entries = read!(root + u64::from(at) + 16, count * 8);
            for entry in entries.as_chunks::<8>().0 {
                let (name, target) = (need!(le32(entry, 0)), need!(le32(entry, 4)));
                // only RT_ICON and RT_GROUP_ICON
                if level == 0 && name != 3 && name != 14 {
                    continue;
                }
                if target & 0x8000_0000 != 0 {
                    if level < 2 {
                        pending.push((target & 0x7fff_ffff, level + 1));
                    }
                    continue;
                }
                let data = read!(root + u64::from(target), 16);
                let (rva, len) = (need!(le32(&data, 0)), u64::from(need!(le32(&data, 4))));
                if let Some(offset) = raw(rva)
                    && len <= budget
                {
                    budget -= len;
                    read!(offset, len);
                }
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::QueueConfig;
    use crate::storage::MemoryStorage;
    use crate::volume::{UploadOutcome, VolumeConfig};
    use std::sync::Arc;
    use std::time::Duration;

    #[tokio::test]
    async fn done_index_keeps_only_live_file_versions() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(MemoryStorage::new());
        let volume = Volume::open(
            &dir.path().join("vol"),
            storage,
            VolumeConfig {
                cache_limit: 1 << 20,
                preview_limit: 1 << 20,
                read_cache: false,
                part_size: 1024,
                block_size: 256,
                queue: QueueConfig {
                    retry_base: Duration::ZERO,
                    max_attempts: 4,
                },
                purge_grace: Duration::ZERO,
                ..VolumeConfig::default()
            },
        )
        .unwrap();
        let handle = volume.create("/photo.jpg").unwrap();
        volume.write(handle, 0, &[1; 512]).await.unwrap();
        volume.flush(handle).unwrap();
        assert_eq!(
            volume.run_uploads(1).await.unwrap()[0].outcome,
            UploadOutcome::Confirmed
        );
        let id = volume.stat("/photo.jpg").unwrap().id;
        let first_version = volume.stat("/photo.jpg").unwrap().version;
        volume
            .preload_previews(&CancellationToken::new())
            .await
            .unwrap();

        volume.write(handle, 0, &[2; 512]).await.unwrap();
        volume.flush(handle).unwrap();
        assert_eq!(
            volume.run_uploads(1).await.unwrap()[0].outcome,
            UploadOutcome::Confirmed
        );
        let current_version = volume.stat("/photo.jpg").unwrap().version;
        assert!(current_version > first_version);
        volume
            .preload_previews(&CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(
            *lock(&volume.inner.previews.done),
            HashSet::from([(id, current_version)])
        );

        volume.delete("/photo.jpg").unwrap();
        volume
            .preload_previews(&CancellationToken::new())
            .await
            .unwrap();
        assert!(lock(&volume.inner.previews.done).is_empty());
    }

    use std::sync::Barrier;

    #[cfg(target_os = "linux")]
    #[test]
    fn failed_preview_write_removes_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let previews = Previews::open(dir.path().join(PREVIEW_DIR), 1, None).unwrap();
        let tmp = previews.dir.join("broken.tmp");
        std::os::unix::fs::symlink("/dev/full", &tmp).unwrap();

        assert!(!previews.put("broken", &[1]));

        assert!(std::fs::symlink_metadata(&tmp).is_err());
        assert!(previews.put("next", &[2]));
    }

    #[test]
    fn failed_preview_rename_removes_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let previews = Previews::open(dir.path().join(PREVIEW_DIR), 1, None).unwrap();
        std::fs::create_dir(previews.dir.join("blocked")).unwrap();
        let tmp = previews.dir.join("blocked.tmp");

        assert!(!previews.put("blocked", &[1]));

        assert!(!tmp.exists());
        assert!(previews.put("next", &[2]));
    }

    #[test]
    fn open_removes_temporary_files_left_by_a_crash() {
        let dir = tempfile::tempdir().unwrap();
        let preview_dir = dir.path().join(PREVIEW_DIR);
        std::fs::create_dir_all(&preview_dir).unwrap();
        let tmp = preview_dir.join("abandoned.tmp");
        std::fs::write(&tmp, [0; 4]).unwrap();

        let previews = Previews::open(preview_dir, 1, None).unwrap();

        assert!(!tmp.exists());
        assert!(previews.put("next", &[2]));
    }

    #[test]
    fn concurrent_puts_do_not_exceed_preview_capacity() {
        let dir = tempfile::tempdir().unwrap();
        let previews = Previews::open(dir.path().join(PREVIEW_DIR), 1, None).unwrap();
        let barrier = Barrier::new(2);

        let (first, second) = std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                previews.put_after_preflight("first", &[1], || {
                    barrier.wait();
                })
            });
            let second = scope.spawn(|| {
                previews.put_after_preflight("second", &[2], || {
                    barrier.wait();
                })
            });
            (first.join().unwrap(), second.join().unwrap())
        });

        assert_eq!(usize::from(first) + usize::from(second), 1);
        assert_eq!(
            lock(&previews.entries).values().map(|e| e.len).sum::<u64>(),
            1
        );
    }
}
