//! Quiescing a volume (F31): a read or a writer that waits on a remote which never answers must
//! end once the volume is quiesced, and the dirty data it was working on must survive.

mod common;

use common::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;
use telefs_core::error::{CoreError, StorageError};
use telefs_core::storage::{MemoryStorage, RemoteRef, RemoteStorage, UploadId};
use telefs_core::volume::{UploadOutcome, Volume};
use tokio::io::AsyncRead;

/// `MemoryStorage` with switches the tests flip. Puts can fail (the network is down) or hang
/// (the answer never comes); reads can hang. Every hanging call is counted, so a test knows the
/// volume is waiting on the remote before it quiesces.
#[derive(Default)]
struct Switchable {
    inner: MemoryStorage,
    fail_puts: AtomicBool,
    hang_puts: AtomicBool,
    hang_reads: AtomicBool,
    parked: AtomicU32,
}

impl Switchable {
    fn parked_calls(&self) -> u32 {
        self.parked.load(Ordering::SeqCst)
    }

    async fn before_put(&self) -> Result<(), StorageError> {
        if self.fail_puts.load(Ordering::SeqCst) {
            return Err(StorageError::transient("network down"));
        }
        if self.hang_puts.load(Ordering::SeqCst) {
            self.parked.fetch_add(1, Ordering::SeqCst);
            std::future::pending::<()>().await;
        }
        Ok(())
    }
}

impl RemoteStorage for Switchable {
    fn max_part_size(&self) -> u64 {
        self.inner.max_part_size()
    }

    async fn put_part<R: AsyncRead + Send + Unpin>(
        &self,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        self.before_put().await?;
        self.inner.put_part(len, data).await
    }

    async fn put_part_with_id<R: AsyncRead + Send + Unpin>(
        &self,
        id: UploadId,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        self.before_put().await?;
        self.inner.put_part_with_id(id, len, data).await
    }

    async fn put_part_with_id_to<R: AsyncRead + Send + Unpin>(
        &self,
        namespace: Option<String>,
        id: UploadId,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        self.before_put().await?;
        self.inner
            .put_part_with_id_to(namespace, id, len, data)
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
        if self.hang_reads.load(Ordering::SeqCst) {
            self.parked.fetch_add(1, Ordering::SeqCst);
            std::future::pending::<()>().await;
        }
        self.inner.get_range(r, offset, len).await
    }

    async fn delete(&self, r: &RemoteRef) -> Result<(), StorageError> {
        self.inner.delete(r).await
    }
}

fn open(
    root: &std::path::Path,
    storage: &Arc<Switchable>,
    cfg: &telefs_core::volume::VolumeConfig,
) -> Volume<Switchable> {
    Volume::open(root, storage.clone(), cfg.clone()).unwrap()
}

/// Every queued upload is confirmed by the remote.
async fn upload_all(vol: &Volume<Switchable>) {
    let reports = vol.run_uploads(2).await.unwrap();
    assert!(
        reports
            .iter()
            .all(|r| r.outcome == UploadOutcome::Confirmed),
        "{reports:?}"
    );
}

/// Drop the cached file contents, so every read has to come from the remote.
fn empty_cache(root: &std::path::Path) {
    for e in std::fs::read_dir(root.join("cache")).unwrap() {
        std::fs::remove_file(e.unwrap().path()).unwrap();
    }
}

/// A writer waiting for room gives up with `Cancelled` once the volume is quiesced, and the
/// bytes queued for upload survive the restart that follows.
#[tokio::test]
async fn quiesce_releases_a_writer_waiting_for_room_and_keeps_its_dirty_data() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vol");
    let storage = Arc::new(Switchable::default());
    let mut cfg = config(2048, 1 << 20);
    cfg.staging_limit = Some(4096);
    cfg.stall_timeout = Duration::from_secs(60);
    let vol = open(&root, &storage, &cfg);

    let a = pattern(2048);
    let ha = vol.create("/a").unwrap();
    vol.write(ha, 0, &a).await.unwrap();
    vol.flush(ha).unwrap(); // durable on disk, queued for upload

    storage.fail_puts.store(true, Ordering::SeqCst);
    let hb = vol.create("/b").unwrap();
    let big = pattern(8192);
    let (res, ()) = tokio::join!(
        tokio::time::timeout(Duration::from_secs(5), vol.write(hb, 0, &big)),
        async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            vol.quiesce();
        },
    );
    match res {
        Ok(Err(CoreError::Cancelled)) => {}
        Ok(other) => panic!("the writer must end with Cancelled once quiesced, got {other:?}"),
        Err(_) => panic!("the writer was still waiting for room 5 s after quiesce"),
    }
    drop(vol);

    storage.fail_puts.store(false, Ordering::SeqCst);
    let vol = open(&root, &storage, &cfg);
    upload_all(&vol).await;
    let ha = vol.open_file("/a").unwrap();
    assert_eq!(
        vol.read(ha, 0, a.len()).await.unwrap(),
        a,
        "file a lost its bytes"
    );
}

/// A read waiting on a remote that never answers ends with `Cancelled` once the volume is
/// quiesced.
#[tokio::test]
async fn quiesce_releases_a_read_waiting_on_a_remote_that_never_answers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vol");
    let storage = Arc::new(Switchable::default());
    let mut cfg = config(1024, 1 << 20);
    cfg.read_cache = false;
    let vol = open(&root, &storage, &cfg);
    let h = vol.create("/a").unwrap();
    vol.write(h, 0, &pattern(1024)).await.unwrap();
    vol.flush(h).unwrap();
    upload_all(&vol).await;
    drop(vol);
    empty_cache(&root);
    let vol = open(&root, &storage, &cfg);
    let h = vol.open_file("/a").unwrap();

    storage.hang_reads.store(true, Ordering::SeqCst);
    let (res, ()) = tokio::join!(
        tokio::time::timeout(Duration::from_secs(5), vol.read(h, 0, 1024)),
        async {
            wait_until(|| storage.parked_calls() > 0).await;
            vol.quiesce();
        },
    );
    match res {
        Ok(Err(CoreError::Cancelled)) => {}
        Ok(other) => panic!("the read must end with Cancelled once quiesced, got {other:?}"),
        Err(_) => panic!("the read was still waiting for the remote 5 s after quiesce"),
    }
}

/// Once quiesced, a read, a write and a truncate fail at once, while flush and close still work,
/// so the caller can persist what is in RAM before it cancels the shared storage.
#[tokio::test]
async fn after_quiesce_new_reads_and_writes_fail_at_once_and_flush_still_works() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(Switchable::default());
    let vol = open(&dir.path().join("vol"), &storage, &config(1024, 1 << 20));
    let h = vol.create("/a").unwrap();
    vol.write(h, 0, &pattern(1024)).await.unwrap();
    vol.flush(h).unwrap();
    upload_all(&vol).await;

    vol.quiesce();
    let prompt = Duration::from_secs(1);
    let read = tokio::time::timeout(prompt, vol.read(h, 0, 1024))
        .await
        .map(|r| r.map(|data| data.len()));
    assert!(
        matches!(read, Ok(Err(CoreError::Cancelled))),
        "a read after quiesce: {read:?}"
    );
    let write = tokio::time::timeout(prompt, vol.write(h, 0, &pattern(16))).await;
    assert!(
        matches!(write, Ok(Err(CoreError::Cancelled))),
        "a write after quiesce: {write:?}"
    );
    let truncate = tokio::time::timeout(prompt, vol.truncate(h, 10)).await;
    assert!(
        matches!(truncate, Ok(Err(CoreError::Cancelled))),
        "a truncate after quiesce: {truncate:?}"
    );
    vol.flush(h)
        .expect("flush of a clean file still works after quiesce");
    vol.close(h).expect("close still works after quiesce");
}

/// A writer waiting for a part the remote never answers ends with `Cancelled` once the volume
/// is quiesced. The part itself stays on the network until the caller stops the uploads.
#[tokio::test]
async fn quiesce_releases_a_writer_waiting_on_a_part_the_remote_never_answers() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(Switchable::default());
    let mut cfg = config(2048, 1 << 20);
    cfg.staging_limit = Some(4096);
    cfg.stall_timeout = Duration::from_secs(60);
    let vol = open(&dir.path().join("vol"), &storage, &cfg);
    let h = vol.create("/b").unwrap();
    // the first part fills the staging area, so the next write has to send it to make room
    vol.write(h, 0, &pattern(2048)).await.unwrap();
    storage.hang_puts.store(true, Ordering::SeqCst);

    let next = pattern(4096);
    let (res, ()) = tokio::join!(
        tokio::time::timeout(Duration::from_secs(5), vol.write(h, 2048, &next)),
        async {
            wait_until(|| storage.parked_calls() > 0).await;
            vol.quiesce();
        },
    );
    match res {
        Ok(Err(CoreError::Cancelled)) => {}
        Ok(other) => panic!("the writer must end with Cancelled once quiesced, got {other:?}"),
        Err(_) => panic!("the writer was still waiting for its part 5 s after quiesce"),
    }
    vol.stop_part_uploads(Duration::from_millis(10)).await;
}

/// A writer waiting for the node's upload lock, which an upload of the same file holds while its
/// remote never answers, ends with `Cancelled` once the volume is quiesced.
#[tokio::test]
async fn quiesce_releases_a_writer_waiting_for_an_upload_of_its_file_that_never_answers() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(Switchable::default());
    let mut cfg = config(2048, 1 << 20);
    cfg.staging_limit = Some(4096);
    cfg.stall_timeout = Duration::from_secs(60);
    let vol = open(&dir.path().join("vol"), &storage, &cfg);
    let h = vol.create("/c").unwrap();
    vol.write(h, 0, &pattern(2048)).await.unwrap();
    vol.flush(h).unwrap();
    storage.hang_puts.store(true, Ordering::SeqCst);

    // the upload takes the node's upload lock first and then waits for its put
    let uploader = {
        let vol = vol.clone();
        tokio::spawn(async move { vol.process_next().await })
    };
    wait_until(|| storage.parked_calls() > 0).await;

    let next = pattern(4096);
    let (res, ()) = tokio::join!(
        tokio::time::timeout(Duration::from_secs(5), vol.write(h, 2048, &next)),
        async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            vol.quiesce();
        },
    );
    uploader.abort();
    match res {
        Ok(Err(CoreError::Cancelled)) => {}
        Ok(other) => panic!("the writer must end with Cancelled once quiesced, got {other:?}"),
        Err(_) => panic!("the writer was still waiting for the upload lock 5 s after quiesce"),
    }
}
