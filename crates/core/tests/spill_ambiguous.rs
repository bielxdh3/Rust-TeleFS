//! A put that fails after the remote may have accepted the part must keep its journal row,
//! even when the file changed meanwhile: the row is what lets the orphan be found and collected.

mod common;

use common::*;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use telefs_core::error::StorageError;
use telefs_core::storage::{RemoteRef, RemoteStorage, UploadId};
use telefs_core::volume::{UploadOutcome, Volume};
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

fn journal_rows(root: &std::path::Path) -> i64 {
    rusqlite::Connection::open(root.join("catalog.db"))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM upload_attempts", [], |r| r.get(0))
        .unwrap()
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
