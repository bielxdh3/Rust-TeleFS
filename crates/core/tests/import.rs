//! Direct import: upload a file from where it lives, without a second copy on the local disk,
//! and notice when the source changes underneath the transfer.

mod common;

use common::*;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use telefs_core::catalog::ROOT_ID;
use telefs_core::crypto::{KdfParams, MemoryKeyStore, create_key};
use telefs_core::error::{ErrorKind, StorageError};
use telefs_core::storage::{Fault, MemoryStorage, Op, RemoteRef, RemoteStorage, UploadId};
use telefs_core::volume::{ImportOptions, Volume};
use tokio::io::AsyncRead;
use tokio_util::sync::CancellationToken;

fn source(dir: &Path, name: &str, data: &[u8]) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, data).unwrap();
    p
}

async fn read_back(fx: &Fx, path: &str, len: usize) -> Vec<u8> {
    let h = fx.vol.open_file(path).unwrap();
    let data = fx.vol.read(h, 0, len + 10).await.unwrap();
    fx.vol.close(h).unwrap();
    data
}

#[tokio::test]
async fn an_imported_file_costs_no_local_copy_and_reads_back() {
    let mut fx = Fx::new(1000, 1 << 20);
    let src_dir = tempfile::tempdir().unwrap();
    let data = pattern(5500);
    let src = source(src_dir.path(), "movie.bin", &data);
    let report = fx
        .vol
        .import_file(&src, "/movie.bin", &ImportOptions::default())
        .await
        .unwrap();
    assert_eq!((report.files, report.bytes, report.parts), (1, 5500, 6));
    let s = fx.vol.stats().unwrap();
    assert_eq!(
        s.storage.local_write_staging_bytes, 0,
        "nothing was copied to the disk"
    );
    assert_eq!(s.storage.local_write_read_cache_bytes, 0);
    assert_eq!((s.cache.used, s.queue.pending_bytes), (0, 0));
    assert_eq!(s.storage.confirmed_bytes, 5500);
    assert_eq!(fx.vol.stat("/movie.bin").unwrap().size, 5500);
    fx.reopen_with_cold_cache();
    assert_eq!(read_back(&fx, "/movie.bin", 5500).await, data);

    // the same file written through the drive is copied to the disk first
    let h = fx.put_file("/copied.bin", &data).await;
    fx.upload_all().await;
    fx.vol.close(h).unwrap();
    let copied = fx.vol.stats().unwrap().storage.local_write_staging_bytes;
    assert!(
        copied >= 5500,
        "a staged copy writes the whole file locally: {copied}"
    );
}

#[tokio::test]
async fn a_file_larger_than_the_whole_cache_imports_fine() {
    let fx = Fx::new(1000, 600);
    let src_dir = tempfile::tempdir().unwrap();
    let data = pattern(9000);
    let src = source(src_dir.path(), "big.bin", &data);
    fx.vol
        .import_file(&src, "/big.bin", &ImportOptions::default())
        .await
        .unwrap();
    assert_eq!(read_back(&fx, "/big.bin", 9000).await, data);
}

#[tokio::test]
async fn an_encrypted_import_is_unreadable_to_the_remote() {
    let key = create_key(
        &MemoryKeyStore::new(),
        "password1",
        KdfParams {
            memory_kib: 8,
            iterations: 1,
            parallelism: 1,
        },
    )
    .unwrap();
    let mut fx = Fx::encrypted(1000, 1 << 20, key);
    let src_dir = tempfile::tempdir().unwrap();
    let data: Vec<u8> = b"TOP-SECRET-PAYLOAD-"
        .iter()
        .copied()
        .cycle()
        .take(3000)
        .collect();
    let src = source(src_dir.path(), "s.bin", &data);
    fx.vol
        .import_file(&src, "/s.bin", &ImportOptions::default())
        .await
        .unwrap();
    for part in fx.storage.all_parts() {
        assert!(!part.windows(10).any(|w| w == b"TOP-SECRET"));
    }
    fx.reopen_with_cold_cache();
    assert_eq!(read_back(&fx, "/s.bin", 3000).await, data);
}

#[tokio::test]
async fn a_source_that_changes_while_it_is_sent_fails_loudly_and_publishes_nothing() {
    let fx = Fx::new(1000, 1 << 20);
    let src_dir = tempfile::tempdir().unwrap();
    let src = source(src_dir.path(), "live.bin", &pattern(4000));
    fx.storage.close_gate(Op::Put);
    let (vol, s2) = (fx.vol.clone(), src.clone());
    let task = tokio::spawn(async move {
        vol.import_file(&s2, "/live.bin", &ImportOptions::default())
            .await
    });
    wait_until(|| fx.storage.max_in_flight(Op::Put) > 0).await;
    std::fs::OpenOptions::new()
        .write(true)
        .open(&src)
        .unwrap()
        .set_len(4100)
        .unwrap(); // somebody keeps writing to it
    fx.storage.open_gate(Op::Put);
    let e = task.await.unwrap().unwrap_err();
    assert_eq!(e.kind(), ErrorKind::SourceChanged, "{e}");
    assert!(
        fx.vol.stat("/live.bin").is_err(),
        "no half-imported file is left"
    );
    fx.vol.process_deletions(100).await.unwrap();
    assert_eq!(
        fx.storage.part_count(),
        0,
        "parts already sent are removed again"
    );
}

#[tokio::test]
async fn a_source_that_is_moved_or_deleted_during_the_transfer_fails_loudly() {
    for delete in [true, false] {
        let fx = Fx::new(1000, 1 << 20);
        let src_dir = tempfile::tempdir().unwrap();
        let src = source(src_dir.path(), "gone.bin", &pattern(3000));
        fx.storage.close_gate(Op::Put);
        let (vol, s2) = (fx.vol.clone(), src.clone());
        let task = tokio::spawn(async move {
            vol.import_file(&s2, "/gone.bin", &ImportOptions::default())
                .await
        });
        wait_until(|| fx.storage.max_in_flight(Op::Put) > 0).await;
        if delete {
            std::fs::remove_file(&src).unwrap();
        } else {
            std::fs::rename(&src, src_dir.path().join("moved.bin")).unwrap();
        }
        fx.storage.open_gate(Op::Put);
        let e = task.await.unwrap().unwrap_err();
        assert_eq!(e.kind(), ErrorKind::SourceChanged, "delete={delete}: {e}");
        assert!(fx.vol.stat("/gone.bin").is_err());
    }
}

/// A storage that runs a callback right after a part was accepted, to change the source at
/// the one moment a size and time check cannot see.
struct Tamper {
    inner: MemoryStorage,
    after_put: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl RemoteStorage for Tamper {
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
        let r = self.inner.put_part_with_id(id, len, data).await;
        let hook = self.after_put.lock().unwrap().take();
        if let Some(hook) = hook {
            hook();
        }
        r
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

    async fn delete(&self, r: &RemoteRef) -> Result<(), StorageError> {
        self.inner.delete(r).await
    }
}

#[tokio::test]
async fn a_part_whose_bytes_change_after_they_were_read_is_sent_again() {
    let dir = tempfile::tempdir().unwrap();
    let src_dir = tempfile::tempdir().unwrap();
    let original = pattern(3000);
    let src = source(src_dir.path(), "tricky.bin", &original);
    let mtime = std::fs::metadata(&src).unwrap().modified().unwrap();
    let storage = Arc::new(Tamper {
        inner: MemoryStorage::new(),
        after_put: Mutex::new(Some(Box::new({
            let src = src.clone();
            move || {
                // same length, same modification time: only the bytes differ
                use std::io::{Seek, SeekFrom, Write};
                let mut f = std::fs::OpenOptions::new().write(true).open(&src).unwrap();
                f.seek(SeekFrom::Start(10)).unwrap();
                f.write_all(b"CHANGED!").unwrap();
                f.set_modified(mtime).unwrap();
            }
        }))),
    });
    let vol = Volume::open(
        &dir.path().join("vol"),
        storage.clone(),
        config(1000, 1 << 20),
    )
    .unwrap();
    let report = vol
        .import_file(&src, "/tricky.bin", &ImportOptions::default())
        .await
        .unwrap();
    assert_eq!(
        report.resent_parts, 1,
        "the part the change landed in went out again"
    );
    let mut want = original;
    want[10..18].copy_from_slice(b"CHANGED!");
    let h = vol.open_file("/tricky.bin").unwrap();
    assert_eq!(
        vol.read(h, 0, 3010).await.unwrap(),
        want,
        "the file is as the source is now"
    );
    vol.process_deletions(100).await.unwrap();
    assert_eq!(
        storage.inner.part_count(),
        3,
        "the discarded copy of that part was deleted"
    );
}

#[tokio::test]
async fn cancelling_stops_between_parts_and_publishes_nothing() {
    let fx = Fx::new(1000, 1 << 20);
    let src_dir = tempfile::tempdir().unwrap();
    let src = source(src_dir.path(), "c.bin", &pattern(6000));
    let cancel = CancellationToken::new();
    let opts = ImportOptions {
        cancel: cancel.clone(),
        progress: Some(Arc::new(move |sent, _| {
            if sent >= 2000 {
                cancel.cancel();
            }
        })),
        ..ImportOptions::default()
    };
    let e = fx.vol.import_file(&src, "/c.bin", &opts).await.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Cancelled);
    assert!(fx.vol.stat("/c.bin").is_err());
    fx.vol.process_deletions(100).await.unwrap();
    assert_eq!(fx.storage.part_count(), 0);
}

#[tokio::test]
async fn a_flaky_network_is_retried_and_a_dead_one_fails_loudly() {
    let fx = Fx::new(1000, 1 << 20);
    let src_dir = tempfile::tempdir().unwrap();
    let data = pattern(3500);
    let src = source(src_dir.path(), "n.bin", &data);
    fx.storage.fail_next(Op::Put, 2, Fault::Transient);
    let report = fx
        .vol
        .import_file(&src, "/n.bin", &ImportOptions::default())
        .await
        .unwrap();
    assert_eq!(report.resent_parts, 2);
    assert_eq!(read_back(&fx, "/n.bin", 3500).await, data);

    fx.storage.fail_always(Op::Put, Fault::Permanent);
    let e = fx
        .vol
        .import_file(&src, "/m.bin", &ImportOptions::default())
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::StoragePermanent);
    assert!(fx.vol.stat("/m.bin").is_err());
}

#[tokio::test]
async fn importing_a_folder_brings_the_whole_tree() {
    let fx = Fx::new(1000, 1 << 20);
    let src_dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(src_dir.path().join("sub/deeper")).unwrap();
    source(src_dir.path(), "a.txt", b"alpha");
    source(&src_dir.path().join("sub"), "b.bin", &pattern(2500));
    source(&src_dir.path().join("sub/deeper"), "empty", b"");
    let report = fx
        .vol
        .import_dir(src_dir.path(), "/tree", &ImportOptions::default())
        .await
        .unwrap();
    assert_eq!((report.files, report.bytes), (3, 2505));
    assert_eq!(read_back(&fx, "/tree/a.txt", 5).await, b"alpha");
    assert_eq!(read_back(&fx, "/tree/sub/b.bin", 2500).await, pattern(2500));
    assert_eq!(fx.vol.stat("/tree/sub/deeper/empty").unwrap().size, 0);
}

#[tokio::test]
async fn an_existing_file_is_only_replaced_when_asked_and_never_over_unconfirmed_changes() {
    let fx = Fx::new(1000, 1 << 20);
    let src_dir = tempfile::tempdir().unwrap();
    let src = source(src_dir.path(), "new.bin", &pattern(1500));
    let h = fx.put_file("/f", b"old content").await;
    let e = fx
        .vol
        .import_file(&src, "/f", &ImportOptions::default())
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::AlreadyExists);
    let replace = ImportOptions {
        replace: true,
        ..ImportOptions::default()
    };
    let e = fx.vol.import_file(&src, "/f", &replace).await.unwrap_err();
    assert_eq!(
        e.kind(),
        ErrorKind::AlreadyExists,
        "unconfirmed changes are not replaced"
    );
    fx.upload_all().await;
    fx.vol.close(h).unwrap();
    fx.vol.import_file(&src, "/f", &replace).await.unwrap();
    assert_eq!(read_back(&fx, "/f", 1500).await, pattern(1500));
    assert_eq!(fx.vol.stat("/f").unwrap().version, 2);
}

#[tokio::test]
async fn an_import_that_dies_with_the_process_leaves_nothing_published_and_nothing_orphaned() {
    let mut fx = Fx::new(1000, 1 << 20);
    let src_dir = tempfile::tempdir().unwrap();
    let src = source(src_dir.path(), "x.bin", &pattern(4000));
    fx.storage.close_gate(Op::Put);
    let (vol, s2) = (fx.vol.clone(), src.clone());
    let task = tokio::spawn(async move {
        vol.import_file(&s2, "/x.bin", &ImportOptions::default())
            .await
    });
    wait_until(|| fx.storage.max_in_flight(Op::Put) > 0).await;
    task.abort(); // the process goes away mid-part
    let _ = task.await;
    fx.storage.open_gate(Op::Put);
    fx.reopen();
    assert!(fx.vol.stat("/x.bin").is_err(), "nothing was published");
    // the journal reconciles whatever the remote accepted, then everything is deleted
    for _ in 0..3 {
        fx.vol.process_deletions(100).await.unwrap();
    }
    assert_eq!(fx.storage.part_count(), 0);
    // the retry needs no `replace`: no empty file holds the name
    fx.vol
        .import_file(&src, "/x.bin", &ImportOptions::default())
        .await
        .unwrap();
    assert_eq!(read_back(&fx, "/x.bin", 4000).await, pattern(4000));
}

/// Rows still in the upload journal: an entry stays while the remote may hold its part.
fn journal_rows(root: &Path) -> i64 {
    rusqlite::Connection::open(root.join("catalog.db"))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM upload_attempts", [], |r| r.get(0))
        .unwrap()
}

#[tokio::test]
async fn an_import_keeps_two_parts_in_flight_and_publishes_after_all_are_verified() {
    let mut cfg = config(1000, 1 << 20);
    cfg.max_remote_concurrency = 8;
    let fx = Fx::with_config(cfg);
    let src_dir = tempfile::tempdir().unwrap();
    let data = pattern(5000);
    let src = source(src_dir.path(), "parallel.bin", &data);
    fx.storage.close_gate(Op::Put);

    let (vol, src2) = (fx.vol.clone(), src.clone());
    let import = tokio::spawn(async move {
        vol.import_file(&src2, "/parallel.bin", &ImportOptions::default())
            .await
    });
    wait_until(|| fx.storage.max_in_flight(Op::Put) >= 2).await;
    let in_flight_peak = fx.storage.max_in_flight(Op::Put);
    let journaled = journal_rows(&fx.root());
    let visible_size = fx.vol.stat("/parallel.bin").unwrap().size;
    fx.storage.open_gate(Op::Put);

    let report = import.await.unwrap().unwrap();
    assert_eq!(in_flight_peak, 2, "direct import's part window is two");
    assert_eq!(
        journaled, 2,
        "both in-flight parts have durable journal rows"
    );
    assert_eq!(visible_size, 0, "no part is visible before atomic publish");
    assert_eq!(report.parts, 5);
    assert_eq!(read_back(&fx, "/parallel.bin", data.len()).await, data);
}

#[tokio::test]
async fn cancelling_while_waiting_for_an_upload_slot_returns_at_once() {
    let mut cfg = config(1000, 1 << 20);
    cfg.max_remote_concurrency = 1;
    let fx = Fx::with_config(cfg);
    let src_dir = tempfile::tempdir().unwrap();
    let src = source(src_dir.path(), "w.bin", &pattern(1000));
    // another upload holds the only slot, its put held back
    fx.put_file("/held.bin", &pattern(1000)).await;
    fx.storage.close_gate(Op::Put);
    let held = {
        let vol = fx.vol.clone();
        tokio::spawn(async move { vol.process_next().await })
    };
    wait_until(|| fx.storage.max_in_flight(Op::Put) > 0).await;
    let before = journal_rows(&fx.root());
    let cancel = CancellationToken::new();
    let opts = ImportOptions {
        cancel: cancel.clone(),
        ..ImportOptions::default()
    };
    let import = {
        let (vol, src) = (fx.vol.clone(), src.clone());
        tokio::spawn(async move { vol.import_file(&src, "/w.bin", &opts).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    cancel.cancel();
    let e = tokio::time::timeout(Duration::from_secs(5), import)
        .await
        .expect("the wait for an upload slot ignored the cancel")
        .unwrap()
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Cancelled);
    assert!(fx.vol.stat("/w.bin").is_err());
    assert_eq!(
        journal_rows(&fx.root()),
        before,
        "no part left the machine, so the import journals nothing"
    );
    fx.storage.open_gate(Op::Put);
    held.await.unwrap().unwrap();
}

#[tokio::test]
async fn cancelling_during_a_part_keeps_its_journal_entry() {
    let fx = Fx::new(1000, 1 << 20);
    let src_dir = tempfile::tempdir().unwrap();
    let src = source(src_dir.path(), "c.bin", &pattern(1000));
    fx.storage.close_gate(Op::Put);
    let cancel = CancellationToken::new();
    let opts = ImportOptions {
        cancel: cancel.clone(),
        ..ImportOptions::default()
    };
    let import = {
        let (vol, src) = (fx.vol.clone(), src.clone());
        tokio::spawn(async move { vol.import_file(&src, "/c.bin", &opts).await })
    };
    wait_until(|| fx.storage.max_in_flight(Op::Put) > 0).await;
    cancel.cancel();
    let e = tokio::time::timeout(Duration::from_secs(5), import)
        .await
        .expect("the part in flight ignored the cancel")
        .unwrap()
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Cancelled);
    assert!(fx.vol.stat("/c.bin").is_err());
    assert_eq!(
        journal_rows(&fx.root()),
        1,
        "the remote may have taken the part: its entry stays for reconciliation"
    );
    fx.storage.open_gate(Op::Put);
}

#[tokio::test]
async fn cancelling_during_the_retry_backoff_returns_at_once_and_keeps_its_entry() {
    let mut cfg = config(1000, 1 << 20);
    cfg.queue.retry_base = Duration::from_secs(10); // the backoff after the first failure is 20 s
    let fx = Fx::with_config(cfg);
    let src_dir = tempfile::tempdir().unwrap();
    let src = source(src_dir.path(), "b.bin", &pattern(1000));
    fx.storage.fail_next(Op::Put, 1, Fault::Transient);
    let cancel = CancellationToken::new();
    let opts = ImportOptions {
        cancel: cancel.clone(),
        ..ImportOptions::default()
    };
    let import = {
        let (vol, src) = (fx.vol.clone(), src.clone());
        tokio::spawn(async move { vol.import_file(&src, "/b.bin", &opts).await })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    cancel.cancel();
    let e = tokio::time::timeout(Duration::from_secs(5), import)
        .await
        .expect("the retry backoff ignored the cancel")
        .unwrap()
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Cancelled);
    assert!(fx.vol.stat("/b.bin").is_err());
    assert_eq!(
        journal_rows(&fx.root()),
        1,
        "the failed try may have been accepted: its entry stays for reconciliation"
    );
}

fn one_part_at_a_time() -> Fx {
    let mut config = config(1000, 1 << 20);
    config.max_remote_concurrency = 1;
    Fx::with_config(config)
}

fn resuming() -> ImportOptions {
    ImportOptions {
        resume: true,
        ..ImportOptions::default()
    }
}

#[tokio::test]
async fn an_interrupted_import_sends_only_what_is_missing_when_tried_again() {
    let mut fx = one_part_at_a_time();
    let src_dir = tempfile::tempdir().unwrap();
    let data = pattern(5500);
    let src = source(src_dir.path(), "movie.bin", &data);
    fx.storage.fail_nth(Op::Put, 4, Fault::Permanent);
    let first = fx.vol.import_file(&src, "/movie.bin", &resuming()).await;
    assert!(first.is_err());
    let kept = fx.storage.part_count();
    assert!(kept >= 3, "{kept}");

    // As after the app was closed.
    fx.reopen();
    fx.vol
        .import_file(&src, "/movie.bin", &resuming())
        .await
        .unwrap();
    assert_eq!(fx.storage.part_count(), 6, "no part is sent twice");
    fx.vol.discard_import(ROOT_ID, "movie.bin").await.unwrap();
    assert_eq!(
        fx.storage.part_count(),
        6,
        "a published file keeps its parts"
    );
    fx.reopen_with_cold_cache();
    assert_eq!(read_back(&fx, "/movie.bin", 5500).await, data);
}

#[tokio::test]
async fn pausing_an_import_keeps_what_it_sent() {
    let fx = one_part_at_a_time();
    let src_dir = tempfile::tempdir().unwrap();
    let src = source(src_dir.path(), "movie.bin", &pattern(5500));
    let (cancel, pause) = (CancellationToken::new(), CancellationToken::new());
    let (stop, keep) = (cancel.clone(), pause.clone());
    let options = ImportOptions {
        cancel,
        pause,
        progress: Some(Arc::new(move |sent, _| {
            if sent >= 2000 {
                keep.cancel();
                stop.cancel();
            }
        })),
        ..resuming()
    };
    let result = fx.vol.import_file(&src, "/movie.bin", &options).await;
    assert_eq!(result.unwrap_err().kind(), ErrorKind::Cancelled);
    assert!(fx.storage.part_count() >= 2);

    fx.vol
        .import_file(&src, "/movie.bin", &resuming())
        .await
        .unwrap();
    assert_eq!(fx.storage.part_count(), 6, "no part is sent twice");
}

#[tokio::test]
async fn cancelling_an_import_removes_what_it_sent() {
    let fx = one_part_at_a_time();
    let src_dir = tempfile::tempdir().unwrap();
    let src = source(src_dir.path(), "movie.bin", &pattern(5500));
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let options = ImportOptions {
        cancel,
        progress: Some(Arc::new(move |sent, _| {
            if sent >= 2000 {
                stop.cancel();
            }
        })),
        ..resuming()
    };
    let result = fx.vol.import_file(&src, "/movie.bin", &options).await;
    assert_eq!(result.unwrap_err().kind(), ErrorKind::Cancelled);
    assert_eq!(fx.storage.part_count(), 0);
}

#[tokio::test]
async fn an_abandoned_import_can_be_discarded() {
    let fx = one_part_at_a_time();
    let src_dir = tempfile::tempdir().unwrap();
    let src = source(src_dir.path(), "movie.bin", &pattern(5500));
    fx.storage.fail_nth(Op::Put, 4, Fault::Permanent);
    let first = fx.vol.import_file(&src, "/movie.bin", &resuming()).await;
    assert!(first.is_err());

    fx.vol.discard_import(ROOT_ID, "movie.bin").await.unwrap();
    assert_eq!(fx.storage.part_count(), 0);
}

/// Both ways a new import and a discard can meet over one part: the discard is already deleting
/// it, or the import has picked it and not recorded it yet.
#[tokio::test]
async fn an_import_that_starts_during_a_discard_keeps_all_its_parts() {
    let mut fx = one_part_at_a_time();
    let src_dir = tempfile::tempdir().unwrap();
    let data = pattern(5500);
    let src = source(src_dir.path(), "movie.bin", &data);
    fx.storage.fail_nth(Op::Put, 4, Fault::Permanent);
    let first = fx.vol.import_file(&src, "/movie.bin", &resuming()).await;
    assert!(first.is_err());

    fx.storage.close_gate(Op::Delete);
    let vol = fx.vol.clone();
    let discard = tokio::spawn(async move { vol.discard_import(ROOT_ID, "movie.bin").await });
    wait_until(|| fx.storage.calls(Op::Delete) > 0).await;
    fx.vol
        .import_file(&src, "/copy.bin", &resuming())
        .await
        .unwrap();
    fx.storage.open_gate(Op::Delete);
    discard.await.unwrap().unwrap();

    fx.reopen_with_cold_cache();
    assert_eq!(read_back(&fx, "/copy.bin", 5500).await, data);
}

/// Holds the answer of `check_part` until the test lets it go.
struct HeldCheck {
    inner: MemoryStorage,
    checking: std::sync::atomic::AtomicBool,
    go: tokio::sync::watch::Sender<bool>,
}

impl RemoteStorage for HeldCheck {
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

    async fn resolve_part_upload(&self, id: UploadId) -> Result<Option<RemoteRef>, StorageError> {
        self.inner.resolve_part_upload(id).await
    }

    async fn check_part(&self, r: &RemoteRef) -> Result<(), StorageError> {
        let found = self.inner.check_part(r).await;
        self.checking
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = self.go.subscribe().wait_for(|go| *go).await;
        found
    }

    async fn get_range(
        &self,
        r: &RemoteRef,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>, StorageError> {
        self.inner.get_range(r, offset, len).await
    }

    async fn delete(&self, r: &RemoteRef) -> Result<(), StorageError> {
        self.inner.delete(r).await
    }
}

/// Runs `cleanup` while an import holds a part it found but has not recorded.
async fn cleanup_while_a_part_is_about_to_be_reused(cleanup: impl AsyncFnOnce(Volume<HeldCheck>)) {
    let dir = tempfile::tempdir().unwrap();
    let src_dir = tempfile::tempdir().unwrap();
    let data = pattern(5500);
    let src = source(src_dir.path(), "movie.bin", &data);
    let storage = Arc::new(HeldCheck {
        inner: MemoryStorage::new(),
        checking: Default::default(),
        go: tokio::sync::watch::Sender::new(false),
    });
    let mut one = config(1000, 1 << 20);
    one.max_remote_concurrency = 1;
    let vol = Volume::open(&dir.path().join("vol"), storage.clone(), one).unwrap();
    storage.inner.fail_nth(Op::Put, 4, Fault::Permanent);
    let first = vol.import_file(&src, "/movie.bin", &resuming()).await;
    assert!(first.is_err());

    let (v, s) = (vol.clone(), src.clone());
    let again = tokio::spawn(async move { v.import_file(&s, "/copy.bin", &resuming()).await });
    wait_until(|| storage.checking.load(std::sync::atomic::Ordering::SeqCst)).await;
    cleanup(vol.clone()).await;
    storage.go.send_replace(true);
    again.await.unwrap().unwrap();

    let h = vol.open_file("/copy.bin").unwrap();
    assert_eq!(vol.read(h, 0, 5510).await.unwrap(), data);
}

#[tokio::test]
async fn a_discard_spares_the_part_an_import_is_about_to_reuse() {
    cleanup_while_a_part_is_about_to_be_reused(async |vol| {
        vol.discard_import(ROOT_ID, "movie.bin").await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_deletion_pass_spares_the_part_an_import_is_about_to_reuse() {
    cleanup_while_a_part_is_about_to_be_reused(async |vol| {
        vol.process_deletions(100).await.unwrap();
    })
    .await;
}
