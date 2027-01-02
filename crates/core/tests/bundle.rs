//! Small files bundled into one remote document (issue #35).

mod common;

use common::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use telefs_core::crypto::create_key;
use telefs_core::storage::{Fault, MemoryStorage, Op, RemoteRef, RemoteStorage, UploadId};
use telefs_core::volume::{UploadFileState, UploadOutcome, Volume};
use tokio::io::AsyncRead;
use tokio_util::sync::CancellationToken;

const MIB: u64 = 1 << 20;

/// A volume that bundles files of up to 1 MiB, holding `files` (path, fill byte, length).
async fn bundling(files: &[(&str, u8, usize)]) -> Fx {
    let fx = Fx::new(32 * MIB, 1 << 30);
    fx.vol.set_bundle_limit(MIB);
    fill(&fx, files).await;
    fx
}

async fn fill(fx: &Fx, files: &[(&str, u8, usize)]) {
    for (path, byte, len) in files {
        fx.put_file(path, &vec![*byte; *len]).await;
    }
}

async fn assert_reads(fx: &mut Fx, files: &[(&str, u8, usize)]) {
    fx.vol.clear_read_cache().unwrap();
    for (path, byte, len) in files {
        let h = fx.vol.open_file(path).unwrap();
        assert_eq!(
            fx.vol.read(h, 0, *len).await.unwrap(),
            vec![*byte; *len],
            "{path}"
        );
        fx.vol.close(h).unwrap();
    }
}

const THREE: [(&str, u8, usize); 3] = [("/a", 1, 300), ("/b", 2, 500), ("/c", 3, 700)];

#[tokio::test]
async fn small_files_upload_as_one_document() {
    let mut fx = bundling(&THREE).await;
    let reports = fx.vol.run_uploads(2).await.unwrap();

    assert_eq!(fx.storage.calls(Op::Put), 1);
    assert_eq!(reports.len(), 3);
    assert!(
        reports
            .iter()
            .all(|r| r.outcome == UploadOutcome::Confirmed)
    );
    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
    fx.reopen();
    assert_reads(&mut fx, &THREE).await;
}

#[tokio::test]
async fn without_a_bundle_limit_every_file_is_its_own_document() {
    let fx = Fx::new(32 * MIB, 1 << 30);
    fill(&fx, &THREE).await;
    fx.vol.run_uploads(2).await.unwrap();
    assert_eq!(fx.storage.calls(Op::Put), 3);
}

/// One channel per first-level folder.
#[derive(Default)]
struct PerFolder(MemoryStorage);

impl RemoteStorage for PerFolder {
    async fn put_part<R: AsyncRead + Send + Unpin>(
        &self,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, telefs_core::error::StorageError> {
        self.0.put_part(len, data).await
    }

    async fn get_range(
        &self,
        r: &RemoteRef,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>, telefs_core::error::StorageError> {
        self.0.get_range(r, offset, len).await
    }

    async fn delete(&self, r: &RemoteRef) -> Result<(), telefs_core::error::StorageError> {
        self.0.delete(r).await
    }
}

/// The first-level folder picks the remote channel, so it also separates bundles.
#[tokio::test]
async fn folders_that_upload_to_different_places_get_different_bundles() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(PerFolder::default());
    let vol = Volume::open(dir.path(), storage.clone(), config(32 * MIB, 1 << 30)).unwrap();
    vol.set_bundle_limit(MIB);
    vol.mkdir("/x").unwrap();
    vol.mkdir("/y").unwrap();
    for path in ["/x/1", "/y/1", "/x/2", "/y/2"] {
        let h = vol.create(path).unwrap();
        // distinct contents: identical files would be referenced instead of sent
        vol.write(h, 0, format!("{path:>10}").as_bytes())
            .await
            .unwrap();
        vol.close(h).unwrap();
    }
    vol.run_uploads(1).await.unwrap();
    assert_eq!(storage.0.calls(Op::Put), 2);
}

#[tokio::test]
async fn a_failed_bundle_keeps_every_file_and_is_sent_again() {
    let mut fx = bundling(&THREE).await;
    fx.storage.fail_next(Op::Put, 1, Fault::Transient);
    let reports = fx.vol.run_uploads(1).await.unwrap();
    let count = |o| reports.iter().filter(|r| r.outcome == o).count();
    assert_eq!(count(UploadOutcome::Retry), 3);
    assert_eq!(count(UploadOutcome::Confirmed), 3);
    assert_eq!(fx.storage.calls(Op::Put), 2);
    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
    assert_reads(&mut fx, &THREE).await;
}

/// The remote takes the document and the answer is lost.
#[derive(Default)]
struct LosesOneAnswer {
    inner: MemoryStorage,
    lost: AtomicBool,
    /// Lookups fail while set.
    offline: AtomicBool,
    hold_after_accept: AtomicBool,
    accepted: AtomicBool,
    resume: tokio::sync::Notify,
}

impl RemoteStorage for LosesOneAnswer {
    fn same_destination(&self, _a: Option<&str>, _b: Option<&str>) -> bool {
        true
    }

    async fn put_part<R: AsyncRead + Send + Unpin>(
        &self,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, telefs_core::error::StorageError> {
        self.inner.put_part(len, data).await
    }

    async fn put_part_with_id<R: AsyncRead + Send + Unpin>(
        &self,
        id: UploadId,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, telefs_core::error::StorageError> {
        let remote = self.inner.put_part_with_id(id, len, data).await?;
        if self.hold_after_accept.swap(false, Ordering::SeqCst) {
            self.accepted.store(true, Ordering::SeqCst);
            self.resume.notified().await;
        }
        if !self.lost.swap(true, Ordering::SeqCst) {
            return Err(telefs_core::error::StorageError::transient("answer lost"));
        }
        Ok(remote)
    }

    async fn resolve_part_upload(
        &self,
        id: UploadId,
    ) -> Result<Option<RemoteRef>, telefs_core::error::StorageError> {
        if self.offline.load(Ordering::SeqCst) {
            return Err(telefs_core::error::StorageError::transient("offline"));
        }
        self.inner.resolve_part_upload(id).await
    }

    async fn get_range(
        &self,
        r: &RemoteRef,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>, telefs_core::error::StorageError> {
        self.inner.get_range(r, offset, len).await
    }

    async fn delete(&self, r: &RemoteRef) -> Result<(), telefs_core::error::StorageError> {
        self.inner.delete(r).await
    }
}

#[tokio::test]
async fn a_bundle_the_remote_accepted_is_adopted_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(LosesOneAnswer::default());
    let open = || {
        let vol = Volume::open(dir.path(), storage.clone(), config(32 * MIB, 1 << 30)).unwrap();
        vol.set_bundle_limit(MIB);
        vol
    };
    let vol = open();
    for (path, byte, len) in THREE {
        let h = vol.create(path).unwrap();
        vol.write(h, 0, &vec![byte; len]).await.unwrap();
        vol.flush(h).unwrap();
        vol.close(h).unwrap();
    }
    // the answer is lost and the lookup fails too, until the attempts run out
    storage.offline.store(true, Ordering::SeqCst);
    vol.run_uploads(1).await.unwrap();
    assert!(vol.stats().unwrap().queue.failed > 0);
    drop(vol);

    storage.offline.store(false, Ordering::SeqCst);
    let vol = open();
    vol.retry_failed().unwrap();
    vol.run_uploads(1).await.unwrap();
    assert_eq!(vol.stats().unwrap().queue.pending_bytes, 0);
    assert_eq!(
        storage.inner.calls(Op::Put),
        1,
        "the bytes must not be sent again"
    );
    vol.clear_read_cache().unwrap();
    for (path, byte, len) in THREE {
        let h = vol.open_file(path).unwrap();
        assert_eq!(vol.read(h, 0, len).await.unwrap(), vec![byte; len]);
    }
}

#[tokio::test]
async fn files_changed_or_deleted_while_their_bundle_is_sent_keep_the_newest_state() {
    let fx = bundling(&THREE).await;
    fx.storage.close_gate(Op::Put);
    let vol = fx.vol.clone();
    let uploading = tokio::spawn(async move { vol.run_uploads(1).await });
    wait_until(|| fx.storage.calls(Op::Put) == 1).await;

    let h = fx.vol.open_file("/a").unwrap();
    fx.vol.write(h, 0, &[9; 300]).await.unwrap();
    fx.vol.close(h).unwrap();
    fx.vol.delete("/b").unwrap();
    fx.storage.open_gate(Op::Put);
    uploading.await.unwrap().unwrap();
    fx.vol.run_uploads(1).await.unwrap();

    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
    let mut fx = fx;
    assert_reads(&mut fx, &[("/a", 9, 300), ("/c", 3, 700)]).await;
}

/// The shared document goes only when no member needs it.
#[tokio::test]
async fn a_bundle_is_deleted_with_its_last_member() {
    let fx = bundling(&THREE).await;
    fx.vol.run_uploads(1).await.unwrap();

    for path in ["/a", "/b"] {
        fx.vol.delete(path).unwrap();
    }
    fx.vol.purge_tombstones().unwrap();
    fx.vol.process_deletions(10).await.unwrap();
    assert_eq!(fx.storage.calls(Op::Delete), 0);

    fx.vol.delete("/c").unwrap();
    fx.vol.purge_tombstones().unwrap();
    fx.vol.process_deletions(10).await.unwrap();
    assert_eq!(fx.storage.calls(Op::Delete), 1);
}

#[tokio::test]
async fn encrypted_members_read_back_and_are_not_stored_in_plain() {
    let dir = tempfile::tempdir().unwrap();
    let keys = telefs_core::crypto::MemoryKeyStore::new();
    let kdf = telefs_core::crypto::KdfParams {
        memory_kib: 8,
        iterations: 1,
        parallelism: 1,
    };
    let key = create_key(&keys, "password1", kdf).unwrap();
    let storage = Arc::new(MemoryStorage::new());
    let vol = Volume::open_encrypted(dir.path(), storage.clone(), config(32 * MIB, 1 << 30), &key)
        .unwrap();
    vol.set_bundle_limit(MIB);
    for (path, byte, len) in THREE {
        let h = vol.create(path).unwrap();
        vol.write(h, 0, &vec![byte; len]).await.unwrap();
        vol.flush(h).unwrap();
        vol.close(h).unwrap();
    }
    vol.run_uploads(1).await.unwrap();
    assert_eq!(storage.calls(Op::Put), 1);

    let db = rusqlite::Connection::open(dir.path().join("catalog.db")).unwrap();
    let remote: String = db
        .query_row("SELECT remote_ref FROM parts LIMIT 1", [], |r| r.get(0))
        .unwrap();
    let stored_len: i64 = db
        .query_row("SELECT SUM(len + overhead) FROM parts", [], |r| r.get(0))
        .unwrap();
    let stored = storage
        .get_range(&RemoteRef(remote), 0, stored_len as u64)
        .await
        .unwrap();
    assert!(!stored.windows(16).any(|w| w == [1; 16] || w == [2; 16]));

    vol.clear_read_cache().unwrap();
    for (path, byte, len) in THREE {
        let h = vol.open_file(path).unwrap();
        assert_eq!(vol.read(h, 0, len).await.unwrap(), vec![byte; len]);
    }
}

#[tokio::test]
async fn a_snapshot_carries_offsets_and_no_upload_journal() {
    let fx = bundling(&THREE).await;
    // every attempt fails, so the last bundle's journal rows stay
    fx.storage.fail_next(Op::Put, 4, Fault::Transient);
    fx.vol.run_uploads(1).await.unwrap();
    let dest = fx.dir.path().join("journal.db");
    fx.vol.export_catalog(&dest).unwrap();
    let copy = rusqlite::Connection::open(&dest).unwrap();
    let journal: i64 = copy
        .query_row("SELECT COUNT(*) FROM bundle_members", [], |r| r.get(0))
        .unwrap();
    assert_eq!(journal, 0);

    fx.vol.retry_failed().unwrap();
    fx.vol.run_uploads(1).await.unwrap();
    let dest = fx.dir.path().join("offsets.db");
    fx.vol.export_catalog(&dest).unwrap();
    let copy = rusqlite::Connection::open(&dest).unwrap();
    let offsets: i64 = copy
        .query_row(
            "SELECT COUNT(DISTINCT ref_offset) FROM parts WHERE state = 'live'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(offsets, 3);
}

/// A catalog whose members share one document, each at its own `ref_offset`, reads every file.
#[tokio::test]
async fn members_of_a_bundle_are_read_from_their_offset() {
    let mut fx = Fx::new(1 << 20, 1 << 20);
    fx.put_file("/a.bin", &[1; 300]).await;
    fx.put_file("/b.bin", &[2; 500]).await;
    fx.vol.run_uploads(1).await.unwrap();

    let bundle = [[1u8; 300].as_slice(), [2u8; 500].as_slice()].concat();
    let remote = fx.storage.put_part(800, bundle.as_slice()).await.unwrap();
    let db = rusqlite::Connection::open(fx.root().join("catalog.db")).unwrap();
    for (name, at) in [("a.bin", 0), ("b.bin", 300)] {
        db.execute(
            "UPDATE parts SET remote_ref = ?1, ref_offset = ?2
             WHERE node = (SELECT id FROM nodes WHERE name = ?3)",
            (&remote.0, at, name),
        )
        .unwrap();
    }
    drop(db);
    fx.vol.clear_read_cache().unwrap();
    fx.reopen();

    for (path, byte, len) in [("/a.bin", 1u8, 300), ("/b.bin", 2, 500)] {
        let h = fx.vol.open_file(path).unwrap();
        assert_eq!(
            fx.vol.read(h, 0, len).await.unwrap(),
            vec![byte; len],
            "{path}"
        );
    }
}

/// A later version that keeps a bundled part must keep where it sits in the bundle.
#[tokio::test]
async fn a_reused_part_keeps_its_offset_in_the_bundle() {
    let mut fx = Fx::new(1024, 1 << 20);
    fx.put_file("/a.bin", &[9; 1024]).await;
    fx.vol.run_uploads(1).await.unwrap();

    let bundle = [[0u8; 100].as_slice(), [9u8; 1024].as_slice()].concat();
    let remote = fx.storage.put_part(1124, bundle.as_slice()).await.unwrap();
    let db = rusqlite::Connection::open(fx.root().join("catalog.db")).unwrap();
    db.execute(
        "UPDATE parts SET remote_ref = ?1, ref_offset = 100",
        [&remote.0],
    )
    .unwrap();
    drop(db);
    fx.vol.clear_read_cache().unwrap();
    fx.reopen();

    let h = fx.vol.open_file("/a.bin").unwrap();
    fx.vol.write(h, 1024, &[5; 10]).await.unwrap();
    fx.vol.close(h).unwrap();
    fx.vol.run_uploads(1).await.unwrap();
    fx.vol.clear_read_cache().unwrap();
    fx.reopen();

    let h = fx.vol.open_file("/a.bin").unwrap();
    assert_eq!(fx.vol.read(h, 0, 1024).await.unwrap(), vec![9; 1024]);
}

#[tokio::test]
async fn members_held_in_ram_are_released_once_the_bundle_is_confirmed() {
    let mut cfg = config(32 * MIB, 1 << 30);
    cfg.memory_staging = true;
    cfg.staging_limit = Some(8 * MIB);
    let mut fx = Fx::with_config(cfg);
    fx.vol.set_bundle_limit(MIB);
    fill(&fx, &THREE).await;
    assert!(fx.vol.memory_staging_stats().0 > 0);

    fx.vol.run_uploads(1).await.unwrap();

    assert_eq!(fx.storage.calls(Op::Put), 1);
    assert_eq!(fx.vol.memory_staging_stats().0, 0);
    assert_reads(&mut fx, &THREE).await;
}

/// A full RAM buffer makes the writer drain the queue itself: that bundles too.
#[tokio::test]
async fn a_writer_that_needs_room_sends_bundles() {
    let mut cfg = config(32 * MIB, 1 << 30);
    cfg.memory_staging = true;
    cfg.staging_limit = Some(64 << 10);
    cfg.block_size = 4096;
    let fx = Fx::with_config(cfg);
    fx.vol.set_bundle_limit(MIB);
    for i in 0..100 {
        fx.put_file(&format!("/f{i}"), &[7; 4096]).await;
    }
    let puts = fx.storage.calls(Op::Put);
    assert!(
        puts > 0 && puts <= 20,
        "{puts} documents for 100 small files"
    );
}

/// A send that never answers ends with the attempt budget, as a single part does.
#[tokio::test(start_paused = true)]
async fn a_bundle_send_that_never_answers_is_given_up() {
    let fx = bundling(&THREE).await;
    fx.storage.close_gate(Op::Put);
    let budget = telefs_core::queue::ATTEMPT_BUDGET;

    let reports = tokio::time::timeout(budget * 20, fx.vol.run_uploads(1))
        .await
        .expect("the bundle send was never given up")
        .unwrap();

    assert!(reports.iter().any(|r| r.outcome == UploadOutcome::Failed));
    assert!(
        fx.vol.stats().unwrap().queue.pending_bytes + fx.vol.stats().unwrap().queue.failed_bytes
            > 0
    );
}

async fn put_three<S: RemoteStorage>(vol: &Volume<S>) {
    for (path, byte, len) in THREE {
        let h = vol.create(path).unwrap();
        vol.write(h, 0, &vec![byte; len]).await.unwrap();
        vol.close(h).unwrap();
    }
}

/// A worker cancelled while another bundle is on its way gives up at once and gives its job back.
#[tokio::test]
async fn a_cancelled_bundle_worker_returns_and_leaves_no_job_claimed() {
    let fx = bundling(&THREE).await;
    fx.storage.close_gate(Op::Put);
    let vol = fx.vol.clone();
    let first = tokio::spawn(async move { vol.run_uploads(1).await });
    wait_until(|| fx.storage.calls(Op::Put) == 1).await;
    fx.put_file("/late", &[4; 100]).await;

    let cancel = CancellationToken::new();
    let (vol, token) = (fx.vol.clone(), cancel.clone());
    let second = tokio::spawn(async move { vol.run_uploads_cancellable(1, &token).await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(5), second)
        .await
        .expect("the cancelled worker waited for the other bundle")
        .unwrap()
        .unwrap();

    fx.storage.open_gate(Op::Put);
    first.await.unwrap().unwrap();
    fx.vol.run_uploads(1).await.unwrap();
    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
}

/// Refuses the first send and never answers a lookup.
#[derive(Default)]
struct SilentLookup {
    inner: MemoryStorage,
    asked: AtomicBool,
}

impl RemoteStorage for SilentLookup {
    fn same_destination(&self, _a: Option<&str>, _b: Option<&str>) -> bool {
        true
    }

    async fn put_part<R: AsyncRead + Send + Unpin>(
        &self,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, telefs_core::error::StorageError> {
        self.inner.put_part(len, data).await
    }

    async fn resolve_part_upload(
        &self,
        _id: UploadId,
    ) -> Result<Option<RemoteRef>, telefs_core::error::StorageError> {
        self.asked.store(true, Ordering::SeqCst);
        std::future::pending().await
    }

    async fn get_range(
        &self,
        r: &RemoteRef,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>, telefs_core::error::StorageError> {
        self.inner.get_range(r, offset, len).await
    }

    async fn delete(&self, r: &RemoteRef) -> Result<(), telefs_core::error::StorageError> {
        self.inner.delete(r).await
    }
}

/// A volume with a journaled bundle whose lookup will never answer.
async fn with_a_silent_lookup(dir: &std::path::Path) -> (Volume<SilentLookup>, Arc<SilentLookup>) {
    let storage = Arc::new(SilentLookup::default());
    let vol = Volume::open(dir, storage.clone(), config(32 * MIB, 1 << 30)).unwrap();
    vol.set_bundle_limit(MIB);
    storage.inner.fail_next(Op::Put, 1, Fault::Transient);
    put_three(&vol).await;
    (vol, storage)
}

#[tokio::test(start_paused = true)]
async fn a_bundle_lookup_that_never_answers_is_given_up() {
    let dir = tempfile::tempdir().unwrap();
    let (vol, _) = with_a_silent_lookup(dir.path()).await;
    let budget = telefs_core::queue::ATTEMPT_BUDGET;

    tokio::time::timeout(budget * 40, vol.run_uploads(1))
        .await
        .expect("the lookup was never given up")
        .unwrap();

    assert!(vol.stats().unwrap().queue.failed > 0);
}

#[tokio::test]
async fn cancelling_stops_waiting_for_a_bundle_lookup() {
    let dir = tempfile::tempdir().unwrap();
    let (vol, storage) = with_a_silent_lookup(dir.path()).await;
    let cancel = CancellationToken::new();
    let (worker, token) = (vol.clone(), cancel.clone());
    let run = tokio::spawn(async move { worker.run_uploads_cancellable(1, &token).await });
    wait_until(|| storage.asked.load(Ordering::SeqCst)).await;
    cancel.cancel();

    tokio::time::timeout(Duration::from_secs(5), run)
        .await
        .expect("the cancelled worker waited for the lookup")
        .unwrap()
        .unwrap();
    // nothing stayed claimed: the queue still holds all three
    assert_eq!(vol.stats().unwrap().queue.queued, 3);
}

/// Each sealed member is longer than its plaintext: the document must still fit the remote.
#[tokio::test]
async fn an_encrypted_bundle_stays_within_the_largest_part() {
    const MAX: u64 = 64 << 10;
    let keys = telefs_core::crypto::MemoryKeyStore::new();
    let kdf = telefs_core::crypto::KdfParams {
        memory_kib: 8,
        iterations: 1,
        parallelism: 1,
    };
    let key = create_key(&keys, "password1", kdf).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(MemoryStorage::new());
    storage.set_max_part_size(MAX);
    let mut cfg = config(32 * MIB, 1 << 30);
    cfg.block_size = 4096;
    let vol = Volume::open_encrypted(dir.path(), storage, cfg, &key).unwrap();
    vol.set_bundle_limit(MIB);
    for i in 0..200 {
        let h = vol.create(&format!("/f{i}")).unwrap();
        vol.write(h, 0, &[7; 1000]).await.unwrap();
        vol.close(h).unwrap();
    }

    vol.run_uploads(1).await.unwrap();

    let db = rusqlite::Connection::open(dir.path().join("catalog.db")).unwrap();
    let largest: i64 = db
        .query_row(
            "SELECT MAX(ref_offset + len + overhead) FROM parts",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(largest as u64 <= MAX, "a document of {largest} bytes");
}

/// A copy of a bundled file points at the same member, not at the start of the document.
#[tokio::test]
async fn copies_of_bundled_files_reference_their_member_and_send_nothing() {
    let mut fx = bundling(&THREE).await;
    fx.vol.run_uploads(1).await.unwrap();
    let copies = [("/b2", 2, 500), ("/c2", 3, 700)];
    fill(&fx, &copies).await;

    fx.vol.run_uploads(1).await.unwrap();

    assert_eq!(fx.storage.calls(Op::Put), 1, "a copy was sent again");
    assert_reads(&mut fx, &copies).await;
}

#[tokio::test]
async fn a_paused_file_stays_out_of_the_bundle_until_resumed() {
    let mut fx = bundling(&THREE).await;
    let paused = fx
        .vol
        .upload_progress(0)
        .unwrap()
        .0
        .into_iter()
        .find(|f| f.path == "/b")
        .unwrap();
    let pause = |on| {
        fx.vol
            .set_upload_paused("/b", paused.node, paused.publication_id, on)
            .unwrap()
    };
    assert!(pause(true));

    fx.vol.run_uploads(1).await.unwrap();

    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 500);
    assert!(pause(false));
    fx.vol.run_uploads(1).await.unwrap();
    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
    assert_reads(&mut fx, &THREE).await;
}

/// The eight workers of a drive gather one bundle at a time instead of claiming a file each.
#[tokio::test]
async fn eight_workers_gather_small_files_into_one_bundle() {
    let fx = bundling(&[]).await;
    for i in 0..40 {
        fx.put_file(&format!("/s{i}"), &[1; 100]).await;
    }
    fx.vol.run_uploads(8).await.unwrap();
    assert_eq!(fx.storage.calls(Op::Put), 1);
}

/// `count` small files in one folder, four to a document, eight remote calls at once.
async fn one_folder_of_bundles(count: usize) -> Fx {
    let mut cfg = config(32 * MIB, 1 << 30);
    cfg.max_remote_concurrency = 8;
    let fx = Fx::with_config(cfg);
    fx.storage.set_max_part_size(4096);
    fx.vol.set_bundle_limit(1024);
    for i in 0..count {
        let mut data = vec![0; 1024];
        data[..8].copy_from_slice(&(i as u64).to_le_bytes());
        fx.put_file(&format!("/f{i:03}"), &data).await;
    }
    fx
}

fn journaled(fx: &Fx) -> i64 {
    let db = rusqlite::Connection::open(fx.dir.path().join("vol").join("catalog.db")).unwrap();
    db.query_row("SELECT COUNT(*) FROM bundle_members", [], |r| r.get(0))
        .unwrap()
}

/// Regression: one document at a time was on the way, however many files waited.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn grouping_keeps_several_documents_of_one_folder_on_the_way() {
    let fx = one_folder_of_bundles(48).await;
    fx.storage.close_gate(Op::Put);
    let worker = fx.vol.clone();
    let uploading = tokio::spawn(async move { worker.run_uploads(8).await });
    wait_until(|| fx.storage.calls(Op::Put) == 8).await;
    tokio::time::sleep(Duration::from_millis(500)).await;

    // bounded: the next group is neither read nor claimed until a document has been sent
    assert_eq!(fx.storage.calls(Op::Put), 8);
    assert!(fx.vol.stats().unwrap().queue.uploading <= 33);
    // a clean-up pass must leave the journals of the sends on the way alone
    assert_eq!(journaled(&fx), 32);
    fx.vol.process_deletions(100).await.unwrap();
    assert_eq!(journaled(&fx), 32);

    fx.storage.open_gate(Op::Put);
    let reports = uploading.await.unwrap().unwrap();
    assert_eq!(reports.len(), 48);
    assert!(
        reports
            .iter()
            .all(|r| r.outcome == UploadOutcome::Confirmed),
        "{reports:?}"
    );
    assert_eq!(fx.storage.calls(Op::Put), 12);
    assert_eq!(journaled(&fx), 0);
}

/// Not a timing gate: the figures go straight to stderr, which the test harness does not hide.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn grouped_upload_figures_with_a_slow_transport() {
    let fx = one_folder_of_bundles(200).await;
    fx.storage.set_latency(Duration::from_millis(200));
    let started = std::time::Instant::now();
    let reports = fx.vol.run_uploads(8).await.unwrap();
    let elapsed = started.elapsed();

    assert_eq!(reports.len(), 200);
    std::io::Write::write_fmt(
        &mut std::io::stderr(),
        format_args!(
            "GROUPING: 200 files of 1 KiB, 200 ms per send: {} documents in {elapsed:?}, peak {} in flight\n",
            fx.storage.calls(Op::Put),
            fx.storage.max_in_flight(Op::Put),
        ),
    )
    .unwrap();
}

/// The bundle buffer is part of the RAM write buffer: writers leave a share of it free, and a
/// bundle is never larger than that share.
#[tokio::test]
async fn a_bundle_buffer_comes_out_of_the_ram_budget() {
    let budget = telefs_core::cache::RamBudget::new(8 * MIB);
    let mut cfg = config(32 * MIB, 1 << 30);
    cfg.memory_staging = true;
    cfg.staging_limit = Some(8 * MIB);
    cfg.ram_budget = Some(budget.clone());
    let mut fx = Fx::with_config(cfg);
    fx.vol.set_bundle_limit(MIB);
    assert_eq!(budget.staging_limit(), 7 * MIB, "writers leave an eighth");
    let files: Vec<String> = (0..40).map(|i| format!("/f{i}")).collect();
    for (i, path) in files.iter().enumerate() {
        fx.put_file(path, &[i as u8; 64 << 10]).await;
    }

    fx.vol.run_uploads(1).await.unwrap();

    let db = rusqlite::Connection::open(fx.root().join("catalog.db")).unwrap();
    let largest: i64 = db
        .query_row("SELECT MAX(ref_offset + len) FROM parts", [], |r| r.get(0))
        .unwrap();
    assert!(largest as u64 <= MIB, "a bundle of {largest} bytes");
    assert!(fx.storage.calls(Op::Put) < 10);
    assert_eq!(budget.used(), 0, "every charge is returned");
    for (i, path) in files.iter().enumerate() {
        assert_reads(&mut fx, &[(path.as_str(), i as u8, 64 << 10)]).await;
    }

    fx.vol.set_bundle_limit(0);
    assert_eq!(budget.staging_limit(), 8 * MIB);
}

/// A full buffer of small files still goes out in bundles.
#[tokio::test]
async fn a_full_shared_ram_budget_still_bundles() {
    let budget = telefs_core::cache::RamBudget::new(MIB);
    let mut cfg = config(32 * MIB, 1 << 30);
    cfg.memory_staging = true;
    cfg.staging_limit = Some(MIB);
    cfg.block_size = 4096;
    cfg.ram_budget = Some(budget);
    let fx = Fx::with_config(cfg);
    fx.vol.set_bundle_limit(MIB);
    for i in 0..600 {
        let mut content = [7; 4096];
        content[..2].copy_from_slice(&(i as u16).to_le_bytes());
        fx.put_file(&format!("/f{i}"), &content).await;
    }
    let puts = fx.storage.calls(Op::Put);
    assert!(
        puts > 0 && puts <= 40,
        "{puts} documents for 600 small files"
    );
}

/// The window shows the files of a bundle as being sent, not as waiting.
#[tokio::test]
async fn files_in_a_bundle_show_as_being_sent_until_it_is_confirmed() {
    let fx = bundling(&THREE).await;
    fx.storage.close_gate(Op::Put);
    let vol = fx.vol.clone();
    let uploading = tokio::spawn(async move { vol.run_uploads(1).await });
    wait_until(|| fx.storage.calls(Op::Put) == 1).await;

    let sending = fx.vol.upload_progress(0).unwrap().0;
    assert_eq!(sending.len(), 3);
    for file in &sending {
        assert_eq!(
            (file.state, file.in_flight_parts, file.confirmed_parts),
            (UploadFileState::Sending, 1, 0),
            "{}",
            file.path
        );
    }

    fx.storage.open_gate(Op::Put);
    uploading.await.unwrap().unwrap();
    for file in fx.vol.upload_progress(0).unwrap().0 {
        assert_eq!(
            (file.in_flight_parts, file.confirmed_parts, file.bytes_sent),
            (0, 1, file.size),
            "{}",
            file.path
        );
    }
}

/// Files still being copied in join the group instead of starting one each.
#[tokio::test(start_paused = true)]
async fn a_small_group_waits_briefly_for_more_files() {
    let fx = bundling(&[("/a", 1, 100), ("/b", 2, 100)]).await;
    fx.vol.set_bundle_wait(Duration::from_millis(200));
    let vol = fx.vol.clone();
    let uploading = tokio::spawn(async move { vol.run_uploads(1).await });
    for (i, path) in ["/c", "/d", "/e"].into_iter().enumerate() {
        tokio::time::sleep(Duration::from_millis(150)).await;
        fx.put_file(path, &[3 + i as u8; 100]).await;
    }
    uploading.await.unwrap().unwrap();

    assert_eq!(fx.storage.calls(Op::Put), 1);
    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
}

/// The wait comes before the bytes that are sent are read: an edit during it goes out once.
#[tokio::test(start_paused = true)]
async fn an_edit_of_the_first_file_during_the_wait_is_sent_in_its_group() {
    let mut fx = bundling(&[]).await;
    let first = fx.put_file("/a", &[1; 100]).await;
    fill(&fx, &[("/b", 2, 100)]).await;
    fx.vol.set_bundle_wait(Duration::from_millis(200));
    let vol = fx.vol.clone();
    let uploading = tokio::spawn(async move { vol.run_uploads(1).await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    fx.vol.write(first, 0, &[9; 100]).await.unwrap();
    fx.vol.flush(first).unwrap();
    uploading.await.unwrap().unwrap();

    assert_eq!(fx.storage.calls(Op::Put), 1);
    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
    assert_reads(&mut fx, &[("/a", 9, 100), ("/b", 2, 100)]).await;
}

/// A steady stream of new files does not hold a group back for ever.
#[tokio::test(start_paused = true)]
async fn the_wait_for_more_files_is_bounded() {
    let fx = bundling(&[("/a", 1, 100), ("/b", 2, 100)]).await;
    fx.vol.set_bundle_wait(Duration::from_millis(200));
    let vol = fx.vol.clone();
    let uploading = tokio::spawn(async move { vol.run_uploads(1).await });
    for i in 0..40u8 {
        tokio::time::sleep(Duration::from_millis(150)).await;
        fx.put_file(&format!("/s{i}"), &[i; 100]).await;
    }
    assert!(
        fx.storage.calls(Op::Put) > 0,
        "nothing was sent in 6 seconds"
    );
    uploading.await.unwrap().unwrap();
}

/// A copy of a file already on the drive is not sent, so it must not wait for a group either.
#[tokio::test(start_paused = true)]
async fn a_copy_of_published_files_does_not_wait_for_a_group() {
    let fx = bundling(&EIGHT).await;
    fx.vol.run_uploads(8).await.unwrap();
    let puts = fx.storage.calls(Op::Put);
    let wait = Duration::from_secs(60);
    fx.vol.set_bundle_wait(wait);
    for (path, byte, len) in &EIGHT {
        fx.put_file(&format!("{path}-copy"), &vec![*byte; *len])
            .await;
    }

    let started = tokio::time::Instant::now();
    let reports = fx.vol.run_uploads(8).await.unwrap();

    let elapsed = started.elapsed();
    assert!(
        elapsed < wait,
        "{elapsed:?} to confirm {} copies",
        EIGHT.len()
    );
    assert_eq!(reports.len(), EIGHT.len());
    assert!(
        reports
            .iter()
            .all(|r| r.outcome == UploadOutcome::Confirmed)
    );
    assert_eq!(fx.storage.calls(Op::Put), puts);
}

const EIGHT: [(&str, u8, usize); 8] = [
    ("/a", 1, 1000),
    ("/b", 2, 1000),
    ("/c", 3, 1000),
    ("/d", 4, 1000),
    ("/e", 5, 1000),
    ("/f", 6, 1000),
    ("/g", 7, 1000),
    ("/h", 8, 1000),
];

/// Delete `paths` and let the uploader collect what that frees.
async fn delete_and_collect(fx: &Fx, paths: &[&str]) {
    for path in paths {
        fx.vol.delete(path).unwrap();
    }
    fx.vol.purge_tombstones().unwrap();
    for _ in 0..3 {
        fx.vol.process_deletions(10).await.unwrap();
    }
}

#[tokio::test]
async fn a_mostly_dead_bundle_is_rewritten_with_its_survivors() {
    let mut fx = bundling(&EIGHT).await;
    fx.vol.run_uploads(1).await.unwrap();

    delete_and_collect(&fx, &["/a", "/b", "/c", "/d", "/e", "/f", "/g"]).await;

    assert_eq!(fx.storage.calls(Op::Put), 2, "the survivor was sent again");
    assert_eq!(fx.storage.calls(Op::Delete), 1, "the old document is gone");
    assert_reads(&mut fx, &[("/h", 8, 1000)]).await;
}

#[tokio::test]
async fn a_bundle_with_a_quarter_still_live_is_left_alone() {
    let fx = bundling(&EIGHT).await;
    fx.vol.run_uploads(1).await.unwrap();

    delete_and_collect(&fx, &["/a", "/b", "/c", "/d", "/e", "/f"]).await;

    assert_eq!(fx.storage.calls(Op::Put), 1);
    assert_eq!(fx.storage.calls(Op::Delete), 0);
}

/// A retained snapshot still points into the old document.
#[tokio::test]
async fn compaction_keeps_the_old_document_while_a_snapshot_needs_it() {
    let mut fx = bundling(&EIGHT).await;
    fx.vol.run_uploads(1).await.unwrap();
    let dest = fx.dir.path().join("kept.db");
    let taken = fx.vol.export_catalog(&dest).unwrap();
    fx.vol.set_snapshot_floor(Some(taken)).unwrap();

    delete_and_collect(&fx, &["/a", "/b", "/c", "/d", "/e", "/f", "/g"]).await;

    assert_eq!(fx.storage.calls(Op::Delete), 0);
    assert_reads(&mut fx, &[("/h", 8, 1000)]).await;
}

#[tokio::test]
async fn a_failed_or_damaged_compaction_changes_nothing_and_leaves_no_orphan() {
    let mut fx = bundling(&EIGHT).await;
    fx.vol.run_uploads(1).await.unwrap();
    for path in ["/a", "/b", "/c", "/d", "/e", "/f", "/g"] {
        fx.vol.delete(path).unwrap();
    }
    fx.vol.purge_tombstones().unwrap();

    // a download that does not match its hash is not sent again
    fx.storage.corrupt_next_gets(1);
    fx.vol.process_deletions(10).await.unwrap();
    assert_eq!(fx.storage.calls(Op::Put), 1);
    // that document is left alone until the next start
    fx.reopen();
    fx.vol.set_bundle_limit(MIB);

    fx.storage.fail_next(Op::Put, 1, Fault::Transient);
    fx.vol.process_deletions(10).await.unwrap();
    assert_reads(&mut fx, &[("/h", 8, 1000)]).await;

    for _ in 0..3 {
        fx.vol.process_deletions(10).await.unwrap();
    }
    assert_eq!(fx.storage.calls(Op::Delete), 1);
    assert_reads(&mut fx, &[("/h", 8, 1000)]).await;
}

/// The remote took the compacted document and the answer was lost.
#[tokio::test]
async fn a_compacted_document_nobody_heard_about_is_collected() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(LosesOneAnswer::default());
    storage.lost.store(true, Ordering::SeqCst);
    let vol = Volume::open(dir.path(), storage.clone(), config(32 * MIB, 1 << 30)).unwrap();
    vol.set_bundle_limit(MIB);
    for (path, byte, len) in EIGHT {
        let h = vol.create(path).unwrap();
        vol.write(h, 0, &vec![byte; len]).await.unwrap();
        vol.close(h).unwrap();
    }
    vol.run_uploads(1).await.unwrap();
    for (path, ..) in &EIGHT[..7] {
        vol.delete(path).unwrap();
    }
    vol.purge_tombstones().unwrap();

    storage.lost.store(false, Ordering::SeqCst);
    for _ in 0..4 {
        vol.process_deletions(10).await.unwrap();
    }

    // two of the three documents are gone: the original and the one whose answer was lost
    assert_eq!(storage.inner.calls(Op::Put), 3);
    assert_eq!(storage.inner.calls(Op::Delete), 2);
    let h = vol.open_file("/h").unwrap();
    assert_eq!(vol.read(h, 0, 1000).await.unwrap(), vec![8; 1000]);
}

/// Pausing a file whose bundle is already on the way stops that send; the file is not published.
#[tokio::test]
async fn pausing_a_member_stops_its_bundle_and_keeps_it_unpublished() {
    let mut fx = bundling(&THREE).await;
    fx.storage.close_gate(Op::Put);
    let vol = fx.vol.clone();
    let uploading = tokio::spawn(async move { vol.run_uploads(1).await });
    wait_until(|| fx.storage.calls(Op::Put) == 1).await;
    let b = fx
        .vol
        .upload_progress(0)
        .unwrap()
        .0
        .into_iter()
        .find(|f| f.path == "/b")
        .unwrap();

    assert!(
        fx.vol
            .set_upload_paused("/b", b.node, b.publication_id, true)
            .unwrap()
    );
    // the others are sent again without it
    wait_until(|| fx.storage.calls(Op::Put) == 2).await;
    fx.storage.open_gate(Op::Put);
    uploading.await.unwrap().unwrap();
    fx.vol.run_uploads(1).await.unwrap();

    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 500);
    assert!(
        fx.vol
            .set_upload_paused("/b", b.node, b.publication_id, false)
            .unwrap()
    );
    fx.vol.run_uploads(1).await.unwrap();
    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
    assert_reads(&mut fx, &THREE).await;
}

/// Bundles made before schema 26 have no recorded size: the upgrade works it out, so they can
/// still be rewritten when they die.
#[tokio::test]
async fn bundles_made_before_their_size_was_recorded_are_still_compacted() {
    let mut fx = bundling(&EIGHT).await;
    fx.vol.run_uploads(1).await.unwrap();
    // back to a version 25 catalog
    let db = rusqlite::Connection::open(fx.root().join("catalog.db")).unwrap();
    db.execute_batch(
        "DROP TABLE bundle_documents; DELETE FROM schema_migrations WHERE version IN (26, 28);",
    )
    .unwrap();
    drop(db);
    fx.reopen();
    fx.vol.set_bundle_limit(MIB);

    delete_and_collect(&fx, &["/a", "/b", "/c", "/d", "/e", "/f", "/g"]).await;

    assert_eq!(
        fx.storage.calls(Op::Put),
        2,
        "the survivor was not rewritten"
    );
    assert_reads(&mut fx, &[("/h", 8, 1000)]).await;
}

#[tokio::test]
async fn sync_enrollment_cannot_begin_during_bundle_compaction() {
    let mut fx = bundling(&EIGHT).await;
    fx.vol.run_uploads(1).await.unwrap();
    for (path, ..) in &EIGHT[..7] {
        fx.vol.delete(path).unwrap();
    }
    fx.vol.purge_tombstones().unwrap();

    fx.storage.close_gate(Op::Put);
    let vol = fx.vol.clone();
    let compacting = tokio::spawn(async move { vol.process_deletions(10).await });
    wait_until(|| fx.storage.calls(Op::Put) == 2).await;
    let enrolled_during_compaction = fx.vol.sync_enroll("PC");

    fx.storage.open_gate(Op::Put);
    compacting.await.unwrap().unwrap();
    assert!(
        enrolled_during_compaction.is_err(),
        "sync enrolled while compaction could still move shared references"
    );
    fx.vol.sync_enroll("PC").unwrap();
    assert_reads(&mut fx, &[("/h", 8, 1000)]).await;
}

/// Enrollment protects shared documents before the first sync record is published.
#[tokio::test]
async fn an_enrolled_drive_keeps_its_bundle_before_its_first_sync_record() {
    let mut fx = bundling(&EIGHT).await;
    fx.vol.run_uploads(1).await.unwrap();
    fx.vol.sync_enroll("PC").unwrap();

    delete_and_collect(&fx, &["/a", "/b", "/c", "/d", "/e", "/f", "/g"]).await;

    assert_eq!(fx.storage.calls(Op::Put), 1, "the survivor was moved");
    assert_eq!(fx.storage.calls(Op::Delete), 0);
    assert_reads(&mut fx, &[("/h", 8, 1000)]).await;
}

/// Other PCs hold references into a synced drive's documents, and moving a file to a new one
/// sends them no record: such a drive is never compacted.
#[tokio::test]
async fn a_synced_drive_keeps_its_shared_documents_where_other_pcs_expect_them() {
    let mut fx = bundling(&EIGHT).await;
    fx.vol.run_uploads(1).await.unwrap();
    for (revision, record) in (1..).zip(fx.vol.sync_pending().unwrap()) {
        fx.vol.sync_sent(&record, revision).unwrap();
    }

    delete_and_collect(&fx, &["/a", "/b", "/c", "/d", "/e", "/f", "/g"]).await;

    assert_eq!(fx.storage.calls(Op::Put), 1, "the survivor was moved");
    assert_eq!(fx.storage.calls(Op::Delete), 0);
    assert_reads(&mut fx, &[("/h", 8, 1000)]).await;
}

/// The document of THREE was accepted, the answer lost and every attempt used up.
async fn with_an_unsettled_journal(dir: &std::path::Path, storage: &Arc<LosesOneAnswer>) {
    let vol = Volume::open(dir, storage.clone(), config(32 * MIB, 1 << 30)).unwrap();
    vol.set_bundle_limit(MIB);
    for (path, byte, len) in THREE {
        let h = vol.create(path).unwrap();
        vol.write(h, 0, &vec![byte; len]).await.unwrap();
        vol.flush(h).unwrap();
        vol.close(h).unwrap();
    }
    storage.offline.store(true, Ordering::SeqCst);
    vol.run_uploads(1).await.unwrap();
    assert!(vol.stats().unwrap().queue.failed > 0);
    storage.offline.store(false, Ordering::SeqCst);
}

/// The upload job state of the root file `name` and how many published parts it has.
fn job_and_live_parts(dir: &std::path::Path, name: &str) -> (String, i64) {
    let db = rusqlite::Connection::open(dir.join("catalog.db")).unwrap();
    db.query_row(
        "SELECT j.state, (SELECT COUNT(*) FROM parts p WHERE p.node = n.id AND p.state = 'live')
         FROM upload_jobs j JOIN nodes n ON n.id = j.node WHERE n.name = ?1",
        [name],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap()
}

#[tokio::test]
async fn a_bundle_is_not_adopted_for_a_file_that_is_being_written_again() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(LosesOneAnswer::default());
    with_an_unsettled_journal(dir.path(), &storage).await;
    let vol = Volume::open(dir.path(), storage.clone(), config(32 * MIB, 1 << 30)).unwrap();
    vol.set_bundle_limit(MIB);
    // identical bytes, but a new generation whose writer is not done
    let h = vol.open_file("/a").unwrap();
    vol.write(h, 0, &[1; 300]).await.unwrap();
    vol.retry_failed().unwrap();
    vol.run_uploads(1).await.unwrap();
    assert_eq!(job_and_live_parts(dir.path(), "a"), ("staged".into(), 0));
    assert_eq!(job_and_live_parts(dir.path(), "b").1, 1);

    vol.close(h).unwrap();
    vol.run_uploads(1).await.unwrap();
    assert_eq!(vol.stats().unwrap().queue.pending_bytes, 0);
    vol.clear_read_cache().unwrap();
    let h = vol.open_file("/a").unwrap();
    assert_eq!(vol.read(h, 0, 300).await.unwrap(), vec![1; 300]);
}

#[tokio::test]
async fn a_bundle_is_not_adopted_for_a_file_waiting_for_the_users_decision() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(LosesOneAnswer::default());
    with_an_unsettled_journal(dir.path(), &storage).await;
    rusqlite::Connection::open(dir.path().join("catalog.db"))
        .unwrap()
        .execute(
            "UPDATE upload_jobs SET state = 'unverified'
             WHERE node = (SELECT id FROM nodes WHERE name = 'a')",
            [],
        )
        .unwrap();
    let vol = Volume::open(dir.path(), storage.clone(), config(32 * MIB, 1 << 30)).unwrap();
    vol.set_bundle_limit(MIB);
    vol.retry_failed().unwrap();
    vol.run_uploads(1).await.unwrap();
    assert_eq!(
        job_and_live_parts(dir.path(), "a"),
        ("unverified".into(), 0)
    );
    assert_eq!(job_and_live_parts(dir.path(), "b").1, 1);
}

/// Cancelling after remote acceptance leaves the bundle journal for reconciliation.
#[tokio::test]
async fn cancelling_an_accepted_bundle_keeps_its_journal_for_reconciliation() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(LosesOneAnswer::default());
    storage.hold_after_accept.store(true, Ordering::SeqCst);
    let vol = Volume::open(dir.path(), storage.clone(), config(32 * MIB, 1 << 30)).unwrap();
    vol.set_bundle_limit(MIB);
    for (path, byte, len) in THREE {
        let h = vol.create(path).unwrap();
        vol.write(h, 0, &vec![byte; len]).await.unwrap();
        vol.flush(h).unwrap();
        vol.close(h).unwrap();
    }

    let cancel = CancellationToken::new();
    let (worker, token) = (vol.clone(), cancel.clone());
    let run = tokio::spawn(async move { worker.run_uploads_cancellable(1, &token).await });
    wait_until(|| storage.accepted.load(Ordering::SeqCst)).await;
    cancel.cancel();
    let reports = tokio::time::timeout(Duration::from_secs(1), run)
        .await
        .expect("the cancelled worker kept waiting for the grouped send")
        .unwrap()
        .unwrap();
    assert_eq!(reports.len(), THREE.len());
    assert!(
        reports
            .iter()
            .all(|r| r.outcome == UploadOutcome::Cancelled)
    );

    let db = rusqlite::Connection::open(dir.path().join("catalog.db")).unwrap();
    let journaled: i64 = db
        .query_row("SELECT COUNT(*) FROM bundle_members", [], |row| row.get(0))
        .unwrap();
    assert_eq!(journaled, THREE.len() as i64);

    let reconciled = vol.run_uploads(1).await.unwrap();
    assert!(!reconciled.is_empty());
    assert!(
        reconciled
            .iter()
            .all(|r| r.outcome == UploadOutcome::Confirmed)
    );
    assert_eq!(
        storage.inner.calls(Op::Put),
        1,
        "the accepted bundle was not sent again"
    );
    assert_eq!(vol.stats().unwrap().queue.pending_bytes, 0);
    vol.clear_read_cache().unwrap();
    for (path, byte, len) in THREE {
        let h = vol.open_file(path).unwrap();
        assert_eq!(vol.read(h, 0, len).await.unwrap(), vec![byte; len]);
        vol.close(h).unwrap();
    }
}

/// Regression: every sync pass enrolls, so an enrolled PC must not wait for a grouped send.
#[tokio::test]
async fn an_enrolled_pc_can_sync_while_a_grouped_send_is_in_flight() {
    let fx = bundling(&[]).await;
    fx.vol.sync_enroll("PC A").unwrap();
    fill(&fx, &THREE).await;
    fx.storage.close_gate(Op::Put);
    let vol = fx.vol.clone();
    let upload = tokio::spawn(async move { vol.run_uploads(1).await });
    while fx.storage.calls(Op::Put) == 0 {
        tokio::task::yield_now().await;
    }

    let enrolled = fx.vol.sync_enroll("PC A");
    // a change of device still shares the lock with compaction and grouped sends
    let other = fx.vol.sync_enroll("PC B");
    fx.storage.open_gate(Op::Put);
    upload.await.unwrap().unwrap();

    enrolled.unwrap();
    assert!(other.is_err());
}

/// The catalog row of every file stops being readable while its bundle is sent.
struct DamagesTheCatalog(MemoryStorage, std::path::PathBuf);

impl RemoteStorage for DamagesTheCatalog {
    // or the three go one by one, and never reach the bundle's own check
    fn same_destination(&self, _a: Option<&str>, _b: Option<&str>) -> bool {
        true
    }

    async fn put_part<R: AsyncRead + Send + Unpin>(
        &self,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, telefs_core::error::StorageError> {
        let sent = self.0.put_part(len, data).await;
        let db = rusqlite::Connection::open(self.1.join("catalog.db")).unwrap();
        // the trigger keeps what was recorded even if the same pass collects it again
        db.execute_batch(
            "UPDATE nodes SET atime = 'x' WHERE kind != 0;
             CREATE TABLE recorded(state TEXT);
             CREATE TRIGGER record_parts AFTER INSERT ON parts
             BEGIN INSERT INTO recorded VALUES (new.state); END;",
        )
        .unwrap();
        sent
    }

    async fn get_range(
        &self,
        r: &RemoteRef,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>, telefs_core::error::StorageError> {
        self.0.get_range(r, offset, len).await
    }

    async fn delete(&self, r: &RemoteRef) -> Result<(), telefs_core::error::StorageError> {
        self.0.delete(r).await
    }
}

/// Regression: a failed catalog read was taken for a changed file, so the part just sent was
/// recorded as garbage and the file sent once more.
#[tokio::test]
async fn a_failed_catalog_read_records_no_bundled_part_as_obsolete() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(DamagesTheCatalog(
        MemoryStorage::new(),
        dir.path().to_path_buf(),
    ));
    let vol = Volume::open(dir.path(), storage.clone(), config(32 * MIB, 1 << 30)).unwrap();
    vol.set_bundle_limit(MIB);
    put_three(&vol).await;

    // whether the pass reports the failure or returns it
    let _ = vol.run_uploads(1).await;
    assert_eq!(storage.0.calls(Op::Put), 1, "one document for the three");

    let db = rusqlite::Connection::open(dir.path().join("catalog.db")).unwrap();
    let obsolete: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM recorded WHERE state = 'obsolete'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(obsolete, 0);
}

/// Regression: each document was bounded on its own, so several together took the RAM kept free
/// for the chunks of an upload.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn documents_on_the_way_leave_the_upload_headroom_free() {
    // as the app and Telegram: 32 chunks of 1 MiB at once
    let budget = telefs_core::cache::RamBudget::with_upload_headroom(64 * MIB, 32 * MIB);
    let mut cfg = config(32 * MIB, 1 << 30);
    cfg.memory_staging = true;
    cfg.staging_limit = Some(64 * MIB);
    cfg.block_size = 4096;
    cfg.ram_budget = Some(budget.clone());
    let fx = Fx::with_config(cfg);
    fx.vol.set_bundle_limit(MIB);
    // 55 of the 56 MiB that writers may fill
    for i in 0..880 {
        let mut content = vec![7; 64 * 1024];
        content[..2].copy_from_slice(&(i as u16).to_le_bytes());
        fx.put_file(&format!("/f{i}"), &content).await;
    }
    assert_eq!(fx.storage.calls(Op::Put), 0);
    fx.storage.close_gate(Op::Put);
    let worker = fx.vol.clone();
    let uploading = tokio::spawn(async move { worker.run_uploads(4).await });
    wait_until(|| fx.storage.calls(Op::Put) == 4).await;

    let free = budget.limit() - budget.used();
    assert!(free >= 32 * MIB, "{free} bytes left for upload chunks");

    fx.storage.open_gate(Op::Put);
    let reports = uploading.await.unwrap().unwrap();
    assert_eq!(reports.len(), 880);
    assert!(
        reports
            .iter()
            .all(|r| r.outcome == UploadOutcome::Confirmed)
    );
}

/// Write `n` distinct small files named `prefix{i}`, numbered from `first`.
async fn many(fx: &Fx, prefix: &str, first: usize, n: usize) {
    for i in first..first + n {
        let h = fx
            .put_file(&format!("{prefix}{i}"), format!("{i:>100}").as_bytes())
            .await;
        fx.vol.close(h).unwrap();
    }
}

/// A folder copied again, with some new files among the old ones: the copies cost a request per
/// hundred, not one each, and the new files still travel in full groups.
#[tokio::test]
async fn thousands_of_copies_neither_flood_the_remote_nor_split_the_groups() {
    let fx = bundling(&[]).await;
    many(&fx, "/old", 0, 1200).await;
    fx.vol.run_uploads(8).await.unwrap();
    let puts = fx.storage.calls(Op::Put);
    let checks = fx.storage.check_requests();
    for i in 0..1200 {
        many(&fx, "/again", i, 1).await;
        many(&fx, "/new", 1200 + i, 1).await;
    }

    let reports = fx.vol.run_uploads(8).await.unwrap();

    assert_eq!(reports.len(), 2400);
    assert!(
        reports
            .iter()
            .all(|r| r.outcome == UploadOutcome::Confirmed)
    );
    let checks = fx.storage.check_requests() - checks;
    assert!(checks <= 40, "{checks} existence requests for 1200 copies");
    let puts = fx.storage.calls(Op::Put) - puts;
    // a slow runner may close a group on its time budget
    assert!(puts <= 12, "{puts} documents for 1200 new files");
    fx.vol.clear_read_cache().unwrap();
    for (path, i) in [("/again0", 0), ("/again1199", 1199), ("/new1200", 1200)] {
        let h = fx.vol.open_file(path).unwrap();
        assert_eq!(
            fx.vol.read(h, 0, 100).await.unwrap(),
            format!("{i:>100}").as_bytes(),
            "{path}"
        );
        fx.vol.close(h).unwrap();
    }
}

/// The original of one copy among many is gone from the remote: that file is sent.
#[tokio::test]
async fn a_lost_original_among_many_copies_is_sent_again() {
    let mut fx = bundling(&[("/a", 1, 300)]).await;
    fx.vol.run_uploads(1).await.unwrap();
    fx.storage.delete(&RemoteRef("mem-1".into())).await.unwrap();
    let copies = [("/b", 1, 300), ("/c", 1, 300), ("/d", 2, 500)];
    fill(&fx, &copies).await;

    let reports = fx.vol.run_uploads(1).await.unwrap();

    assert_eq!(reports.len(), 3);
    assert!(
        reports
            .iter()
            .all(|r| r.outcome == UploadOutcome::Confirmed)
    );
    assert_reads(&mut fx, &copies).await;
}

fn progress_of(fx: &Fx, path: &str) -> telefs_core::volume::UploadFileProgress {
    let files = fx.vol.upload_progress(0).unwrap().0;
    files.into_iter().find(|f| f.path == path).unwrap()
}

/// A queue paused by a release that did not number packages is numbered when opened, and the
/// whole package can be resumed.
#[tokio::test]
async fn a_package_paused_before_it_was_numbered_can_be_resumed() {
    let mut fx = bundling(&THREE).await;
    assert_eq!(fx.vol.pause_all_uploads().unwrap(), 3);
    rusqlite::Connection::open(fx.root().join("catalog.db"))
        .unwrap()
        .execute_batch(
            "DROP TRIGGER upload_jobs_pack;
             DROP INDEX upload_jobs_unsent_pack;
             DROP TABLE upload_pack_cursor;
             ALTER TABLE upload_jobs DROP COLUMN pack;
             ALTER TABLE upload_jobs DROP COLUMN pack_first;",
        )
        .unwrap();
    fx.reopen();
    fx.vol.set_bundle_limit(MIB);
    let (pack, _) = progress_of(&fx, "/a").pack.unwrap();

    assert_eq!(fx.vol.resume_upload_pack(pack).unwrap(), 3);
    fx.vol.run_uploads(1).await.unwrap();
    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
    assert_reads(&mut fx, &THREE).await;
}

#[tokio::test]
async fn the_progress_of_one_package_holds_only_its_files() {
    let fx = bundling(&THREE).await;
    fill(&fx, &[("/large", 4, MIB as usize + 1)]).await;
    let (pack, _) = progress_of(&fx, "/a").pack.unwrap();

    let mut paths: Vec<_> = fx.vol.upload_pack_progress(0, pack).unwrap();
    paths.sort_by(|a, b| a.path.cmp(&b.path));
    let paths: Vec<_> = paths.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["/a", "/b", "/c"]);
}

/// The window only sums packaged files already sent: reading each one as a row, every second,
/// took most of a refresh with tens of thousands of them.
#[tokio::test]
async fn sent_packaged_files_are_summed_instead_of_listed() {
    let fx = bundling(&THREE).await;
    fx.vol.run_uploads(1).await.unwrap();

    let (rows, sent) = fx.vol.upload_progress_grouped(0, MIB, 0).unwrap();

    assert!(rows.is_empty(), "{rows:?}");
    let [pack] = &sent[..] else {
        panic!("{sent:?}");
    };
    let bytes: u64 = THREE.iter().map(|file| file.2 as u64).sum();
    assert_eq!((pack.files, pack.bytes), (3, bytes));
    assert_eq!((pack.since_files, pack.since_bytes), (3, bytes));
}

/// "Cancel all" that cannot commit must leave every file as it was, bytes included.
#[tokio::test]
async fn a_cancel_all_that_fails_loses_no_data() {
    let mut fx = bundling(&THREE).await;
    let last = progress_of(&fx, "/c").node;
    let db = rusqlite::Connection::open(fx.root().join("catalog.db")).unwrap();
    db.execute_batch(&format!(
        "CREATE TRIGGER refuse BEFORE UPDATE OF deleted ON nodes WHEN OLD.id = {last}
         BEGIN SELECT RAISE(ABORT, 'refused'); END;"
    ))
    .unwrap();

    assert!(fx.vol.cancel_all_uploads().is_err());
    db.execute_batch("DROP TRIGGER refuse").unwrap();
    fx.vol.run_uploads(1).await.unwrap();
    assert_reads(&mut fx, &THREE).await;
}

/// Once a document is sent, recording its files costs the same few commits however many they
/// are: one commit per file kept the next document waiting.
#[tokio::test]
async fn a_sent_document_is_recorded_in_a_few_commits() {
    let mut cfg = config(32 * MIB, 1 << 30);
    cfg.memory_staging = true;
    let fx = Fx::with_config(cfg);
    fx.vol.set_bundle_limit(MIB);
    for i in 0..50 {
        let h = fx.put_file(&format!("/f{i}"), &[i as u8; 100]).await;
        fx.vol.close(h).unwrap();
    }
    fx.storage.close_gate(Op::Put);
    let worker = fx.vol.clone();
    let uploading = tokio::spawn(async move { worker.run_uploads(1).await });
    while fx.storage.calls(Op::Put) == 0 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let before = fx.vol.catalog_commits();
    fx.storage.open_gate(Op::Put);
    let reports = uploading.await.unwrap().unwrap();
    assert_eq!(reports.len(), 50);
    assert!(
        reports
            .iter()
            .all(|r| r.outcome == UploadOutcome::Confirmed)
    );
    let commits = fx.vol.catalog_commits() - before;
    assert!(commits <= 6, "{commits} commits to record 50 files");
    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
}

/// Explorer deletes one file at a time and waits for each, so a delete is one commit: the file
/// and its local copy go together.
#[tokio::test]
async fn deleting_a_file_costs_one_commit() {
    let fx = bundling(&[]).await;
    many(&fx, "/f", 0, 20).await;
    fx.vol.run_uploads(1).await.unwrap();
    let before = fx.vol.catalog_commits();
    for i in 0..20 {
        fx.vol.delete(&format!("/f{i}")).unwrap();
    }
    let commits = fx.vol.catalog_commits() - before;
    assert_eq!(commits, 20, "commits to delete 20 files");
    assert!(fx.vol.stat("/f0").is_err());
}

#[tokio::test]
async fn files_in_a_bundle_count_as_sent_only_once_it_is_confirmed() {
    let fx = bundling(&THREE).await;
    fx.storage.close_gate(Op::Put);
    let vol = fx.vol.clone();
    let uploading = tokio::spawn(async move { vol.run_uploads(1).await });
    wait_until(|| fx.storage.calls(Op::Put) == 1).await;

    for file in fx.vol.upload_progress(0).unwrap().0 {
        assert_eq!(file.bytes_sent, 0, "{}", file.path);
    }

    fx.storage.open_gate(Op::Put);
    uploading.await.unwrap().unwrap();
}

/// Regression: with the RAM write buffer on, a document was capped at a quarter of the part size.
#[tokio::test]
async fn with_the_ram_buffer_a_bundle_still_fills_the_part_size() {
    let budget = telefs_core::cache::RamBudget::new(1024 * MIB);
    let mut cfg = config(32 * MIB, 1 << 30);
    cfg.memory_staging = true;
    cfg.staging_limit = Some(1024 * MIB);
    cfg.max_remote_concurrency = 4;
    cfg.ram_budget = Some(budget);
    let fx = Fx::with_config(cfg);
    fx.vol.set_bundle_limit(MIB);
    // 12 MiB: more than a quarter of a part, less than one
    for i in 0..48u8 {
        fx.put_file(&format!("/f{i}"), &vec![i; 256 << 10]).await;
    }
    assert_eq!(fx.storage.calls(Op::Put), 0);

    fx.vol.run_uploads(1).await.unwrap();

    assert_eq!(fx.storage.calls(Op::Put), 1);
}
