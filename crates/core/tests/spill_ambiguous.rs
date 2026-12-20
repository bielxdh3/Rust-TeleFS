//! A put that fails after the remote may have accepted the part must keep its journal row,
//! even when the file changed meanwhile: the row is what lets the orphan be found and collected.

mod common;

use common::*;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use telefs_core::error::{ErrorKind, StorageError};
use telefs_core::storage::{MemoryStorage, RemoteRef, RemoteStorage, UploadId};
use telefs_core::volume::{ImportOptions, UploadOutcome, Volume};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::Notify;

/// Accepts every part by identity. The first call reads the whole stream, accepts the part,
/// then waits for `release` and reports a transient error (the answer was lost).
#[derive(Default)]
struct LostAnswer {
    accepted: Mutex<HashMap<UploadId, RemoteRef>>,
    deleted: Mutex<Vec<RemoteRef>>,
    stored: Mutex<HashMap<String, Vec<u8>>>,
    calls: Mutex<u32>,
    entered: Notify,
    release: Notify,
    /// Fail before reading any byte instead of losing the answer after the full stream.
    fail_before_reading: bool,
    /// How many lookups of an identity fail transiently before one answers.
    lookups_to_fail: Mutex<u32>,
    /// Every lookup of an identity, answered or not.
    lookups: Mutex<u32>,
}

impl RemoteStorage for LostAnswer {
    async fn put_part<R: AsyncRead + Send + Unpin>(
        &self,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        let id = UploadId::new_random().map_err(|e| StorageError::permanent(e.to_string()))?;
        self.put_part_with_id(id, len, data).await
    }

    async fn put_part_with_id<R: AsyncRead + Send + Unpin>(
        &self,
        id: UploadId,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        let first = {
            let mut calls = self.calls.lock().unwrap();
            *calls += 1;
            *calls == 1
        };
        if first && self.fail_before_reading {
            self.entered.notify_one();
            self.release.notified().await;
            return Err(StorageError::transient("connection refused before sending"));
        }
        let mut bytes = Vec::new();
        data.take(len)
            .read_to_end(&mut bytes)
            .await
            .map_err(|e| StorageError::transient(e.to_string()))?;
        if bytes.len() as u64 != len {
            return Err(StorageError::permanent("short stream"));
        }
        let remote = {
            let mut accepted = self.accepted.lock().unwrap();
            let n = accepted.len() + 1;
            let remote = accepted
                .entry(id)
                .or_insert_with(|| RemoteRef(format!("accepted-{n}")))
                .clone();
            self.stored
                .lock()
                .unwrap()
                .entry(remote.0.clone())
                .or_insert(bytes);
            remote
        };
        if first {
            self.entered.notify_one();
            self.release.notified().await;
            return Err(StorageError::transient("response lost after remote accept"));
        }
        Ok(remote)
    }

    async fn resolve_part_upload(&self, id: UploadId) -> Result<Option<RemoteRef>, StorageError> {
        *self.lookups.lock().unwrap() += 1;
        {
            let mut left = self.lookups_to_fail.lock().unwrap();
            if *left > 0 {
                *left -= 1;
                return Err(StorageError::transient("lookup unavailable"));
            }
        }
        Ok(self.accepted.lock().unwrap().get(&id).cloned())
    }

    async fn get_range(
        &self,
        r: &RemoteRef,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>, StorageError> {
        let stored = self.stored.lock().unwrap();
        let data = stored
            .get(&r.0)
            .ok_or_else(|| StorageError::permanent("part not found"))?;
        Ok(data[offset as usize..(offset + len) as usize].to_vec())
    }

    async fn delete(&self, remote: &RemoteRef) -> Result<(), StorageError> {
        self.deleted.lock().unwrap().push(remote.clone());
        self.accepted
            .lock()
            .unwrap()
            .retain(|_, accepted| accepted != remote);
        Ok(())
    }
}

/// Records the route of every put, then lets the wrapped remote take it.
struct Routed {
    inner: LostAnswer,
    /// The route of every put, in order: `None` for the default route.
    routes: Mutex<Vec<Option<String>>>,
}

impl RemoteStorage for Routed {
    async fn put_part<R: AsyncRead + Send + Unpin>(
        &self,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        self.inner.put_part(len, data).await
    }

    async fn put_part_with_id<R: AsyncRead + Send + Unpin>(
        &self,
        id: UploadId,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        self.routes.lock().unwrap().push(None);
        self.inner.put_part_with_id(id, len, data).await
    }

    async fn put_part_with_id_to<R: AsyncRead + Send + Unpin>(
        &self,
        namespace: Option<String>,
        id: UploadId,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        self.routes.lock().unwrap().push(namespace);
        self.inner.put_part_with_id(id, len, data).await
    }

    async fn resolve_part_upload(&self, id: UploadId) -> Result<Option<RemoteRef>, StorageError> {
        self.inner.resolve_part_upload(id).await
    }

    async fn get_range(
        &self,
        r: &RemoteRef,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>, StorageError> {
        self.inner.get_range(r, offset, len).await
    }

    async fn delete(&self, remote: &RemoteRef) -> Result<(), StorageError> {
        self.inner.delete(remote).await
    }
}

/// Lets the puts before the `hold_from`th through to an in-memory remote. From then on each put
/// reads its whole part, then waits for the test to release it before the bytes are sent.
struct GatedPuts {
    inner: MemoryStorage,
    puts: Mutex<usize>,
    hold_from: usize,
    entered: Notify,
    release: Notify,
}

impl GatedPuts {
    fn holding_from(hold_from: usize) -> Self {
        Self {
            inner: MemoryStorage::new(),
            puts: Mutex::new(0),
            hold_from,
            entered: Notify::new(),
            release: Notify::new(),
        }
    }

    async fn gate<R: AsyncRead + Send + Unpin>(&self, mut data: R) -> Vec<u8> {
        let index = {
            let mut puts = self.puts.lock().unwrap();
            *puts += 1;
            *puts - 1
        };
        let mut bytes = Vec::new();
        data.read_to_end(&mut bytes)
            .await
            .expect("the part is read");
        if index >= self.hold_from {
            self.entered.notify_one();
            self.release.notified().await;
        }
        bytes
    }
}

impl RemoteStorage for GatedPuts {
    async fn put_part<R: AsyncRead + Send + Unpin>(
        &self,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        let bytes = self.gate(data).await;
        self.inner.put_part(len, bytes.as_slice()).await
    }

    async fn put_part_with_id<R: AsyncRead + Send + Unpin>(
        &self,
        id: UploadId,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        let bytes = self.gate(data).await;
        self.inner.put_part_with_id(id, len, bytes.as_slice()).await
    }

    async fn put_part_with_id_to<R: AsyncRead + Send + Unpin>(
        &self,
        namespace: Option<String>,
        id: UploadId,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        let bytes = self.gate(data).await;
        self.inner
            .put_part_with_id_to(namespace, id, len, bytes.as_slice())
            .await
    }

    async fn resolve_part_upload(&self, id: UploadId) -> Result<Option<RemoteRef>, StorageError> {
        self.inner.resolve_part_upload(id).await
    }

    async fn get_range(
        &self,
        r: &RemoteRef,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>, StorageError> {
        self.inner.get_range(r, offset, len).await
    }

    async fn delete(&self, remote: &RemoteRef) -> Result<(), StorageError> {
        self.inner.delete(remote).await
    }
}

/// F15: while an import replaces a file, a write or a truncation of that file is refused. Either
/// could be composed with the import's staged parts and published under the file's old content.
/// The import then publishes its own bytes alone, and the file takes writes again afterwards.
#[tokio::test]
async fn a_write_to_a_file_being_imported_is_refused_and_the_import_publishes_alone() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vol");
    let storage = Arc::new(GatedPuts::holding_from(1));
    let vol = Volume::open(&root, storage.clone(), config(1024, 1 << 20)).unwrap();
    let old = pattern(1000);
    let h = vol.create("/f").unwrap();
    vol.write(h, 0, &old).await.unwrap();
    vol.flush(h).unwrap();
    let reports = vol.run_uploads(2).await.unwrap();
    assert!(
        reports
            .iter()
            .all(|r| r.outcome == UploadOutcome::Confirmed),
        "{reports:?}"
    );
    vol.close(h).unwrap();
    let new: Vec<u8> = old.iter().map(|b| b.wrapping_add(1)).collect();
    let src = dir.path().join("src.bin");
    std::fs::write(&src, &new).unwrap();
    let replace = ImportOptions {
        replace: true,
        ..ImportOptions::default()
    };
    let importer = {
        let vol = vol.clone();
        let src = src.clone();
        tokio::spawn(async move { vol.import_file(&src, "/f", &replace).await })
    };
    tokio::time::timeout(Duration::from_secs(20), storage.entered.notified())
        .await
        .expect("the import's put started");
    let h = vol.open_file("/f").unwrap();
    match vol.write(h, 5, &[0xEE]).await {
        Err(e) => assert_eq!(e.kind(), ErrorKind::AlreadyExists, "a busy file is refused"),
        Ok(()) => panic!("a write to a file being imported was accepted"),
    }
    match vol.truncate(h, 500).await {
        Err(e) => assert_eq!(e.kind(), ErrorKind::AlreadyExists, "a busy file is refused"),
        Ok(()) => panic!("a truncation of a file being imported was accepted"),
    }
    storage.release.notify_one();
    importer.await.unwrap().unwrap();
    assert_eq!(
        vol.read(h, 0, 1000).await.unwrap(),
        new,
        "the file holds the imported bytes only"
    );
    vol.write(h, 5, &[0xEE])
        .await
        .expect("writes are accepted once the import has ended");
}

/// Journal one dispatched part of a publication that has no job, as a superseded write leaves it.
fn journal_an_unmarked_orphan(root: &std::path::Path) {
    let c = rusqlite::Connection::open(root.join("catalog.db")).unwrap();
    let (upload, publication) = (
        UploadId::new_random().unwrap(),
        UploadId::new_random().unwrap(),
    );
    c.execute(
        "INSERT INTO upload_attempts(upload_id, publication_id, node, version, idx, offset, len,
                                     block_size, overhead, dispatched)
         VALUES (?1, ?2, 2, 1, 0, 0, 100, 1024, 0, 1)",
        (
            upload.as_bytes().as_slice(),
            publication.as_bytes().as_slice(),
        ),
    )
    .unwrap();
}

/// M4/F06: a journal row whose marker the remote cannot give stays journaled, and is searched
/// again at its deadline. Searching it at every sweep costs a lookup per channel, forever.
#[tokio::test]
async fn an_unmarked_orphan_is_searched_at_its_deadline_not_at_every_sweep() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vol");
    let storage = Arc::new(LostAnswer::default());
    *storage.lookups_to_fail.lock().unwrap() = u32::MAX;
    let vol = Volume::open(&root, storage.clone(), config(1024, 1 << 20)).unwrap();
    let h = vol.create("/f").unwrap();
    vol.close(h).unwrap();
    journal_an_unmarked_orphan(&root);
    vol.process_deletions(100).await.unwrap();
    assert_eq!(
        *storage.lookups.lock().unwrap(),
        1,
        "the first sweep looks the marker up"
    );
    // a first miss is retried at the next pass, as any transient failure is
    vol.process_deletions(100).await.unwrap();
    let first = *storage.lookups.lock().unwrap();
    assert_eq!(
        first, 2,
        "the retry after a first miss looks the marker up again"
    );
    vol.process_deletions(100).await.unwrap();
    assert_eq!(
        *storage.lookups.lock().unwrap(),
        first,
        "a sweep right after a repeated miss does not look the marker up again"
    );
    assert_eq!(journal_rows(&root), 1, "the unanswered row is kept");
    rusqlite::Connection::open(root.join("catalog.db"))
        .unwrap()
        .execute("UPDATE upload_attempts SET reconcile_at = 0", [])
        .unwrap();
    vol.process_deletions(100).await.unwrap();
    assert_eq!(
        *storage.lookups.lock().unwrap(),
        first + 1,
        "past its deadline the marker is searched again"
    );
    assert_eq!(journal_rows(&root), 1);
}

fn journal_rows(root: &std::path::Path) -> i64 {
    rusqlite::Connection::open(root.join("catalog.db"))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM upload_attempts", [], |r| r.get(0))
        .unwrap()
}

fn staged_rows(root: &std::path::Path) -> i64 {
    rusqlite::Connection::open(root.join("catalog.db"))
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM parts WHERE state = 'staged'",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

/// Reads a part's whole stream, then holds its answer until released: a write can reach those
/// bytes after the last one was read, while the put is still in flight.
#[derive(Default)]
struct HeldAnswer {
    stored: Mutex<HashMap<String, Vec<u8>>>,
    entered: Notify,
    release: Notify,
}

impl RemoteStorage for HeldAnswer {
    async fn put_part<R: AsyncRead + Send + Unpin>(
        &self,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        let id = UploadId::new_random().map_err(|e| StorageError::permanent(e.to_string()))?;
        self.put_part_with_id(id, len, data).await
    }

    async fn put_part_with_id<R: AsyncRead + Send + Unpin>(
        &self,
        _id: UploadId,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        let mut bytes = Vec::new();
        data.take(len)
            .read_to_end(&mut bytes)
            .await
            .map_err(|e| StorageError::transient(e.to_string()))?;
        self.entered.notify_one();
        self.release.notified().await;
        let mut stored = self.stored.lock().unwrap();
        let remote = RemoteRef(format!("held-{}", stored.len() + 1));
        stored.insert(remote.0.clone(), bytes);
        Ok(remote)
    }

    async fn get_range(
        &self,
        r: &RemoteRef,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>, StorageError> {
        let stored = self.stored.lock().unwrap();
        let data = stored
            .get(&r.0)
            .ok_or_else(|| StorageError::permanent("part not found"))?;
        Ok(data[offset as usize..(offset + len) as usize].to_vec())
    }

    async fn delete(&self, remote: &RemoteRef) -> Result<(), StorageError> {
        self.stored.lock().unwrap().remove(&remote.0);
        Ok(())
    }

    /// Nothing is recorded under any identity: a lookup answers "not held".
    async fn resolve_part_upload(&self, _id: UploadId) -> Result<Option<RemoteRef>, StorageError> {
        Ok(None)
    }
}

/// F13: a spill part in flight is not an orphan, even after a write rotated the publication it was
/// cut under: the sweep keeps its journal row until the put settles it.
#[tokio::test]
async fn a_sweep_during_a_spill_keeps_the_journal_row_after_a_write_rotated_the_publication() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vol");
    let storage = Arc::new(HeldAnswer::default());
    let vol = Volume::open(&root, storage.clone(), config(1024, 1 << 20)).unwrap();
    let h = vol.create("/f").unwrap();
    vol.write(h, 0, &pattern(1024)).await.unwrap(); // one complete part
    vol.flush(h).unwrap();
    let uploader = {
        let vol = vol.clone();
        tokio::spawn(async move { vol.process_next().await })
    };
    tokio::time::timeout(Duration::from_secs(20), storage.entered.notified())
        .await
        .expect("the spill's put started");
    vol.write(h, 5, &[0xEE]).await.unwrap(); // rotates the publication the part was cut under
    vol.process_deletions(100).await.unwrap();
    assert_eq!(
        journal_rows(&root),
        1,
        "a sweep took a spill part in flight for an orphan"
    );
    storage.release.notify_one();
    uploader.await.unwrap().unwrap().unwrap();
}

/// F13: a put of an import still in flight is not an orphan. A reconciliation pass during the
/// import must keep its journal row; a row taken for an orphan would let the part be settled as
/// obsolete before the import records it.
#[tokio::test]
async fn a_sweep_during_an_import_keeps_the_journal_row_of_the_part_in_flight() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vol");
    let storage = Arc::new(HeldAnswer::default());
    let vol = Volume::open(&root, storage.clone(), config(1024, 1 << 20)).unwrap();
    let src = dir.path().join("src.bin");
    std::fs::write(&src, pattern(1000)).unwrap();
    let importer = {
        let vol = vol.clone();
        let src = src.clone();
        tokio::spawn(async move { vol.import_file(&src, "/f", &ImportOptions::default()).await })
    };
    tokio::time::timeout(Duration::from_secs(20), storage.entered.notified())
        .await
        .expect("the import's put started");
    vol.process_deletions(100).await.unwrap();
    assert_eq!(
        journal_rows(&root),
        1,
        "a sweep took the import's in-flight part for an orphan"
    );
    storage.release.notify_one();
    importer.await.unwrap().unwrap();
}

/// F14: a put whose bytes were all read is overtaken by a write to them before its answer
/// comes back. The copy is stale: it must not be recorded as staged, where the next upload
/// would take it for the new content.
#[tokio::test]
async fn a_part_overtaken_after_its_last_byte_leaves_no_staged_row() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vol");
    let storage = Arc::new(HeldAnswer::default());
    let vol = Volume::open(&root, storage.clone(), config(1024, 1 << 20)).unwrap();
    let h = vol.create("/f").unwrap();
    vol.write(h, 0, &pattern(500)).await.unwrap();
    vol.flush(h).unwrap();
    let uploader = {
        let vol = vol.clone();
        tokio::spawn(async move { vol.process_next().await })
    };
    tokio::time::timeout(Duration::from_secs(20), storage.entered.notified())
        .await
        .expect("the part was read");
    vol.write(h, 5, &[0xEE]).await.unwrap(); // a byte the part carries is replaced
    storage.release.notify_one();
    let report = uploader.await.unwrap().unwrap().unwrap();
    assert_ne!(report.outcome, UploadOutcome::Confirmed);
    assert_eq!(
        staged_rows(&root),
        0,
        "a copy cut before the write was recorded as staged"
    );
}

/// Upload a one-part file; while its put is held, change the part; then let the put fail.
async fn change_during_failing_put(
    storage: Arc<LostAnswer>,
    root: &std::path::Path,
) -> (Volume<LostAnswer>, telefs_core::volume::Handle) {
    let vol = Volume::open(root, storage.clone(), config(1024, 1 << 20)).unwrap();
    let h = vol.create("/f").unwrap();
    vol.write(h, 0, &pattern(1024)).await.unwrap();
    vol.flush(h).unwrap();
    let uploader = {
        let vol = vol.clone();
        tokio::spawn(async move { vol.process_next().await })
    };
    tokio::time::timeout(Duration::from_secs(20), storage.entered.notified())
        .await
        .expect("the put started");
    vol.write(h, 5, &[0xEE]).await.unwrap();
    storage.release.notify_one();
    let report = uploader.await.unwrap().unwrap().unwrap();
    assert_ne!(report.outcome, UploadOutcome::Confirmed);
    (vol, h)
}

#[tokio::test]
async fn a_lost_answer_keeps_the_journal_after_the_part_changed_and_the_object_is_collected() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vol");
    let storage = Arc::new(LostAnswer::default());
    let (vol, h) = change_during_failing_put(storage.clone(), &root).await;
    assert_eq!(
        journal_rows(&root),
        1,
        "the remote may hold the part: the journal row must survive"
    );

    vol.flush(h).unwrap();
    for _ in 0..4 {
        if vol.process_next().await.unwrap().is_none() {
            break;
        }
    }
    vol.process_deletions(100).await.unwrap();
    assert!(
        !storage.deleted.lock().unwrap().is_empty(),
        "the object accepted for the stale content must be collected"
    );
    assert_eq!(journal_rows(&root), 0, "the row is gone once reconciled");
    let mut fresh = pattern(1024);
    fresh[5] = 0xEE;
    assert_eq!(vol.read(h, 0, 1024).await.unwrap(), fresh);
}

/// M1: a retry of a dispatched part first asks the remote whether it holds the part under its
/// identity. The remote accepted it before the answer was lost, so the bytes are not sent again.
#[tokio::test]
async fn a_dispatched_part_the_remote_holds_is_not_sent_again() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(LostAnswer::default());
    storage.release.notify_one(); // the lost answer is not held back
    let vol = Volume::open(
        &dir.path().join("vol"),
        storage.clone(),
        config(1024, 1 << 20),
    )
    .unwrap();
    let h = vol.create("/f").unwrap();
    vol.write(h, 0, &pattern(1024)).await.unwrap();
    vol.flush(h).unwrap();

    let first = vol.process_next().await.unwrap().unwrap();
    assert_ne!(
        first.outcome,
        UploadOutcome::Confirmed,
        "the answer was lost"
    );
    let sent = *storage.calls.lock().unwrap();

    let retry = vol.process_next().await.unwrap().unwrap();
    assert_eq!(retry.outcome, UploadOutcome::Confirmed);
    assert_eq!(
        *storage.calls.lock().unwrap(),
        sent,
        "the dispatched part was sent again although the remote holds it"
    );
    assert_eq!(vol.read(h, 0, 1024).await.unwrap(), pattern(1024));
}

/// M1 on the upload path: a partial last part is sent by the upload itself. Its answer lost, the
/// retry must not send the bytes again while the remote holds them.
#[tokio::test]
async fn a_dispatched_tail_part_the_remote_holds_is_not_sent_again() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(LostAnswer::default());
    storage.release.notify_one();
    let vol = Volume::open(
        &dir.path().join("vol"),
        storage.clone(),
        config(1024, 1 << 20),
    )
    .unwrap();
    let h = vol.create("/f").unwrap();
    vol.write(h, 0, &pattern(1000)).await.unwrap();
    vol.flush(h).unwrap();

    let first = vol.process_next().await.unwrap().unwrap();
    assert_ne!(
        first.outcome,
        UploadOutcome::Confirmed,
        "the answer was lost"
    );
    let sent = *storage.calls.lock().unwrap();

    let retry = vol.process_next().await.unwrap().unwrap();
    assert_eq!(retry.outcome, UploadOutcome::Confirmed);
    assert_eq!(
        *storage.calls.lock().unwrap(),
        sent,
        "the dispatched tail was sent again although the remote holds it"
    );
    assert_eq!(vol.read(h, 0, 1000).await.unwrap(), pattern(1000));
}

/// F05: a dispatched part whose geometry changed is sent again under the route of its file's
/// folder, as the first put was. The default route is another channel, so a put there would
/// land outside the folder.
#[tokio::test]
async fn a_dispatched_part_of_another_geometry_is_sent_under_its_folders_route() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vol");
    let storage = Arc::new(Routed {
        inner: LostAnswer {
            fail_before_reading: true,
            ..Default::default()
        },
        routes: Mutex::default(),
    });
    storage.inner.release.notify_one();
    let vol = Volume::open(&root, storage.clone(), config(1024, 1 << 20)).unwrap();
    vol.mkdir("/dir").unwrap();
    let h = vol.create("/dir/f").unwrap();
    vol.write(h, 0, &pattern(1000)).await.unwrap();
    vol.flush(h).unwrap();
    let first = vol.process_next().await.unwrap().unwrap();
    assert_ne!(
        first.outcome,
        UploadOutcome::Confirmed,
        "the first put failed"
    );
    drop(vol);

    // The part size changes between the runs, so the dispatched part no longer matches the plan.
    let vol = Volume::open(&root, storage.clone(), config(512, 1 << 20)).unwrap();
    let retry = vol.process_next().await.unwrap().unwrap();
    assert_eq!(retry.outcome, UploadOutcome::Confirmed);
    let h = vol.open_file("/dir/f").unwrap();
    assert_eq!(vol.read(h, 0, 1000).await.unwrap(), pattern(1000));

    let routes = storage.routes.lock().unwrap().clone();
    let folder = routes.first().cloned().flatten();
    assert!(
        folder.is_some(),
        "a file in a folder is put under the folder's route"
    );
    assert!(
        routes.iter().all(|r| *r == folder),
        "a put went to another route than the folder's: {routes:?}"
    );
}

/// A backend that cannot find a part by a plain lookup ("not searchable yet", as the Telegram
/// adapter reports it). Its first send fails before the remote takes the part, so nothing is
/// published; only the settled lookup, which waits out the backend's own search window, reports
/// the part as absent.
#[derive(Default)]
struct SearchLags {
    inner: MemoryStorage,
    sends: Mutex<u32>,
}

impl RemoteStorage for SearchLags {
    fn max_part_size(&self) -> u64 {
        self.inner.max_part_size()
    }

    async fn put_part<R: AsyncRead + Send + Unpin>(
        &self,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        self.inner.put_part(len, data).await
    }

    async fn put_part_with_id<R: AsyncRead + Send + Unpin>(
        &self,
        id: UploadId,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        self.inner.put_part_with_id(id, len, data).await
    }

    async fn put_part_with_id_to<R: AsyncRead + Send + Unpin>(
        &self,
        namespace: Option<String>,
        id: UploadId,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        let first = {
            let mut sends = self.sends.lock().unwrap();
            *sends += 1;
            *sends == 1
        };
        if first {
            return Err(StorageError::transient(
                "the send failed before the remote took it",
            ));
        }
        self.inner
            .put_part_with_id_to(namespace, id, len, data)
            .await
    }

    async fn resolve_part_upload(&self, _id: UploadId) -> Result<Option<RemoteRef>, StorageError> {
        Err(StorageError::transient(
            "upload marker is not searchable yet",
        ))
    }

    async fn settle_part_upload(&self, _id: UploadId) -> Result<Option<RemoteRef>, StorageError> {
        // the search window has passed without a match: the part is absent
        Ok(None)
    }

    async fn get_range(
        &self,
        r: &RemoteRef,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>, StorageError> {
        self.inner.get_range(r, offset, len).await
    }

    async fn delete(&self, remote: &RemoteRef) -> Result<(), StorageError> {
        self.inner.delete(remote).await
    }
}

/// A part whose send failed before the remote took it is not published, so a later pass must
/// send it again once the backend has searched through its own window and found nothing.
#[tokio::test]
async fn a_part_the_remote_never_took_is_sent_again_once_its_search_settles_it_absent() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(SearchLags::default());
    let vol = Volume::open(
        &dir.path().join("vol"),
        storage.clone(),
        config(1024, 1 << 20),
    )
    .unwrap();
    let h = vol.create("/f").unwrap();
    vol.write(h, 0, &pattern(1024)).await.unwrap();
    vol.flush(h).unwrap();

    let mut confirmed = false;
    for _ in 0..8 {
        if let Some(report) = vol.process_next().await.unwrap()
            && report.outcome == UploadOutcome::Confirmed
        {
            confirmed = true;
            break;
        }
    }
    assert!(confirmed, "an absent part was never sent again");
    assert_eq!(
        *storage.sends.lock().unwrap(),
        2,
        "one failed send and one resend"
    );
}

/// M1: a lookup that cannot answer yet must not lead to sending the bytes again. The attempt
/// stays dispatched, and a later pass asks again and settles the part.
#[tokio::test]
async fn an_unanswered_lookup_sends_nothing_and_a_later_pass_settles_the_part() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(LostAnswer::default());
    storage.release.notify_one();
    *storage.lookups_to_fail.lock().unwrap() = 1;
    let vol = Volume::open(
        &dir.path().join("vol"),
        storage.clone(),
        config(1024, 1 << 20),
    )
    .unwrap();
    let h = vol.create("/f").unwrap();
    vol.write(h, 0, &pattern(1024)).await.unwrap();
    vol.flush(h).unwrap();

    let first = vol.process_next().await.unwrap().unwrap();
    assert_ne!(
        first.outcome,
        UploadOutcome::Confirmed,
        "the answer was lost"
    );
    let sent = *storage.calls.lock().unwrap();

    let unanswered = vol.process_next().await.unwrap().unwrap();
    assert_ne!(
        unanswered.outcome,
        UploadOutcome::Confirmed,
        "no answer yet"
    );
    assert_eq!(
        *storage.calls.lock().unwrap(),
        sent,
        "bytes were sent while the remote could not say whether it holds them"
    );

    let settled = vol.process_next().await.unwrap().unwrap();
    assert_eq!(settled.outcome, UploadOutcome::Confirmed);
    assert_eq!(*storage.calls.lock().unwrap(), sent);
    assert_eq!(vol.read(h, 0, 1024).await.unwrap(), pattern(1024));
}

#[tokio::test]
async fn a_failure_before_any_byte_was_sent_drops_the_journal_after_the_part_changed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vol");
    let storage = Arc::new(LostAnswer {
        fail_before_reading: true,
        ..LostAnswer::default()
    });
    let _kept = change_during_failing_put(storage.clone(), &root).await;
    assert_eq!(
        journal_rows(&root),
        0,
        "nothing was sent, so nothing can be orphaned"
    );
}
