//! Unit tests that stop the volume at an exact point ([`Volume::hook`]): races are forced
//! instead of hoped for, and a panic at a hook point stands in for a crash of the process.

use super::*;
use crate::error::ErrorKind;
use crate::storage::{Fault, MemoryStorage, Op};
use std::sync::mpsc;

type RamCapacityObservation = Arc<Mutex<Option<(std::result::Result<(), ErrorKind>, (u64, u64))>>>;
type SpillRacer = Arc<Mutex<Option<(std::thread::JoinHandle<()>, mpsc::Receiver<()>)>>>;

type Vol = Volume<MemoryStorage>;

struct Fx {
    dir: tempfile::TempDir,
    storage: Arc<MemoryStorage>,
    cfg: VolumeConfig,
}

impl Fx {
    fn new(cache_limit: u64) -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            storage: Arc::new(MemoryStorage::new()),
            cfg: VolumeConfig {
                cache_limit,
                part_size: 1000,
                block_size: 256,
                queue: QueueConfig {
                    retry_base: Duration::ZERO,
                    max_attempts: 4,
                },
                purge_grace: Duration::ZERO,
                ..VolumeConfig::default()
            },
        }
    }

    /// Open the volume as a new process would, on OS boot `boot`.
    fn open(&self, boot: &str) -> Vol {
        let cfg = VolumeConfig {
            boot_id: Some(boot.into()),
            ..self.cfg.clone()
        };
        Volume::open(&self.dir.path().join("vol"), self.storage.clone(), cfg).unwrap()
    }
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 % 251) as u8).collect()
}

/// Create `path` with `data`, flushed; returns the open handle.
async fn put(v: &Vol, path: &str, data: &[u8]) -> Handle {
    let h = v.create(path).unwrap();
    v.write(h, 0, data).await.unwrap();
    v.flush(h).unwrap();
    h
}

async fn upload_all(v: &Vol) {
    for r in v.run_uploads(1).await.unwrap() {
        assert_eq!(r.outcome, UploadOutcome::Confirmed, "{r:?}");
    }
}

/// Run `f` once, the first time the volume passes `point`.
fn once_at(v: &Vol, point: &'static str, f: impl FnOnce() + Send + 'static) {
    let f = Mutex::new(Some(f));
    v.set_hook(move |p| {
        if p != point {
            return;
        }
        let f = lock(&f).take();
        if let Some(f) = f {
            f();
        }
    });
}

/// Run `op` on its own thread and runtime, as another caller of the volume would. The
/// receiver gets a message when `op` has finished.
fn spawn_op(
    op: impl std::future::Future<Output = ()> + Send + 'static,
) -> (std::thread::JoinHandle<()>, mpsc::Receiver<()>) {
    let (tx, rx) = mpsc::channel();
    let t = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(op);
        let _ = tx.send(());
    });
    (t, rx)
}

/// How long a hook waits for an operation that must stay blocked behind the node guard. In
/// a correct volume the wait always times out; the assertions never depend on its length.
const BLOCKED: Duration = Duration::from_millis(500);

// ---------- pause ----------

/// The writer reads the queue while its file is paused, so the queue shows nothing under way;
/// the resume lands before it looks at the pause. That is a reason to try again, not `NoSpace`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_resume_while_a_full_writer_decides_is_not_no_space() {
    let budget = crate::cache::RamBudget::new(8 * MIB);
    let fx = ram_fx(&budget);
    let v = fx.open("A");
    let h = v.create("/copy.bin").unwrap();
    fx.storage.close_gate(Op::Put);
    let v2 = v.clone();
    let (writer, done) = spawn_op(async move {
        let block = pattern(MIB as usize);
        for i in 0..6 {
            v2.write(h, i * MIB, &block).await.unwrap();
        }
    });
    let started = std::time::Instant::now();
    while fx.storage.calls(Op::Put) == 0 {
        assert!(started.elapsed() < Duration::from_secs(20), "no part sent");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let file = v.upload_progress(0).unwrap().0.remove(0);
    let (v3, node) = (v.clone(), file.node);
    let (resumed_tx, resumed) = mpsc::channel();
    once_at(&v, "make_room.paused", move || {
        // Reached only once the pause below is set: the writer is blocked until then.
        while !v3.inner.queue.is_paused(node).unwrap() {
            std::thread::sleep(Duration::from_millis(1));
        }
        // The publication changes as the copy goes on, so it is read again here.
        let file = v3.upload_progress(0).unwrap().0.remove(0);
        assert!(
            v3.set_upload_paused(&file.path, node, file.publication_id, false)
                .unwrap()
        );
        resumed_tx.send(()).unwrap();
    });
    assert!(
        v.set_upload_paused(&file.path, node, file.publication_id, true)
            .unwrap()
    );
    fx.storage.open_gate(Op::Put);

    resumed
        .recv_timeout(Duration::from_secs(20))
        .expect("the writer reached its decision");
    done.recv_timeout(Duration::from_secs(60))
        .expect("the copy ends");
    writer.join().expect("the write is not refused");
}

// ---------- handles ----------

#[tokio::test]
async fn close_releases_the_handle_even_when_the_cache_lookup_fails() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("A");
    let h = v.create("/f").unwrap();
    v.write(h, 0, b"abc").await.unwrap();
    v.inner
        .db
        .with(|c| Ok(c.execute_batch("ALTER TABLE cache_entries RENAME TO unreadable")?))
        .unwrap();
    assert!(v.close(h).is_err(), "the failure is reported");
    assert!(
        matches!(v.node_id(h), Err(CoreError::BadHandle)),
        "but the closed handle is released"
    );
}

// ---------- recovery decisions ----------

#[tokio::test]
async fn a_crash_while_discarding_unverified_data_leaves_the_published_file() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("A");
    let h = put(&v, "/f", b"published").await;
    upload_all(&v).await;
    v.write(h, 0, b"a longer edit, never flushed")
        .await
        .unwrap();
    drop(v);
    let v = fx.open("B"); // rebooted: the edit is unverified
    assert_eq!(v.unverified().unwrap().len(), 1);

    once_at(&v, "discard.index_updated", || panic!("simulated crash"));
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        v.resolve_unverified("/f", false)
    }));
    assert!(crashed.is_err());
    drop(v);

    let v = fx.open("B"); // the process starts again on the same boot
    let puts = fx.storage.calls(crate::storage::Op::Put);
    assert_eq!(v.stat("/f").unwrap().size, 9, "the published size is back");
    let h = v.open_file("/f").unwrap();
    assert_eq!(v.read(h, 0, 100).await.unwrap(), b"published");
    assert!(v.unverified().unwrap().is_empty());
    assert!(
        v.process_next().await.unwrap().is_none(),
        "the discarded edit is never uploaded"
    );
    assert_eq!(fx.storage.calls(crate::storage::Op::Put), puts);
}

#[tokio::test]
async fn discarding_unverified_data_obsoletes_staged_parts_before_the_next_edit() {
    let mut fx = Fx::new(1 << 20);
    fx.cfg.read_cache = false;
    fx.cfg.part_size = 1024;
    let v = fx.open("A");
    let original = pattern(2048);
    let h = put(&v, "/f", &original).await;
    upload_all(&v).await;
    let id = v.stat("/f").unwrap().id;

    let discarded_first = vec![0xA5; 1024];
    v.write(h, 0, &discarded_first).await.unwrap();
    assert!(matches!(
        v.spill_some(id, &[]).await.unwrap(),
        super::spill::Spilled::Uploaded
    ));

    let publication_id = v.inner.queue.upload_id(id).unwrap();
    let unresolved_upload = [0x71; 16];
    v.inner
        .db
        .tx_durable(|c| {
            c.execute(
                "INSERT INTO upload_attempts(upload_id, publication_id, node, version, idx,
                                             offset, len, block_size, overhead, dispatched)
                 VALUES (?1, ?2, ?3, 2, 1, 1024, 1024, 256, 0, 1)",
                (
                    unresolved_upload.as_slice(),
                    publication_id.as_bytes().as_slice(),
                    id as i64,
                ),
            )?;
            Ok(())
        })
        .unwrap();
    drop(v);

    let v = fx.open("B");
    assert_eq!(v.unverified().unwrap().len(), 1);
    v.resolve_unverified("/f", false).unwrap();
    let staged_after_discard: i64 = v
        .inner
        .db
        .with(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM parts WHERE node = ?1 AND version = 2 AND idx = 0
                 AND state = 'staged'",
                [id as i64],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    let attempts_after_discard: i64 = v
        .inner
        .db
        .with(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM upload_attempts WHERE upload_id = ?1",
                [unresolved_upload.as_slice()],
                |row| row.get(0),
            )?)
        })
        .unwrap();

    let new_second = vec![0x5A; 1024];
    let h = v.open_file("/f").unwrap();
    v.write(h, 1024, &new_second).await.unwrap();
    v.flush(h).unwrap();
    upload_all(&v).await;

    let mut expected = original;
    expected[1024..].copy_from_slice(&new_second);
    assert_eq!(v.read(h, 0, 2048).await.unwrap(), expected);
    assert_eq!(staged_after_discard, 0, "abandoned parts are retired");
    assert_eq!(
        attempts_after_discard, 1,
        "ambiguous uploads remain journaled"
    );
    assert_eq!(
        v.inner
            .db
            .with(|c| {
                Ok(c.query_row(
                    "SELECT COUNT(*) FROM upload_attempts WHERE upload_id = ?1",
                    [unresolved_upload.as_slice()],
                    |row| row.get::<_, i64>(0),
                )?)
            })
            .unwrap(),
        0,
        "the later upload reconciles the preserved attempt"
    );
}

// ---------- durability of the dirty transition ----------

/// Durable commits issued by the time the volume first passes `point` during `op`.
async fn durable_commits_at<F: std::future::Future<Output = Result<()>>>(
    v: &Vol,
    point: &'static str,
    op: F,
) -> u64 {
    let (db, seen) = (v.inner.db.clone(), Arc::new(Mutex::new(None)));
    let s = seen.clone();
    once_at(v, point, move || *lock(&s) = Some(db.durable_commits()));
    op.await.unwrap();
    lock(&seen).expect("the hook point was reached")
}

#[tokio::test]
async fn a_published_file_is_durably_marked_dirty_before_its_cached_bytes_change() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("A");
    let f = put(&v, "/f", &pattern(600)).await;
    let g = put(&v, "/g", &pattern(600)).await;
    upload_all(&v).await; // both are now clean, complete cache entries, reused in place
    let commits = v.inner.db.durable_commits();
    assert_eq!(
        durable_commits_at(&v, "dirty.bytes", v.write(f, 10, b"XY")).await,
        commits + 1,
        "a power loss must not leave overwritten bytes under a clean entry"
    );
    let commits = v.inner.db.durable_commits();
    assert_eq!(
        durable_commits_at(&v, "dirty.bytes", v.truncate(g, 300)).await,
        commits + 1,
        "the same holds for a truncate"
    );
    for id in [v.node_id(f).unwrap(), v.node_id(g).unwrap()] {
        let e = v.inner.cache.entry(id).unwrap().unwrap();
        assert!(e.dirty && e.unsynced);
    }
}

#[tokio::test]
async fn an_interrupted_block_write_is_not_published_after_same_boot_reopen() {
    let mut fx = Fx::new(1 << 20);
    fx.cfg.read_cache = false;
    let v = fx.open("A");
    let previous = pattern(600);
    let h = put(&v, "/f", &previous).await;
    upload_all(&v).await;
    let puts_before = fx.storage.calls(Op::Put);

    once_at(&v, "dirty.bytes", || panic!("simulated process crash"));
    let writer = v.clone();
    let edit = vec![0xEE; 256];
    let crashed = tokio::spawn(async move { writer.write(h, 0, &edit).await })
        .await
        .unwrap_err();
    assert!(crashed.is_panic());
    drop(v);

    let recovered = fx.open("A");
    assert!(
        recovered.process_next().await.unwrap().is_none(),
        "an incomplete dirty block must wait for an explicit recovery decision"
    );
    assert_eq!(recovered.unverified().unwrap().len(), 1);
    assert_eq!(fx.storage.calls(Op::Put), puts_before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn upload_recording_holds_the_node_guard_against_a_same_part_write() {
    let mut fx = Fx::new(1 << 20);
    fx.cfg.read_cache = false;
    fx.cfg.part_size = 1024;
    let v = fx.open("A");
    let h = put(&v, "/f", &pattern(500)).await;
    let id = v.node_id(h).unwrap();
    let writer_handle = v.open_file("/f").unwrap();
    let racing_writer = Arc::new(Mutex::new(None));
    let outcome = racing_writer.clone();
    let (writer_volume, writer_handle) = (v.clone(), writer_handle);
    once_at(&v, "upload.checked", move || {
        let (started_tx, started_rx) = mpsc::channel();
        let (writer, finished) = spawn_op(async move {
            let _ = started_tx.send(());
            writer_volume
                .write(writer_handle, 0, &[0xEE])
                .await
                .unwrap();
        });
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the same-part writer started");
        let finished_during_check = finished.recv_timeout(BLOCKED).is_ok();
        *lock(&outcome) = Some((writer, finished, finished_during_check));
    });

    let uploader = {
        let v = v.clone();
        tokio::spawn(async move { v.process_next().await })
    };
    uploader.await.unwrap().unwrap().unwrap();

    let (writer, finished, finished_during_check) = lock(&racing_writer)
        .take()
        .expect("the upload reached its check");
    if !finished_during_check {
        finished
            .recv_timeout(Duration::from_secs(10))
            .expect("the writer continues after the part is recorded");
    }
    writer.join().unwrap();

    let released = v.release_confirmed(id, &[]).unwrap();
    let read_handle = v.open_file("/f").unwrap();
    let actual = v.read(read_handle, 0, 500).await.unwrap();
    let mut expected = pattern(500);
    expected[0] = 0xEE;
    assert!(
        !finished_during_check,
        "the writer passed the check-to-record window"
    );
    assert_eq!(released, 0, "a stale staged copy released the new bytes");
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn each_write_to_dirty_content_rotates_its_remote_publication_identity() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("A");
    let h = v.create("/f").unwrap();
    v.write(h, 0, b"a").await.unwrap();
    let node = v.node_id(h).unwrap();
    let first = v.inner.queue.upload_id(node).unwrap();

    v.write(h, 1, b"b").await.unwrap();

    assert_ne!(
        v.inner.queue.upload_id(node).unwrap(),
        first,
        "encrypted nonce and remote message identities must change with content"
    );
}

// ---------- reads from the clean cache ----------

#[tokio::test]
async fn a_cached_read_racing_a_truncate_never_returns_invented_zeros() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("A");
    let h = put(&v, "/f", &pattern(512)).await;
    upload_all(&v).await; // clean and fully cached
    let (v2, h2) = (v.clone(), v.open_file("/f").unwrap());
    let racer = Arc::new(Mutex::new(None));
    let r = racer.clone();
    once_at(&v, "read.cache_hit", move || {
        let (t, done) = spawn_op(async move { v2.truncate(h2, 0).await.unwrap() });
        let _ = done.recv_timeout(BLOCKED); // returns at once only if nothing serializes it
        *lock(&r) = Some(t);
    });
    assert_eq!(
        v.read(h, 0, 256).await.unwrap(),
        pattern(256),
        "the published bytes: the read is ordered before the truncate"
    );
    let t = lock(&racer).take().expect("the read was a cache hit");
    t.join().unwrap();
    assert!(v.read(h, 0, 256).await.unwrap().is_empty(), "then EOF");
}

#[tokio::test]
async fn a_cached_read_racing_an_eviction_and_a_refill_never_returns_invented_zeros() {
    let fx = Fx::new(1024);
    let v = fx.open("A");
    let h = put(&v, "/a", &pattern(512)).await;
    upload_all(&v).await; // "/a" is clean and fully cached: 512 of 1024 bytes
    let (v2, h2) = (v.clone(), v.open_file("/a").unwrap());
    let racer = Arc::new(Mutex::new(None));
    let r = racer.clone();
    once_at(&v, "read.cache_hit", move || {
        let (evicted_tx, evicted) = mpsc::channel();
        let (t, done) = spawn_op(async move {
            // dirty data of another file needs the room: "/a" is evicted
            let b = v2.create("/b").unwrap();
            v2.write(b, 0, &[7; 700]).await.unwrap();
            evicted_tx.send(()).unwrap();
            // another reader caches a different block of "/a" in a fresh, sparse file
            assert_eq!(v2.read(h2, 256, 256).await.unwrap(), pattern(512)[256..]);
        });
        evicted
            .recv_timeout(Duration::from_secs(20))
            .expect("an eviction needs no guard of \"/a\": it always happens");
        let _ = done.recv_timeout(BLOCKED);
        *lock(&r) = Some(t);
    });
    assert_eq!(v.read(h, 0, 256).await.unwrap(), pattern(256));
    let t = lock(&racer).take().expect("the read was a cache hit");
    t.join().unwrap();
}

/// B5: a part that failed after its writer had returned waits in the window. Once the file has
/// changed, that failure describes bytes no longer in the file: the next writer must not fail on it.
#[tokio::test]
async fn a_stale_spill_failure_is_not_handed_to_the_next_writer() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("A");
    let h = v.create("/f").unwrap();
    v.write(h, 0, b"abc").await.unwrap();
    let id = v.stat("/f").unwrap().id;
    let epoch = lock(&v.guard(id)).epoch;
    lock(&v.spill_window(id).state).results.push_back((
        Some((epoch, 0, 3)),
        Err(crate::error::CoreError::Storage(
            crate::error::StorageError::permanent("old"),
        )),
    ));
    v.write(h, 0, b"xyz").await.unwrap(); // the bytes of that part were replaced after it was cut
    let got = v.spill_some(id, &[]).await;
    assert!(
        matches!(got, Ok(super::spill::Spilled::Superseded)),
        "a stale failure reached the next writer"
    );
}

/// B5, the other side: a failure of bytes that no write touched since they were cut is still
/// the file's current state, so it reaches the writer as before.
#[tokio::test]
async fn a_failure_of_bytes_no_write_touched_is_still_delivered() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("A");
    let h = v.create("/f").unwrap();
    v.write(h, 0, b"abc").await.unwrap();
    let id = v.stat("/f").unwrap().id;
    let epoch = lock(&v.guard(id)).epoch;
    lock(&v.spill_window(id).state).results.push_back((
        Some((epoch, 512, 1024)),
        Err(crate::error::CoreError::Storage(
            crate::error::StorageError::permanent("kept"),
        )),
    ));
    v.write(h, 0, b"xyz").await.unwrap(); // elsewhere in the file
    let got = v.spill_some(id, &[]).await;
    assert!(
        matches!(got, Err(crate::error::CoreError::Storage(_))),
        "a failure of untouched bytes was dropped"
    );
}

/// F10: the publish that makes an upload's content the file's is committed durably before the
/// cache copy of that content is dropped. A crash between the two must not leave the catalog on
/// the old content with the new bytes already gone.
#[tokio::test]
async fn the_publish_is_durable_before_the_cache_copy_is_dropped() {
    let mut fx = Fx::new(1 << 20);
    fx.cfg.read_cache = false; // the cache copy goes right after the publish
    let v = fx.open("A");
    let h = v.create("/f").unwrap();
    v.write(h, 0, &[7u8; 500]).await.unwrap();
    v.flush(h).unwrap();
    let durable_before = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let verdict = Arc::new(Mutex::new(None::<bool>));
    {
        let (v2, before, verdict) = (v.clone(), durable_before.clone(), verdict.clone());
        v.set_hook(move |point| {
            let now = v2.inner.db.durable_commits();
            match point {
                "upload.publish" => before.store(now, std::sync::atomic::Ordering::SeqCst),
                "upload.published" => {
                    let grew = now > before.load(std::sync::atomic::Ordering::SeqCst);
                    *lock(&verdict) = Some(grew);
                }
                _ => {}
            }
        });
    }
    let report = v.process_next().await.unwrap().unwrap();
    assert_eq!(report.outcome, UploadOutcome::Confirmed);
    assert_eq!(
        *lock(&verdict),
        Some(true),
        "the publish was not committed durably before the cache copy was dropped"
    );
}

/// F02: two writers that plan the same window at once must not start a part twice. The second
/// one joins the upload lock the first one holds, so both plan before either reserves a part.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn writers_planning_one_window_start_each_part_once() {
    let mut fx = Fx::new(1 << 20);
    fx.cfg.staging_limit = Some(1 << 20);
    fx.cfg.part_size = 2048;
    let v = fx.open("A");
    let h = v.create("/f").unwrap();
    v.write(h, 0, &pattern(8 * 2048)).await.unwrap();
    let id = v.stat("/f").unwrap().id;

    // Hold the first plan's parts so the second planner can keep its pre-upload plan stale.
    fx.storage.hold_each(Op::Put);
    let planners = Arc::new((Mutex::new(0usize), std::sync::Condvar::new()));
    let seen = planners.clone();
    let release_second = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let wait_for_release = release_second.clone();
    v.set_hook(move |point| {
        if point == "spill.planned" {
            let (count, cv) = &*seen;
            let mut n = count.lock().unwrap();
            *n += 1;
            let planner = *n;
            cv.notify_all();
            drop(n);
            if planner == 1 {
                let n = count.lock().unwrap();
                let _ = cv.wait_timeout_while(n, Duration::from_secs(5), |n| *n < 2);
            } else {
                let (released, cv) = &*wait_for_release;
                let released = released.lock().unwrap();
                let (released, timeout) = cv
                    .wait_timeout_while(released, Duration::from_secs(5), |released| !*released)
                    .unwrap();
                assert!(
                    *released && !timeout.timed_out(),
                    "second planner was not released"
                );
            }
        }
    });
    let first = tokio::spawn({
        let v = v.clone();
        async move { v.spill_some(id, &[]).await }
    });
    while *planners.0.lock().unwrap() < 1 {
        tokio::task::yield_now().await;
    }
    let second = tokio::spawn({
        let v = v.clone();
        async move { v.spill_some(id, &[]).await }
    });
    while *planners.0.lock().unwrap() < 2 {
        tokio::task::yield_now().await;
    }
    while fx.storage.calls(crate::storage::Op::Put) < v.inner.max_upload_parts as u64 {
        tokio::task::yield_now().await;
    }
    fx.storage
        .let_through(crate::storage::Op::Put, v.inner.max_upload_parts);
    first.await.unwrap().unwrap();
    v.stop_part_uploads(Duration::from_secs(10)).await;
    {
        let (released, cv) = &*release_second;
        *released.lock().unwrap() = true;
        cv.notify_all();
    }
    fx.storage.let_through(crate::storage::Op::Put, 100);
    second.await.unwrap().unwrap();
    v.stop_part_uploads(Duration::from_secs(10)).await;

    let staged: i64 = v
        .inner
        .db
        .with(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM parts WHERE node = ?1 AND state = 'staged'",
                [id as i64],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert!(staged > 0, "the window started parts");
    assert_eq!(
        fx.storage.calls(crate::storage::Op::Put),
        staged as u64,
        "each part was sent exactly once"
    );
}

// ---------- the write queue survives a crash at every step of a spill ----------

fn queue_fx(staging: u64) -> Fx {
    let mut fx = Fx::new(1 << 20);
    fx.cfg.staging_limit = Some(staging);
    fx.cfg.part_size = 1 << 20;
    fx
}

/// Write a stream until the volume passes `point` (it panics there, as a crash would), reopen,
/// finish the file and check that every byte is there.
async fn crash_during_spill_at(point: &'static str) {
    let fx = queue_fx(2048);
    let v = fx.open("A");
    let h = v.create("/f").unwrap();
    let data = pattern(16 * 1024);
    let hit = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = hit.clone();
    once_at(&v, point, move || {
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
        panic!("simulated crash")
    });
    let writer = {
        let (v, data) = (v.clone(), data.clone());
        spawn_op(async move {
            for (i, c) in data.chunks(512).enumerate() {
                if v.write(h, (i * 512) as u64, c).await.is_err() {
                    return;
                }
            }
        })
    };
    let _ = writer.0.join(); // the panic ended the writer
    assert!(
        hit.load(std::sync::atomic::Ordering::SeqCst),
        "the volume reached {point}"
    );
    drop(v);
    let v = fx.open("A"); // same boot: a process restart
    let h = v.open_file("/f").unwrap();
    let node = v.stat("/f").unwrap();
    let written = (node.size as usize).min(data.len());
    assert!(written > 0, "something was accepted before the crash");
    assert_eq!(
        v.read(h, 0, written).await.unwrap(),
        data[..written],
        "{point}: nothing accepted was lost"
    );
    // carry on writing where it stopped, then publish
    for (i, c) in data[written..].chunks(512).enumerate() {
        v.write(h, (written + i * 512) as u64, c).await.unwrap();
    }
    v.close(h).unwrap();
    upload_all(&v).await;
    let h = v.open_file("/f").unwrap();
    assert_eq!(v.read(h, 0, data.len()).await.unwrap(), data, "{point}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_after_a_part_was_sent_but_before_it_was_recorded_loses_nothing() {
    crash_during_spill_at("spill.sent").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_after_a_part_was_recorded_but_before_its_bytes_were_released_loses_nothing() {
    crash_during_spill_at("spill.recorded").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_spill_holds_the_node_guard_until_released_ram_is_punched() {
    let mut fx = queue_fx(2048);
    fx.cfg.memory_staging = true;
    let v = fx.open("A");
    let h = v.create("/f").unwrap();
    let data = pattern(16 * 1024);
    let racer: SpillRacer = Arc::new(Mutex::new(None));
    let r = racer.clone();
    let v2 = v.clone();
    once_at(&v, "spill.recorded", move || {
        let (t, done) = spawn_op(async move {
            v2.write(h, 0, &[0xA5]).await.unwrap();
        });
        match done.recv_timeout(BLOCKED) {
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            other => panic!("same-node writer passed the spill guard before punching: {other:?}"),
        }
        *lock(&r) = Some((t, done));
    });

    for (i, chunk) in data.chunks(512).enumerate() {
        v.write(h, (i * 512) as u64, chunk).await.unwrap();
    }
    let (racer, done) = lock(&racer)
        .take()
        .expect("the write queue should have spilled a confirmed part");
    done.recv_timeout(Duration::from_secs(20))
        .expect("the same-node writer proceeds after punching completes");
    racer.join().unwrap();

    let mut expected = data;
    expected[0] = 0xA5;
    let h = v.open_file("/f").unwrap();
    assert_eq!(v.read(h, 0, expected.len()).await.unwrap(), expected);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_spill_does_not_hold_the_writer_behind_per_block_punches() {
    const BLOCK: u64 = 256;
    let mut fx = Fx::new(1 << 20);
    let budget = crate::cache::RamBudget::new(8 * BLOCK);
    let (release_tx, release_rx) = mpsc::channel();
    let punches = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let second_punch = Arc::new(tokio::sync::Notify::new());
    fx.cfg.memory_staging = true;
    fx.cfg.staging_limit = Some(8 * BLOCK);
    fx.cfg.part_size = 4 * BLOCK;
    fx.cfg.block_size = BLOCK;
    fx.cfg.max_remote_concurrency = 1;
    fx.cfg.ram_budget = Some(budget.clone());
    let v = fx.open("A");
    let h = v.create("/f").unwrap();
    v.write(h, 0, &pattern((4 * BLOCK) as usize)).await.unwrap();
    v.write(h, 4 * BLOCK, &pattern((3 * BLOCK) as usize))
        .await
        .unwrap();
    v.write(h, 8 * BLOCK, &pattern(BLOCK as usize))
        .await
        .unwrap();
    assert_eq!(v.memory_staging_stats().0, 8 * BLOCK);
    assert_eq!(budget.used(), 8 * BLOCK);
    {
        let (punches, second, release) = (
            punches.clone(),
            second_punch.clone(),
            Mutex::new(release_rx),
        );
        v.inner.cache.set_test_hook(move |point| {
            if point == "punch.staging_locked"
                && punches.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1
            {
                second.notify_one();
                release.lock().unwrap().recv().unwrap();
            }
        });
    }

    let second_punch = second_punch.notified();
    tokio::pin!(second_punch);
    let mut writer = tokio::spawn({
        let v = v.clone();
        async move { v.write(h, 9 * BLOCK, &[0x5a; BLOCK as usize]).await }
    });
    let stopped_at_second_punch = tokio::select! {
        result = &mut writer => {
            result.unwrap().unwrap();
            false
        }
        () = &mut second_punch => {
            assert!(!writer.is_finished(), "the spill is still holding the node guard");
            assert_eq!(budget.staging_used(), 7 * BLOCK);
            release_tx.send(()).unwrap();
            writer.await.unwrap().unwrap();
            true
        }
    };

    assert!(
        !stopped_at_second_punch,
        "one confirmed part must be reclaimed in one bounded cache pass"
    );
    assert_eq!(
        punches.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "a four-block part should reclaim its exact block set in one cache pass"
    );
    assert_eq!(budget.staging_used(), 5 * BLOCK);
    assert_eq!(budget.used(), 5 * BLOCK);
}

#[tokio::test(flavor = "multi_thread")]
async fn ram_staging_cap_includes_released_blocks_until_punch_across_nodes() {
    let mut fx = queue_fx(2048);
    fx.cfg.memory_staging = true;
    let v = fx.open("A");
    let other = v.create("/other").unwrap();
    let other = v.fstat(other).unwrap();
    v.inner
        .cache
        .begin_dirty(other.id, other.version, other.size, v.inner.cfg.block_size)
        .unwrap();

    let observed: RamCapacityObservation = Arc::new(Mutex::new(None));
    let o = observed.clone();
    let v2 = v.clone();
    once_at(&v, "spill.recorded", move || {
        let result = v2
            .inner
            .cache
            .mark_resident(other.id, &[0, 1, 2, 3], 1024)
            .map_err(|error| error.kind());
        *lock(&o) = Some((result, v2.memory_staging_stats()));
    });

    let h = v.create("/f").unwrap();
    for (i, chunk) in pattern(5 * 512).chunks(512).enumerate() {
        v.write(h, (i * 512) as u64, chunk).await.unwrap();
    }

    let (result, (buffered, peak)) = lock(&observed)
        .take()
        .expect("the write queue should have released a part before punching it");
    assert_eq!(
        result,
        Err(ErrorKind::NoSpace),
        "another node cannot allocate against database space until the old RAM is reclaimed"
    );
    assert!(buffered <= 2048, "allocated RAM reached {buffered} bytes");
    assert!(peak <= 2048, "peak allocated RAM reached {peak} bytes");
}

const MIB: u64 = 1 << 20;

#[tokio::test]
async fn upload_progress_tells_an_unverified_job_from_a_queued_one() {
    let fx = Fx::new(64 * MIB);
    let v = fx.open("A");
    let h = v.create("/a.bin").unwrap();
    v.write(h, 0, b"payload").await.unwrap();
    v.close(h).unwrap();
    let node = v.resolve("/a.bin").unwrap().id;
    v.inner.queue.mark_unverified(node).unwrap();

    let (files, _) = v.upload_progress(0).unwrap();

    assert_eq!(
        files[0].state,
        super::upload_progress::UploadFileState::Unverified
    );
}

#[tokio::test]
async fn cancel_upload_refuses_an_unverified_job_and_keeps_the_file() {
    let fx = Fx::new(64 * MIB);
    let v = fx.open("A");
    let h = v.create("/a.bin").unwrap();
    v.write(h, 0, b"payload").await.unwrap();
    v.close(h).unwrap();
    let node = v.resolve("/a.bin").unwrap().id;
    let publication = *v.inner.queue.upload_id(node).unwrap().as_bytes();
    v.inner.queue.mark_unverified(node).unwrap();

    assert!(!v.cancel_upload("/a.bin", node, publication).unwrap());
    assert_eq!(v.resolve("/a.bin").unwrap().id, node);
    assert_eq!(v.unverified().unwrap().len(), 1);
}

#[tokio::test]
async fn upload_progress_reports_the_current_publication_identity() {
    let fx = Fx::new(64 * MIB);
    let v = fx.open("A");
    let h = v.create("/a.bin").unwrap();
    v.write(h, 0, b"payload").await.unwrap();
    v.close(h).unwrap();
    let node = v.resolve("/a.bin").unwrap().id;
    let expected = v.inner.queue.upload_id(node).unwrap();

    let (files, _) = v.upload_progress(0).unwrap();

    assert_eq!(files.len(), 1);
    assert_eq!(files[0].publication_id, *expected.as_bytes());
}

#[tokio::test]
async fn upload_progress_keeps_first_byte_copy_end_and_remote_confirmation_across_retry_and_ram_releases()
 {
    let budget = crate::cache::RamBudget::new(8 * MIB);
    let mut fx = Fx::new(8 * MIB);
    fx.cfg.part_size = MIB;
    fx.cfg.block_size = MIB;
    fx.cfg.memory_staging = true;
    fx.cfg.staging_limit = Some(4 * MIB);
    fx.cfg.ram_budget = Some(budget.clone());
    fx.cfg.queue.retry_base = Duration::ZERO;
    fx.storage.set_latency(Duration::from_millis(10));
    let v = fx.open("A");

    let h = v.create("/retry.bin").unwrap();
    v.write(h, 0, &vec![7; (3 * MIB) as usize]).await.unwrap();
    v.close(h).unwrap();
    let node = v.resolve("/retry.bin").unwrap().id;
    let timing = || {
        v.inner
            .db
            .with(|c| {
                Ok(c.query_row(
                    "SELECT first_byte_at, copy_finished_at, remote_confirmed_at FROM upload_jobs WHERE node = ?1",
                    [node as i64],
                    |row| {
                        Ok((
                            row.get::<_, Option<i64>>(0)?,
                            row.get::<_, Option<i64>>(1)?,
                            row.get::<_, Option<i64>>(2)?,
                        ))
                    },
                )?)
            })
            .unwrap()
    };
    let initial = v.upload_progress(0).unwrap().0.remove(0);
    let (first_byte_at, copy_finished_at, remote_confirmed_at) = timing();
    let first_byte_at = first_byte_at.unwrap();
    let copy_finished_at = copy_finished_at.unwrap();
    assert!(first_byte_at <= copy_finished_at);
    assert_eq!(initial.started_at_ms, Some(first_byte_at));
    assert_eq!(initial.finished_at_ms, None);
    assert_eq!(remote_confirmed_at, None);
    assert_eq!(budget.used(), 3 * MIB);

    fx.storage.fail_next(Op::Put, 3, Fault::Transient);
    let first_attempt = v.process_next().await.unwrap().unwrap();
    assert_eq!(first_attempt.outcome, UploadOutcome::Retry);
    let retried = v
        .upload_progress(0)
        .unwrap()
        .0
        .into_iter()
        .find(|file| file.node == node)
        .unwrap();
    assert_eq!(retried.started_at_ms, Some(first_byte_at));
    assert_eq!(retried.finished_at_ms, None);
    assert_eq!(
        timing(),
        (Some(first_byte_at), Some(copy_finished_at), None)
    );
    assert_eq!(budget.used(), 3 * MIB, "a retry cannot release dirty RAM");

    let confirmation = v.process_next().await.unwrap().unwrap();
    assert_eq!(confirmation.outcome, UploadOutcome::Confirmed);
    let confirmed = v
        .upload_progress(0)
        .unwrap()
        .0
        .into_iter()
        .find(|file| file.node == node)
        .unwrap();
    let remote_confirmed_at = timing().2.unwrap();
    assert!(remote_confirmed_at >= copy_finished_at);
    assert!(remote_confirmed_at > first_byte_at);
    assert_eq!(confirmed.started_at_ms, Some(first_byte_at));
    assert_eq!(confirmed.finished_at_ms, Some(remote_confirmed_at));
    assert_eq!(budget.used(), 0, "confirmed parts release their RAM");

    let mut releases = 1;
    for index in 0..2 {
        let h = v.create(&format!("/release-{index}.bin")).unwrap();
        v.write(h, 0, &vec![index as u8; MIB as usize])
            .await
            .unwrap();
        v.close(h).unwrap();
        assert_eq!(budget.used(), MIB);
        assert_eq!(
            v.process_next().await.unwrap().unwrap().outcome,
            UploadOutcome::Confirmed
        );
        assert_eq!(budget.used(), 0);
        releases += 1;
    }
    assert_eq!(
        releases, 3,
        "the test observes three independent RAM releases"
    );
}

/// A volume that stages its dirty 1 MiB blocks in RAM under `budget`, which volumes may share.
fn ram_fx(budget: &Arc<crate::cache::RamBudget>) -> Fx {
    let mut fx = Fx::new(64 * MIB);
    fx.cfg.part_size = MIB;
    fx.cfg.block_size = MIB;
    fx.cfg.staging_limit = Some(3 * MIB);
    fx.cfg.memory_staging = true;
    fx.cfg.ram_budget = Some(budget.clone());
    fx.cfg.stall_timeout = Duration::from_secs(10);
    fx
}

/// B's write is refused for RAM that volume A holds: A's 2 MiB leave too little of the 2.5 MiB
/// budget for B's 1 MiB block. A's uploads free that RAM while B is paused at `point`, so B must
/// try its reservation again instead of failing with `NoSpace`.
async fn a_release_while_a_write_is_paused_at(point: &'static str) {
    let budget = crate::cache::RamBudget::new(5 * MIB / 2);
    let (fa, fb) = (ram_fx(&budget), ram_fx(&budget));
    let (a, b) = (fa.open("A"), fb.open("B"));
    let ha = a.create("/a.bin").unwrap();
    a.write(ha, 0, &pattern((2 * MIB) as usize)).await.unwrap();
    a.close(ha).unwrap();
    assert_eq!(
        budget.used(),
        2 * MIB,
        "A holds 2 MiB of the 2.5 MiB budget"
    );

    // B's block is a whole MiB and only its first 100 bytes are written: the block needs 1 MiB.
    let hb = b.create("/b.bin").unwrap();
    b.truncate(hb, MIB).await.unwrap();
    let (paused_tx, paused) = mpsc::channel();
    let (resume_tx, resume) = mpsc::channel();
    once_at(&b, point, move || {
        paused_tx.send(()).unwrap();
        resume.recv().unwrap();
    });
    let outcome = Arc::new(Mutex::new(None));
    let (o, b2) = (outcome.clone(), b.clone());
    let (writer, done) = spawn_op(async move {
        let result = match b2.write(hb, 0, &[2u8; 100]).await {
            Ok(()) => b2.close(hb),
            Err(e) => Err(e),
        };
        *lock(&o) = Some(result.map_err(|e| e.kind()));
    });

    paused
        .recv_timeout(Duration::from_secs(20))
        .expect("B reached its decision");
    upload_all(&a).await;
    assert_eq!(budget.used(), 0, "A's confirmed uploads gave back its RAM");
    resume_tx.send(()).unwrap();
    done.recv_timeout(Duration::from_secs(20))
        .expect("B's write ends");
    writer.join().unwrap();
    assert_eq!(
        lock(&outcome).take(),
        Some(Ok(())),
        "B tries its reservation again once the RAM is free, instead of failing with NoSpace"
    );
    upload_all(&b).await;
    assert_eq!(budget.used(), 0, "B's upload gave back its RAM too");
}

/// A release that lands before B's first check, while B is paused at its decision.
#[tokio::test(flavor = "multi_thread")]
async fn a_release_between_a_refused_reservation_and_its_decision_is_retried() {
    a_release_while_a_write_is_paused_at("make_room.decide").await;
}

/// A release that lands after B's spill and scans and before its final decision: the last look
/// at RAM must still see it, since the first check came earlier.
#[tokio::test(flavor = "multi_thread")]
async fn a_release_after_the_first_check_is_seen_by_the_final_decision() {
    a_release_while_a_write_is_paused_at("make_room.final").await;
}

/// Another volume asking whether its write would fit must not take the RAM while it asks: B's
/// 1 MiB block fits the empty 1.5 MiB budget even with A's 1 MiB probe under way.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_probe_by_another_volume_does_not_refuse_a_write_that_fits() {
    let budget = crate::cache::RamBudget::new(3 * MIB / 2);
    let fx = ram_fx(&budget);
    let b = fx.open("B");
    let hb = b.create("/b.bin").unwrap();
    b.truncate(hb, MIB).await.unwrap(); // the block is then a whole MiB

    let (paused_tx, paused) = mpsc::channel();
    let (resume_tx, resume) = mpsc::channel();
    budget.gate_next_probe((paused_tx, resume));
    let other = budget.clone();
    let probe = std::thread::spawn(move || other.probe_staging_reservation(MIB));
    paused
        .recv_timeout(Duration::from_secs(20))
        .expect("the probe is under way");

    let written = b.write(hb, 0, &[2u8; 100]).await.map_err(|e| e.kind());
    resume_tx.send(()).unwrap();
    assert!(probe.join().unwrap(), "the probed bytes fit");
    assert_eq!(written, Ok(()), "B's write fits the budget");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ram_release_retries_the_scan_if_a_new_dirty_file_takes_the_space() {
    let budget = crate::cache::RamBudget::new(3 * MIB);
    let fx = ram_fx(&budget);
    let v = fx.open("A");
    let full = vec![1; (3 * MIB) as usize];
    let original = v.create("/original").unwrap();
    v.write(original, 0, &full).await.unwrap();
    v.close(original).unwrap();

    let target = v.create("/target").unwrap();
    let (paused_tx, paused) = mpsc::channel();
    let (resume_tx, resume) = mpsc::channel();
    once_at(&v, "make_room.final", move || {
        paused_tx.send(()).unwrap();
        resume.recv().unwrap();
    });
    let writer_volume = v.clone();
    let writer = tokio::spawn(async move { writer_volume.write(target, 0, b"retry").await });
    tokio::task::spawn_blocking(move || paused.recv_timeout(Duration::from_secs(20)))
        .await
        .unwrap()
        .expect("the writer has scanned the original dirty file");

    upload_all(&v).await;
    let replacement = v.create("/replacement").unwrap();
    v.write(replacement, 0, &full).await.unwrap();
    assert_eq!(budget.used(), 3 * MIB);
    resume_tx.send(()).unwrap();

    tokio::time::timeout(Duration::from_secs(20), writer)
        .await
        .expect("the writer finishes after a new scan")
        .unwrap()
        .expect("a new scan can spill the replacement file");
    assert_eq!(v.read(target, 0, 5).await.unwrap(), b"retry");
}

/// Settings offer any RAM buffer up to the PC's memory, at most 65535 MB (default 1024 MB); the
/// volume must honor that range instead of silently capping it lower.
#[tokio::test(flavor = "multi_thread")]
async fn ram_staging_limit_honors_up_to_65535_mib_and_defaults_to_1024_mib() {
    for (requested, effective) in [
        (None, 1024u64 << 20),
        (Some(512u64 << 20), 512 << 20),
        (Some(1024u64 << 20), 1024 << 20),
        (Some(4096u64 << 20), 4096 << 20),
        (Some(8192u64 << 20), 8192 << 20),
        (Some(65_535u64 << 20), 65_535 << 20),
        (Some(70_000u64 << 20), 65_535 << 20),
    ] {
        let mut fx = queue_fx(2048);
        fx.cfg.memory_staging = true;
        fx.cfg.staging_limit = requested;
        let v = fx.open("A");
        assert_eq!(
            v.inner.cfg.staging_limit,
            Some(effective),
            "requested {requested:?}"
        );
    }
}

#[tokio::test]
async fn clearing_the_read_cache_keeps_pending_uploads_and_refetches_confirmed_files() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("A");
    let a = put(&v, "/a", &pattern(512)).await;
    upload_all(&v).await; // "/a" is confirmed on the remote and cached clean
    let b = put(&v, "/b", &pattern(300)).await; // still waiting to upload
    let before = v.stats().unwrap().cache;
    assert!(
        before.clean_bytes > 0 && before.dirty_bytes > 0,
        "{before:?}"
    );

    let freed = v.clear_read_cache().unwrap();

    let after = v.stats().unwrap().cache;
    assert_eq!(freed, before.clean_bytes);
    assert_eq!(after.clean_bytes, 0);
    assert_eq!(after.dirty_bytes, before.dirty_bytes);
    assert_eq!(v.read(b, 0, 300).await.unwrap(), pattern(300));
    assert_eq!(v.read(a, 0, 512).await.unwrap(), pattern(512)); // downloaded again
    upload_all(&v).await; // the pending file still uploads
    assert_eq!(v.read(b, 0, 300).await.unwrap(), pattern(300));
}

#[tokio::test]
async fn unconfirmed_local_data_is_detected_without_opening_the_volume() {
    let fx = Fx::new(1 << 20);
    let root = fx.dir.path().join("vol");
    assert!(
        !has_unconfirmed_local_data(&root).unwrap(),
        "no catalog yet"
    );
    let v = fx.open("A");
    put(&v, "/a", &pattern(300)).await;
    drop(v);
    assert!(
        has_unconfirmed_local_data(&root).unwrap(),
        "waiting to upload"
    );
    let v = fx.open("B");
    upload_all(&v).await;
    drop(v);
    assert!(
        !has_unconfirmed_local_data(&root).unwrap(),
        "everything is confirmed on the remote"
    );
}

#[tokio::test]
async fn the_catalog_identity_ignores_access_times_and_follows_real_changes() {
    let fx = Fx::new(1 << 20);
    let root = fx.dir.path().join("vol");
    assert_eq!(catalog_identity(&root).unwrap(), None, "no catalog yet");
    let v = fx.open("A");
    assert_eq!(
        catalog_identity(&root).unwrap(),
        None,
        "nothing created yet"
    );
    let h = put(&v, "/a", &pattern(300)).await;
    upload_all(&v).await;
    let base = catalog_identity(&root).unwrap().expect("a file exists");
    assert_eq!(catalog_identity(&root).unwrap(), Some(base), "stable");

    // reading changes only the access time
    v.set_times(h, None, None, Some(987_654_321)).unwrap();
    assert_eq!(catalog_identity(&root).unwrap(), Some(base));

    let mut seen = vec![base];
    let mut check = |what: &str| {
        let id = catalog_identity(&root).unwrap().unwrap();
        assert!(!seen.contains(&id), "{what} must change the identity");
        seen.push(id);
    };
    v.write(h, 0, &pattern(400)).await.unwrap();
    v.flush(h).unwrap();
    upload_all(&v).await;
    check("writing");
    v.rename("/a", "/b", false).unwrap();
    check("renaming");
    v.mkdir("/dir").unwrap();
    check("creating");
    v.close(h).unwrap();
    v.delete("/b").unwrap();
    check("deleting");
}

#[tokio::test]
async fn a_cancelled_oversized_request_holds_neither_a_slot_nor_bytes() {
    let slots = Semaphore::new(2);
    let bytes = UploadBytes::new(10);
    let cancel = CancellationToken::new();
    let held = upload_permits(&slots, &bytes, 1, &cancel).await.unwrap();
    let waiting = upload_permits(&slots, &bytes, 100, &cancel);
    let stop = async {
        tokio::task::yield_now().await;
        cancel.cancel();
    };
    let (waited, ()) = tokio::join!(waiting, stop);
    assert!(waited.unwrap().is_none());
    assert_eq!(slots.available_permits(), 1);
    drop(held);

    let alone = upload_permits(&slots, &bytes, u64::MAX, &CancellationToken::new())
        .await
        .unwrap();
    assert!(alone.is_some());
    assert_eq!(bytes.permits.available_permits(), 0);
}

#[tokio::test]
async fn a_same_length_corrupt_preview_block_is_refetched_from_remote() {
    let mut fx = Fx::new(1 << 20);
    fx.cfg.read_cache = false;
    fx.cfg.preview_limit = 1 << 20;
    let v = fx.open("A");
    let bytes = pattern(512);
    let h = put(&v, "/photo.jpg", &bytes).await;
    upload_all(&v).await;
    v.preload_previews(&CancellationToken::new()).await.unwrap();

    let preview_dir = fx.dir.path().join("vol/cache").join(PREVIEW_DIR);
    let entry = std::fs::read_dir(preview_dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut corrupt = std::fs::read(&entry).unwrap();
    let len = corrupt.len();
    corrupt[0] ^= 0xff;
    std::fs::write(&entry, &corrupt).unwrap();
    assert_eq!(std::fs::metadata(&entry).unwrap().len(), len as u64);

    let gets = fx.storage.calls(Op::Get);
    assert_eq!(v.read(h, 0, bytes.len()).await.unwrap(), bytes);
    assert!(
        fx.storage.calls(Op::Get) > gets,
        "corrupt preview was refetched"
    );
}

/// 32-bit targets cap a semaphore at `usize::MAX >> 3` permits (about 512 MiB of bytes): a
/// larger upload budget must be clamped, not panic when the volume opens.
#[test]
fn an_upload_budget_over_the_semaphore_limit_is_clamped() {
    let bytes = UploadBytes::new(usize::MAX);
    assert!(bytes.weight(u64::MAX) as usize <= Semaphore::MAX_PERMITS);
}

// ---------- cancelled writes ----------

/// The upload takes its snapshot between two chunks of a write, and the write is cancelled while
/// that upload is still sending.
#[tokio::test]
async fn an_upload_that_started_mid_write_does_not_publish_it_once_cancelled() {
    let mut fx = Fx::new(1 << 20);
    fx.cfg.part_size = 2048;
    fx.cfg.staging_limit = Some(4096);
    fx.cfg.memory_staging = true;
    let v = fx.open("A");
    let h = v.create("/f").unwrap();
    v.write(h, 0, &pattern(2048)).await.unwrap();
    v.close(h).unwrap();
    let h = v.open_file("/f").unwrap();
    fx.storage.close_gate(Op::Put);

    let token = CancellationToken::new();
    let upload = Arc::new(Mutex::new(None));
    {
        let (v2, storage) = (v.clone(), fx.storage.clone());
        let (token, upload) = (token.clone(), upload.clone());
        once_at(&v, "make_room.decide", move || {
            let v3 = v2.clone();
            let running = spawn_op(async move {
                v3.run_uploads(1).await.unwrap();
            });
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            while storage.calls(Op::Put) == 0 {
                assert!(std::time::Instant::now() < deadline, "no upload started");
                std::thread::yield_now();
            }
            *lock(&upload) = Some(running);
            token.cancel();
        });
    }
    let res = v.write_cancellable(h, 2048, &pattern(8192), &token).await;
    assert_eq!(res.unwrap_err().kind(), ErrorKind::Cancelled);
    v.close(h).unwrap();
    fx.storage.open_gate(Op::Put);
    let (thread, _done) = lock(&upload).take().expect("the writer waited for room");
    thread.join().unwrap();
    v.run_uploads(1).await.unwrap();

    assert_eq!(v.stat("/f").unwrap().version, 0, "nothing published");
    assert_eq!(v.unverified().unwrap().len(), 1);
}

/// An upload can finish before the cancelled writer gets to hold the file.
#[tokio::test]
async fn holding_a_write_that_an_upload_already_took_is_not_an_error() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("A");
    put(&v, "/f", b"content").await;
    upload_all(&v).await;
    let id = v.stat("/f").unwrap().id;

    v.hold_partial_write(id).unwrap();
    assert!(v.unverified().unwrap().is_empty(), "nothing local to hold");
}

/// A RAM-backed file whose next write is split in two, with an upload that runs from start to
/// end between the chunks. `after` runs once that upload has ended, before the writer goes on.
/// Returns what the upload reported.
async fn upload_between_chunks(
    fx: &mut Fx,
    token: &CancellationToken,
    after: impl FnOnce() + Send + 'static,
) -> (Vol, Handle, Result<()>, Vec<UploadOutcome>) {
    fx.cfg.part_size = 2048;
    fx.cfg.staging_limit = Some(4096);
    fx.cfg.memory_staging = true;
    let v = fx.open("A");
    let h = v.create("/f").unwrap();
    v.write(h, 0, &pattern(2048)).await.unwrap();
    v.close(h).unwrap();
    let h = v.open_file("/f").unwrap();

    let outcomes = Arc::new(Mutex::new(Vec::new()));
    {
        let (v2, outcomes) = (v.clone(), outcomes.clone());
        once_at(&v, "make_room.decide", move || {
            let v3 = v2.clone();
            let seen = outcomes.clone();
            let (thread, done) = spawn_op(async move {
                let reports = v3.run_uploads(1).await.unwrap();
                lock(&seen).extend(reports.into_iter().map(|r| r.outcome));
            });
            done.recv_timeout(Duration::from_secs(20))
                .expect("the upload must not wait for the writer");
            thread.join().unwrap();
            after();
        });
    }
    let res = v.write_cancellable(h, 2048, &pattern(8192), token).await;
    let outcomes = lock(&outcomes).clone();
    (v, h, res, outcomes)
}

/// The upload ends before the cancel arrives: it must not have published the half write.
#[tokio::test]
async fn an_upload_that_ends_mid_write_does_not_publish_half_of_it() {
    let mut fx = Fx::new(1 << 20);
    let token = CancellationToken::new();
    let cancel = token.clone();
    let (v, h, res, _) = upload_between_chunks(&mut fx, &token, move || cancel.cancel()).await;
    assert_eq!(res.unwrap_err().kind(), ErrorKind::Cancelled);
    v.close(h).unwrap();
    v.run_uploads(1).await.unwrap();

    assert_eq!(v.stat("/f").unwrap().version, 0, "nothing published");
    assert_eq!(v.unverified().unwrap().len(), 1);
}

/// The deferred publication does not stall the writer at a buffer of two parts, and the whole
/// write is published right after it ends.
#[tokio::test]
async fn publication_deferred_mid_write_does_not_stall_the_writer() {
    let mut fx = Fx::new(1 << 20);
    let token = CancellationToken::new();
    let (v, h, res, outcomes) = upload_between_chunks(&mut fx, &token, || {}).await;
    res.unwrap();
    assert_eq!(outcomes, [UploadOutcome::Superseded], "publish deferred");
    v.close(h).unwrap();
    upload_all(&v).await;

    let node = v.stat("/f").unwrap();
    assert_eq!((node.version, node.size), (1, 10240));
    let h = v.open_file("/f").unwrap();
    let mut expected = pattern(2048);
    expected.extend(pattern(8192));
    assert_eq!(v.read(h, 0, 10240).await.unwrap(), expected);
}

#[test]
fn a_new_file_and_its_incomplete_marker_are_committed_together() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    // stands for a crash, or a sync pass, between the two commits: the marker cannot be written
    v.inner
        .db
        .tx(|c| {
            c.execute_batch(
                "CREATE TRIGGER no_marker BEFORE UPDATE OF content_lost ON nodes
                 BEGIN SELECT RAISE(ABORT, 'interrupted'); END",
            )?;
            Ok(())
        })
        .unwrap();
    assert!(v.create("/new.bin").is_err());
    assert!(
        v.list("/").unwrap().is_empty(),
        "an unmarked empty file was left visible"
    );
}

/// Regression (review 5050867866): the marker was cleared after the version was published, and a
/// failure of that second write deleted the published file.
#[tokio::test]
async fn an_imported_file_loses_its_marker_in_the_publishing_transaction() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    // stands for the disk failing right after the publication: the marker of a published file
    // can no longer be written
    v.inner
        .db
        .tx(|c| {
            c.execute_batch(
                "CREATE TRIGGER late_marker BEFORE UPDATE OF content_lost ON nodes
                 WHEN OLD.version > 0 BEGIN SELECT RAISE(ABORT, 'interrupted'); END",
            )?;
            Ok(())
        })
        .unwrap();
    let src = fx.dir.path().join("source.bin");
    std::fs::write(&src, b"content").unwrap();
    v.import_file(&src, "/new.bin", &ImportOptions::default())
        .await
        .unwrap();
    assert_eq!(v.list("/").unwrap().len(), 1);
}

/// A file that was never published and whose content was then lost, open again to save over it.
async fn lost_file(v: &Vol) -> (NodeId, Handle) {
    let h = v.create("/lost.bin").unwrap();
    v.close(h).unwrap();
    let id = v.stat("/lost.bin").unwrap().id;
    v.inner
        .db
        .tx(|c| {
            c.execute(
                "UPDATE nodes SET content_lost = 1 WHERE id = ?1",
                [id as i64],
            )?;
            Ok(())
        })
        .unwrap();
    (id, v.open_id(id).unwrap())
}

fn content_lost(v: &Vol, id: NodeId) -> i64 {
    v.inner
        .db
        .tx(|c| {
            Ok(c.query_row(
                "SELECT content_lost FROM nodes WHERE id = ?1",
                [id as i64],
                |r| r.get(0),
            )?)
        })
        .unwrap()
}

#[tokio::test]
async fn a_failed_truncate_leaves_a_lost_file_lost_after_close() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    let (id, h) = lost_file(&v).await;
    assert!(v.truncate(h, MAX_FILE_SIZE + 1).await.is_err());
    v.close(h).unwrap();
    assert_eq!(content_lost(&v, id), 1);
    // saving over it for real still works
    let h = v.open_id(id).unwrap();
    v.truncate(h, 0).await.unwrap();
    v.close(h).unwrap();
    assert_eq!(content_lost(&v, id), 0);
}

#[tokio::test]
async fn a_cancelled_truncate_leaves_a_lost_file_lost_after_close() {
    let mut fx = Fx::new(1 << 20);
    fx.cfg.memory_staging = true;
    let v = fx.open("boot");
    let (id, h) = lost_file(&v).await;
    // the truncate waits for the writer lock held here, and is cancelled while it waits
    let writer = v.write_lock(id).lock_owned().await;
    let token = CancellationToken::new();
    let (result, ()) = tokio::join!(v.truncate_cancellable(h, 5, &token), async {
        token.cancel()
    });
    assert!(matches!(result, Err(CoreError::Cancelled)));
    drop(writer);
    v.close(h).unwrap();
    assert_eq!(content_lost(&v, id), 1);
}

#[tokio::test]
async fn an_abandoned_truncate_leaves_a_lost_file_lost_after_close() {
    let mut fx = Fx::new(1 << 20);
    fx.cfg.memory_staging = true;
    let v = fx.open("boot");
    let (id, h) = lost_file(&v).await;
    // the truncate waits for the writer lock held here, and is dropped while it waits
    let writer = v.write_lock(id).lock_owned().await;
    tokio::select! {
        biased;
        _ = v.truncate(h, 5) => panic!("the writer lock is held"),
        () = std::future::ready(()) => {}
    }
    drop(writer);
    v.close(h).unwrap();
    assert_eq!(content_lost(&v, id), 1);
}

#[tokio::test]
async fn cancelling_one_truncate_leaves_the_other_handle_to_save_a_lost_file() {
    let mut fx = Fx::new(1 << 20);
    fx.cfg.memory_staging = true;
    let v = fx.open("boot");
    let (id, a) = lost_file(&v).await;
    let b = v.open_id(id).unwrap();
    let writer = v.write_lock(id).lock_owned().await;
    let (first, second) = (CancellationToken::new(), CancellationToken::new());
    let (cancelled, saved, ()) = tokio::join!(
        v.truncate_cancellable(a, 5, &first),
        v.truncate_cancellable(b, 5, &second),
        async {
            first.cancel();
            drop(writer);
        }
    );
    assert!(matches!(cancelled, Err(CoreError::Cancelled)));
    saved.unwrap();
    v.close(b).unwrap();
    assert_eq!(content_lost(&v, id), 0);
    v.close(a).unwrap();
    assert_eq!(content_lost(&v, id), 0);
}

/// Regression (review 5054518592): the second handle saw the first one's provisional marker and
/// claimed nothing, so cancelling the first left the second's completed save marked as lost.
#[tokio::test]
async fn a_cancelled_truncate_does_not_keep_another_handle_from_saving_a_lost_file() {
    let mut fx = Fx::new(1 << 20);
    fx.cfg.memory_staging = true;
    let v = fx.open("boot");
    let (id, a) = lost_file(&v).await;
    let b = v.open_file("/lost.bin").unwrap();
    let writer = v.write_lock(id).lock_owned().await;
    let mut first = Box::pin(v.truncate(a, 5));
    let mut second = Box::pin(v.truncate(b, 5));
    tokio::select! {
        biased;
        _ = &mut first => panic!("the writer lock is held"),
        _ = &mut second => panic!("the writer lock is held"),
        () = std::future::ready(()) => {}
    }
    drop(first);
    drop(writer);
    second.await.unwrap();
    v.close(b).unwrap();
    assert_eq!(content_lost(&v, id), 0);
    v.close(a).unwrap();
    assert_eq!(content_lost(&v, id), 0);
}

#[tokio::test]
async fn a_cancelled_second_truncate_does_not_undo_the_first_ones_save_of_a_lost_file() {
    let mut fx = Fx::new(1 << 20);
    fx.cfg.memory_staging = true;
    let v = fx.open("boot");
    let (id, a) = lost_file(&v).await;
    let b = v.open_file("/lost.bin").unwrap();
    let writer = v.write_lock(id).lock_owned().await;
    let mut first = Box::pin(v.truncate(a, 5));
    let mut second = Box::pin(v.truncate(b, 5));
    tokio::select! {
        biased;
        _ = &mut first => panic!("the writer lock is held"),
        _ = &mut second => panic!("the writer lock is held"),
        () = std::future::ready(()) => {}
    }
    drop(second);
    drop(writer);
    first.await.unwrap();
    v.close(b).unwrap();
    v.close(a).unwrap();
    assert_eq!(content_lost(&v, id), 0);
}

/// Two handles save over a lost file; the one that claimed it first goes away without closing.
#[tokio::test]
async fn abandoning_one_saver_of_a_lost_file_leaves_the_other_one_to_complete_it() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    for second_truncates_first in [true, false] {
        let (id, a) = lost_file(&v).await;
        let b = v.open_file("/lost.bin").unwrap();
        v.truncate(a, 0).await.unwrap();
        if second_truncates_first {
            v.truncate(b, 0).await.unwrap();
            v.abandon(a).unwrap();
        } else {
            v.abandon(a).unwrap();
            v.truncate(b, 0).await.unwrap();
        }
        v.close(b).unwrap();
        assert_eq!(content_lost(&v, id), 0, "{second_truncates_first}");
        v.delete("/lost.bin").unwrap();
    }
}

#[tokio::test]
async fn truncating_a_file_another_handle_is_creating_does_not_complete_it() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    let a = v.create("/new.bin").unwrap();
    let id = v.stat("/new.bin").unwrap().id;
    let b = v.open_file("/new.bin").unwrap();
    v.truncate(b, 0).await.unwrap();
    v.close(b).unwrap();
    assert_eq!(content_lost(&v, id), 2);
    v.close(a).unwrap();
    assert_eq!(content_lost(&v, id), 0);
}

#[tokio::test]
async fn a_save_over_a_lost_file_left_open_by_a_crash_is_lost_again() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    let (id, h) = lost_file(&v).await;
    v.truncate(h, 0).await.unwrap();
    drop(v);
    assert_eq!(content_lost(&fx.open("boot"), id), 1);
}

#[tokio::test]
async fn a_completion_the_database_refused_is_retried_by_the_next_one() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    let h = v.create("/new.bin").unwrap();
    let id = v.stat("/new.bin").unwrap().id;
    v.write(h, 0, b"data").await.unwrap();
    let sql = |s: &str| v.inner.db.tx(|c| Ok(c.execute_batch(s)?)).unwrap();
    sql(
        "CREATE TRIGGER refuse BEFORE UPDATE OF content_lost ON nodes
         BEGIN SELECT RAISE(ABORT, 'refused'); END",
    );
    assert!(v.finish_writes(h).is_err());
    sql("DROP TRIGGER refuse");
    v.close(h).unwrap();
    assert_eq!(content_lost(&v, id), 0);
    let open_write: i64 = v
        .inner
        .db
        .tx(|c| {
            Ok(c.query_row(
                "SELECT open_write FROM cache_entries WHERE node = ?1",
                [id as i64],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(open_write, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn finish_writes_does_not_clear_open_write_for_a_racing_handle() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot-A");
    let first = v.create("/f").unwrap();
    v.write(first, 0, b"first").await.unwrap();
    let second = v.open_file("/f").unwrap();
    let id = v.stat("/f").unwrap().id;

    let (checked_tx, checked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let (dirty_tx, dirty_rx) = mpsc::channel();
    let release_rx = Mutex::new(release_rx);
    v.set_hook(move |point| match point {
        "finish.open_write_checked" => {
            checked_tx.send(()).unwrap();
            release_rx.lock().unwrap().recv().unwrap();
        }
        "dirty.bytes" => {
            let _ = dirty_tx.send(());
        }
        _ => {}
    });

    let closing = v.clone();
    let (close_thread, close_done) = spawn_op(async move { closing.close(first).unwrap() });
    checked_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("the first close reached its last-writer check");

    let writing = v.clone();
    let (started_tx, started_rx) = mpsc::channel();
    let (write_thread, write_done) = spawn_op(async move {
        started_tx.send(()).unwrap();
        writing.write(second, 5, b"second").await.unwrap();
    });
    started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("the second writer started");
    let reached_dirty_write_before_clear = dirty_rx.recv_timeout(BLOCKED).is_ok();

    release_tx.send(()).unwrap();
    close_done
        .recv_timeout(Duration::from_secs(5))
        .expect("the first close completes");
    write_done
        .recv_timeout(Duration::from_secs(5))
        .expect("the second write completes");
    close_thread.join().unwrap();
    write_thread.join().unwrap();

    assert!(
        !reached_dirty_write_before_clear,
        "a new writer must not pass the open-write check before it is cleared"
    );
    assert!(
        v.inner.cache.open_write(id).unwrap(),
        "the racing handle's open-write marker must survive the earlier close"
    );
    drop(v);

    let recovered = fx.open("boot-A");
    assert_eq!(
        recovered.upload_state("/f").unwrap().unwrap().state,
        crate::queue::JobState::Unverified,
        "an open writer must not become a queued publication after a process restart"
    );
}

#[test]
fn an_empty_catalog_file_is_read_as_no_catalog_and_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let catalog = dir.path().join("catalog.db");
    std::fs::write(&catalog, b"").unwrap();
    assert!(!has_unconfirmed_local_data(dir.path()).unwrap());
    assert_eq!(std::fs::metadata(&catalog).unwrap().len(), 0);
    assert_eq!(catalog_identity(dir.path()).unwrap(), None);
    assert_eq!(std::fs::metadata(&catalog).unwrap().len(), 0);
}

/// What a refused size change must leave as it was: the size, the accounted and RAM bytes,
/// and the cache rows (entry bytes, base length, resident blocks).
fn accounting(v: &Vol, id: NodeId) -> (u64, u64, u64, u64, i64, i64, i64) {
    let size = v.inner.catalog.get(id).unwrap().size;
    let cache = v.stats().unwrap().cache;
    let (bytes, base_len, blocks) = v
        .inner
        .db
        .tx(|c| {
            Ok(c.query_row(
                "SELECT bytes, base_len,
                        (SELECT COUNT(*) FROM dirty_blocks WHERE node = ?1)
                 FROM cache_entries WHERE node = ?1",
                [id as i64],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?)
        })
        .unwrap();
    let ram = v.memory_staging_stats().0;
    (
        size,
        cache.used,
        cache.dirty_bytes,
        ram,
        bytes,
        base_len,
        blocks,
    )
}

/// Regression (review 5055477969): the marker was claimed after the new size was committed, so a
/// refused claim reported an applied truncate as failed.
#[tokio::test]
async fn a_truncate_the_marker_refuses_does_not_change_the_length() {
    for memory_staging in [false, true] {
        let mut fx = Fx::new(1 << 20);
        fx.cfg.memory_staging = memory_staging;
        let v = fx.open("boot");
        let (id, h) = lost_file(&v).await;
        v.write(h, 0, b"content").await.unwrap();
        v.inner
            .db
            .tx(|c| {
                c.execute_batch(
                    "CREATE TRIGGER refuse BEFORE UPDATE OF content_lost ON nodes
                     BEGIN SELECT RAISE(ABORT, 'refused'); END",
                )?;
                Ok(())
            })
            .unwrap();
        let before = accounting(&v, id);
        assert_eq!(before.0, 7);
        for len in [2, 7, 20, 600] {
            assert!(v.truncate(h, len).await.is_err());
            assert_eq!(
                accounting(&v, id),
                before,
                "ram {memory_staging}, len {len}"
            );
        }
    }
}

/// Regression (comment 5056118840): a growing write refused by the catalog left the file's
/// cached bytes accounted, and held in RAM, at the refused length.
#[tokio::test]
async fn a_growing_write_the_catalog_refuses_keeps_the_accounting() {
    for memory_staging in [false, true] {
        let mut fx = Fx::new(1 << 20);
        fx.cfg.memory_staging = memory_staging;
        let v = fx.open("boot");
        let h = v.create("/a.bin").unwrap();
        let id = v.stat("/a.bin").unwrap().id;
        v.write(h, 0, b"content").await.unwrap();
        v.inner
            .db
            .tx(|c| {
                c.execute_batch(
                    "CREATE TRIGGER refuse BEFORE UPDATE OF size ON nodes
                     BEGIN SELECT RAISE(ABORT, 'refused'); END",
                )?;
                Ok(())
            })
            .unwrap();
        let before = accounting(&v, id);
        // within the resident block, and into a new one
        for offset in [16, 600] {
            assert!(v.write(h, offset, b"more").await.is_err());
            assert_eq!(
                accounting(&v, id),
                before,
                "ram {memory_staging}, at {offset}"
            );
        }
    }
}

#[tokio::test]
async fn an_import_killed_with_its_process_leaves_no_file_and_can_be_retried() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    let src = fx.dir.path().join("source.bin");
    std::fs::write(&src, pattern(3000)).unwrap();
    let opts = ImportOptions::default();
    fx.storage.close_gate(Op::Put);
    // dropped while the parts are being sent: no cleanup runs, as when the process is killed
    tokio::select! {
        _ = v.import_file(&src, "/new.bin", &opts) => panic!("the gate is closed"),
        () = tokio::time::sleep(Duration::from_millis(50)) => {}
    }
    assert_eq!(v.list("/").unwrap().len(), 1);
    drop(v);
    fx.storage.open_gate(Op::Put);
    let v = fx.open("boot");
    assert!(v.list("/").unwrap().is_empty(), "a 0-byte file was left");
    v.import_file(&src, "/new.bin", &opts).await.unwrap();
    assert_eq!(v.stat("/new.bin").unwrap().size, 3000);
}

/// Regression (review 5055477969): a shrink dropped the cached tail before the catalog accepted
/// the new length, so a refused commit left the old length over zeros.
#[tokio::test]
async fn a_failed_shrink_keeps_every_byte() {
    for memory_staging in [false, true] {
        for len in [0, 5, 4096, 70_000] {
            let mut fx = Fx::new(1 << 20);
            fx.cfg.memory_staging = memory_staging;
            let v = fx.open("boot");
            let data = pattern(100_000);
            let h = v.create("/a.bin").unwrap();
            v.write(h, 0, &data).await.unwrap(); // no flush: RAM data cannot be
            v.inner
                .db
                .tx(|c| {
                    c.execute_batch(
                        "CREATE TRIGGER refuse BEFORE UPDATE OF size ON nodes
                         BEGIN SELECT RAISE(ABORT, 'refused'); END",
                    )?;
                    Ok(())
                })
                .unwrap();
            assert!(v.truncate(h, len).await.is_err());
            assert_eq!(v.stat("/a.bin").unwrap().size, 100_000);
            assert!(
                v.read(h, 0, data.len()).await.unwrap() == data,
                "bytes lost: ram {memory_staging}, len {len}"
            );
        }
    }
}

/// A crash between the commit of a shrink and the cut of the cache file leaves old bytes past
/// the end. Growing the file again must not bring them back.
#[tokio::test]
async fn bytes_left_past_the_end_never_return_when_the_file_grows() {
    for by_write in [false, true] {
        let fx = Fx::new(1 << 20);
        let v = fx.open("boot");
        let h = put(&v, "/a.bin", &pattern(100)).await;
        let id = v.stat("/a.bin").unwrap().id;
        v.inner.catalog.set_size(id, 10).unwrap();
        if by_write {
            v.write(h, 50, b"x").await.unwrap();
        } else {
            v.truncate(h, 51).await.unwrap();
        }
        let got = v.read(h, 0, 51).await.unwrap();
        assert_eq!(got[..10], pattern(10)[..]);
        assert_eq!(got[10..50], [0; 40], "by_write {by_write}");
    }
}

/// Review 6515541472: closing one handle cleared the marker another one set in the window
/// between the "is anyone writing?" check and the clear.
#[test]
fn closing_a_handle_keeps_the_marker_of_a_writer_that_starts_meanwhile() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let a = v.create("/f.bin").unwrap();
    rt.block_on(v.write(a, 0, b"aaaa")).unwrap();
    let b = v.open_file("/f.bin").unwrap();
    let id = v.stat("/f.bin").unwrap().id;
    let second = Arc::new(Mutex::new(None));
    let (v2, slot) = (v.clone(), second.clone());
    once_at(&v, "finish.open_write_checked", move || {
        let v3 = v2.clone();
        let (t, done) = spawn_op(async move { v3.write(b, 4, b"bb").await.unwrap() });
        let _ = done.recv_timeout(BLOCKED);
        *lock(&slot) = Some(t);
    });
    v.close(a).unwrap();
    lock(&second).take().unwrap().join().unwrap();
    assert!(v.inner.cache.open_write(id).unwrap());
    v.abandon(b).unwrap();
    assert_eq!(v.inner.queue.unverified_nodes().unwrap(), vec![id]);
}

/// A flush takes what the handle had written; bytes a write in progress adds after it are
/// still that handle's unfinished content.
#[tokio::test]
async fn a_flush_during_a_write_does_not_disown_the_bytes_written_after_it() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    let h = put(&v, "/f.bin", b"aaaa").await;
    let id = v.stat("/f.bin").unwrap().id;
    let v2 = v.clone();
    once_at(&v, "write.step", move || v2.flush(h).unwrap());
    v.write(h, 4, b"bb").await.unwrap();
    v.abandon(h).unwrap();
    assert_eq!(v.inner.queue.unverified_nodes().unwrap(), vec![id]);
}

/// The truncate saw no size change before it waited for its turn, but made one.
#[tokio::test]
async fn a_truncate_that_waited_behind_a_resize_still_marks_its_handle() {
    let mut fx = Fx::new(1 << 20);
    fx.cfg.memory_staging = true;
    let v = fx.open("boot");
    let w = v.create("/f.bin").unwrap();
    v.write(w, 0, b"aaaaa").await.unwrap();
    v.close(w).unwrap();
    let id = v.stat("/f.bin").unwrap().id;
    let a = v.open_file("/f.bin").unwrap();
    let b = v.open_file("/f.bin").unwrap();
    let writer = v.write_lock(id).lock_owned().await;
    let mut grow = Box::pin(v.truncate(b, 10));
    let mut cut = Box::pin(v.truncate(a, 5));
    tokio::select! {
        biased;
        _ = &mut grow => panic!("the writer lock is held"),
        _ = &mut cut => panic!("the writer lock is held"),
        () = std::future::ready(()) => {}
    }
    drop(writer);
    grow.await.unwrap();
    cut.await.unwrap();
    v.close(b).unwrap();
    v.abandon(a).unwrap();
    assert_eq!(v.inner.queue.unverified_nodes().unwrap(), vec![id]);
}

/// Run `op` while shutdown persistence stands at `point`, giving it time to get through if
/// nothing holds it back; returns once both are done.
fn persist_with_racer(
    v: &Vol,
    point: &'static str,
    op: impl std::future::Future<Output = ()> + Send + 'static,
) {
    let racer: SpillRacer = Arc::default();
    let slot = racer.clone();
    let op = Mutex::new(Some(op));
    v.inner.cache.set_test_hook(move |p| {
        if p != point {
            return;
        }
        let Some(op) = lock(&op).take() else {
            return;
        };
        let (thread, done) = spawn_op(op);
        let done = match done.recv_timeout(BLOCKED) {
            Ok(()) => {
                let (tx, rx) = mpsc::channel();
                tx.send(()).unwrap();
                rx
            }
            Err(_) => done,
        };
        *lock(&slot) = Some((thread, done));
    });
    v.persist_pending_writes_to_disk().unwrap();
    let (thread, done) = lock(&racer).take().expect("persistence passed the point");
    done.recv_timeout(Duration::from_secs(5))
        .expect("the racing write completes");
    thread.join().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_racing_the_shutdown_sync_stays_marked_unsynced() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot-A");
    let h = put(&v, "/f", b"synced").await;
    v.write(h, 0, b"before").await.unwrap();
    let id = v.stat("/f").unwrap().id;

    let writing = v.clone();
    persist_with_racer(&v, "persist.synced", async move {
        writing.write(h, 0, b"racing").await.unwrap();
    });

    assert!(
        v.inner.cache.entry(id).unwrap().unwrap().unsynced,
        "bytes written after the fsync must stay marked unsynced"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_racing_the_shutdown_ram_spill_is_not_lost() {
    let mut fx = Fx::new(1 << 20);
    fx.cfg.memory_staging = true;
    let v = fx.open("boot-A");
    let h = v.create("/f").unwrap();
    v.write(h, 0, b"before").await.unwrap();

    let writing = v.clone();
    persist_with_racer(&v, "persist.copied", async move {
        writing.write(h, 0, b"racing").await.unwrap();
    });

    assert_eq!(v.read(h, 0, 6).await.unwrap(), b"racing");
}

/// A second writer of a file marks it as half written for its own split write. The first one,
/// still returning, must not clear that mark.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_first_writer_does_not_clear_the_second_writers_partial_mark() {
    use std::sync::atomic::AtomicBool;

    let mut fx = Fx::new(1 << 20);
    fx.cfg.part_size = 2048;
    fx.cfg.memory_staging = true;
    let v = fx.open("A");
    let h = v.create("/f").unwrap();
    let id = v.stat("/f").unwrap().id;

    let parked = Arc::new(AtomicBool::new(false));
    let (release, released) = mpsc::channel::<()>();
    let racer: SpillRacer = Arc::new(Mutex::new(None));
    {
        let (v2, racer, parked) = (v.clone(), racer.clone(), parked.clone());
        let released = Mutex::new(released);
        let first_ended = AtomicBool::new(false);
        v.set_hook(move |point| match point {
            "write.ended" if !first_ended.swap(true, Ordering::SeqCst) => {
                let v3 = v2.clone();
                *lock(&racer) = Some(spawn_op(async move {
                    v3.write(h, 0, &pattern(3000)).await.unwrap();
                }));
                // runs out when the second writer has to wait for the first one
                let started = std::time::Instant::now();
                while !parked.load(Ordering::SeqCst) && started.elapsed() < BLOCKED {
                    std::thread::yield_now();
                }
            }
            // the second writer stops here, its mark set, until the test has looked
            "write.step"
                if first_ended.load(Ordering::SeqCst) && !parked.swap(true, Ordering::SeqCst) =>
            {
                lock(&released)
                    .recv_timeout(Duration::from_secs(20))
                    .unwrap();
            }
            _ => {}
        });
    }
    v.write(h, 0, &pattern(3000)).await.unwrap();

    let started = std::time::Instant::now();
    while !parked.load(Ordering::SeqCst) {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "no second writer"
        );
        std::thread::yield_now();
    }
    let marked = lock(&v.guard(id)).partial_write;
    release.send(()).unwrap();
    let (thread, _done) = lock(&racer).take().expect("the second writer started");
    thread.join().unwrap();

    assert!(marked, "the second writer is half way and lost its mark");
    assert!(!lock(&v.guard(id)).partial_write, "both writes ended");
}

/// Regression: a catalog that could not be looked up was taken for none, and restoring removes
/// what is not a catalog. A NUL byte makes the lookup itself fail on every system.
#[test]
fn a_catalog_that_cannot_be_looked_up_is_not_absent() {
    let dir = tempfile::tempdir().unwrap();
    assert!(!try_holds_a_catalog(dir.path()).unwrap());
    assert!(try_holds_a_catalog(Path::new("a\0b")).is_err());
}

/// Regression: a failed catalog read was taken for a changed file, so a part just sent with a
/// bundle was recorded as garbage. A row that cannot be decoded stands for a failed read.
#[tokio::test]
async fn a_failed_catalog_read_is_not_a_changed_file() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    let h = put(&v, "/f", b"data").await;
    v.close(h).unwrap();
    let node = v.stat("/f").unwrap();
    let (target, len) = (node.version + 1, node.size);
    assert!(v.is_version_read(node.id, target, len).unwrap());
    assert!(!v.is_version_read(node.id + 1000, target, len).unwrap());

    let db = rusqlite::Connection::open(fx.dir.path().join("vol").join("catalog.db")).unwrap();
    db.execute(
        "UPDATE nodes SET atime = 'x' WHERE id = ?1",
        [node.id as i64],
    )
    .unwrap();
    assert!(v.is_version_read(node.id, target, len).is_err());
}

/// A queued small file whose node cannot be read back until `set_atime(1)` repairs it.
async fn unreadable_job(fx: &Fx) -> (Vol, NodeId, rusqlite::Connection) {
    let v = fx.open("boot");
    v.set_bundle_limit(1000);
    let h = put(&v, "/f", b"data").await;
    v.close(h).unwrap();
    let node = v.stat("/f").unwrap().id;
    let db = rusqlite::Connection::open(fx.dir.path().join("vol").join("catalog.db")).unwrap();
    set_atime(&db, node, "x");
    (v, node, db)
}

fn set_atime(db: &rusqlite::Connection, node: NodeId, atime: impl rusqlite::ToSql) {
    db.execute(
        "UPDATE nodes SET atime = ?1 WHERE id = ?2",
        (atime, node as i64),
    )
    .unwrap();
}

/// Regression: the job was claimed, the read after it failed, and it stayed claimed with no
/// worker.
#[tokio::test]
async fn a_failed_read_after_a_claim_gives_the_job_back() {
    let fx = Fx::new(1 << 20);
    let (v, node, db) = unreadable_job(&fx).await;
    assert!(v.run_uploads(1).await.is_err());

    set_atime(&db, node, 1);
    let reports = v.run_uploads(1).await.unwrap();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].outcome, UploadOutcome::Confirmed);
}

/// Regression: the same in the pass a writer runs when it needs room.
#[tokio::test]
async fn a_failed_read_under_ram_pressure_gives_the_job_back() {
    let fx = Fx::new(1 << 20);
    let (v, node, db) = unreadable_job(&fx).await;
    let token = CancellationToken::new();
    assert!(v.process_batch(&token).await.is_err());

    set_atime(&db, node, 1);
    let reports = v.process_batch(&token).await.unwrap().expect("a due job");
    assert_eq!(reports[0].outcome, UploadOutcome::Confirmed);
}

/// Two queued small files. The second cannot be read, which fails the pass after the first one
/// was classified. Whoever releases the first job sees it claimed again at once, as by another
/// uploader.
async fn job_claimed_again_on_release(fx: &Fx) -> (Vol, NodeId) {
    let v = fx.open("boot");
    v.set_bundle_limit(1000);
    for path in ["/a", "/b"] {
        let h = put(&v, path, b"data").await;
        v.close(h).unwrap();
    }
    let (a, b) = (v.stat("/a").unwrap().id, v.stat("/b").unwrap().id);
    let db = rusqlite::Connection::open(fx.dir.path().join("vol").join("catalog.db")).unwrap();
    set_atime(&db, b, "x");
    db.execute_batch(
        "CREATE TABLE taken(node INTEGER);
         CREATE TRIGGER claim_again AFTER UPDATE OF state ON upload_jobs
         WHEN old.state = 'uploading' AND new.state = 'queued'
              AND NOT EXISTS (SELECT 1 FROM taken)
         BEGIN
             INSERT INTO taken VALUES (new.node);
             UPDATE upload_jobs SET state = 'uploading' WHERE node = new.node;
         END;",
    )
    .unwrap();
    (v, a)
}

fn job_state(v: &Vol, node: NodeId) -> crate::queue::JobState {
    v.inner.queue.job(node).unwrap().unwrap().state
}

/// Regression: two guards released one claim, and the second release took the job from whoever
/// had claimed it in between.
#[tokio::test]
async fn a_failed_bundle_pass_under_ram_pressure_releases_its_job_once() {
    let fx = Fx::new(1 << 20);
    let (v, a) = job_claimed_again_on_release(&fx).await;
    assert!(v.process_batch(&CancellationToken::new()).await.is_err());
    assert_eq!(job_state(&v, a), crate::queue::JobState::Uploading);
}

/// Regression: the same in the background uploader.
#[tokio::test]
async fn a_failed_bundle_upload_releases_its_job_once() {
    let fx = Fx::new(1 << 20);
    let (v, a) = job_claimed_again_on_release(&fx).await;
    assert!(v.run_uploads(1).await.is_err());
    assert_eq!(job_state(&v, a), crate::queue::JobState::Uploading);
}

/// Regression: a member already settled after a failed bundle send stayed on the grouper's list,
/// so a later error released it again, from whoever had claimed it in between.
#[tokio::test]
async fn a_settled_bundle_member_is_not_released_again() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    v.set_bundle_limit(1000);
    // their own bytes: identical ones would be sent once, not share a document
    for path in ["/a", "/b"] {
        let h = put(&v, path, path.as_bytes()).await;
        v.close(h).unwrap();
    }
    let (a, b) = (v.stat("/a").unwrap().id, v.stat("/b").unwrap().id);
    let db = rusqlite::Connection::open(fx.dir.path().join("vol").join("catalog.db")).unwrap();
    // `a` is claimed again as soon as it is settled, and `b` cannot be settled at all
    db.execute_batch(&format!(
        "CREATE TABLE taken(node INTEGER);
         CREATE TRIGGER claim_again AFTER UPDATE OF state ON upload_jobs
         WHEN new.node = {a} AND old.state = 'uploading' AND new.state = 'queued'
              AND NOT EXISTS (SELECT 1 FROM taken)
         BEGIN
             INSERT INTO taken VALUES (new.node);
             UPDATE upload_jobs SET state = 'uploading' WHERE node = new.node;
         END;
         CREATE TRIGGER unsettled BEFORE UPDATE ON upload_jobs
         WHEN new.node = {b} AND old.state = 'uploading'
         BEGIN SELECT RAISE(ABORT, 'injected'); END;"
    ))
    .unwrap();
    fx.storage.fail_next(Op::Put, 1, Fault::Transient);

    assert!(v.process_batch(&CancellationToken::new()).await.is_err());
    assert_eq!(fx.storage.calls(Op::Put), 1, "one document for both");
    assert_eq!(job_state(&v, a), crate::queue::JobState::Uploading);
}

/// Regression: `flush` looked for other writers before its fsync and promoted on that answer, so
/// a file another handle began to change meanwhile was queued half written.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_begun_during_a_flush_keeps_the_file_out_of_the_queue() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    let a = v.create("/f").unwrap();
    v.write(a, 0, b"first").await.unwrap();
    let b = v.open_file("/f").unwrap();
    let id = v.stat("/f").unwrap().id;

    let writing = v.clone();
    once_at(&v, "flush.fsynced", move || {
        let (thread, _done) = spawn_op(async move {
            writing.write(b, 0, b"half").await.unwrap();
        });
        thread.join().unwrap();
    });
    v.flush(a).unwrap();

    assert_eq!(job_state(&v, id), crate::queue::JobState::Staged);
}

/// Regression: the same in `close`, which checked for writers without the node guard.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_write_slips_between_a_close_check_and_its_promotion() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    let a = v.create("/f").unwrap();
    v.write(a, 0, b"first").await.unwrap();
    let b = v.open_file("/f").unwrap();

    let writing = v.clone();
    let slipped: Arc<Mutex<Option<bool>>> = Arc::default();
    let racer: SpillRacer = Arc::default();
    let (seen, slot) = (slipped.clone(), racer.clone());
    once_at(&v, "close.checked", move || {
        let (thread, done) = spawn_op(async move {
            writing.write(b, 0, b"half").await.unwrap();
        });
        *lock(&seen) = Some(done.recv_timeout(BLOCKED).is_ok());
        *lock(&slot) = Some((thread, done));
    });
    v.close(a).unwrap();

    let (thread, _done) = lock(&racer).take().expect("close passed the point");
    thread.join().unwrap();
    assert_eq!(*lock(&slipped), Some(false));
}

/// Regression: nothing was sent until a whole group had been read, however long that took.
#[tokio::test]
async fn a_slow_group_is_sent_with_what_it_has() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    v.set_bundle_limit(1000);
    for path in ["/a", "/b", "/c", "/d"] {
        let h = put(&v, path, path.as_bytes()).await;
        v.close(h).unwrap();
    }
    v.inner
        .bundle_gather_ms
        .store(1, std::sync::atomic::Ordering::SeqCst);
    *lock(&v.inner.hook) = Some(Arc::new(|point| {
        if point == "bundle.member" {
            std::thread::sleep(Duration::from_millis(20));
        }
    }));

    let reports = v
        .process_batch(&CancellationToken::new())
        .await
        .unwrap()
        .unwrap();

    assert_eq!(reports.len(), 2, "{reports:?}");
}

#[tokio::test]
async fn deleted_files_are_counted_once_and_folders_are_not() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    v.mkdir("/dir").unwrap();
    for path in ["/dir/a", "/dir/b"] {
        let h = put(&v, path, b"data").await;
        v.close(h).unwrap();
    }
    for path in ["/dir/a", "/dir/b", "/dir"] {
        v.delete(path).unwrap();
    }

    assert_eq!(v.take_deleted_files(), 2);
    assert_eq!(v.take_deleted_files(), 0);
}

#[tokio::test]
async fn a_file_moved_to_the_trash_is_counted_as_deleted() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    v.default_trash_days(30).unwrap();
    let h = put(&v, "/a", b"data").await;
    v.close(h).unwrap();

    v.delete("/a").unwrap();

    assert_eq!(v.trash().unwrap().len(), 1);
    assert_eq!(v.take_deleted_files(), 1);
    assert!(v.take_delete_costs().0 > Duration::ZERO);
}

/// A dirty file on disk that no one has flushed: its writer only closed it.
async fn unflushed_file(v: &Vol) {
    let h = v.create("/a").unwrap();
    v.write(h, 0, b"data").await.unwrap();
    v.close(h).unwrap();
}

// Explorer opens every file it deletes; each cleanup of a handle that changed nothing fsynced
#[tokio::test]
async fn settling_a_handle_that_wrote_nothing_flushes_nothing() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    unflushed_file(&v).await;
    let reader = v.open_file("/a").unwrap();
    let before = v.sync_counters();

    v.settle_writes(reader).unwrap();

    assert_eq!(v.sync_counters(), before);
    assert_eq!(v.take_delete_costs().1, 0);
}

#[tokio::test]
async fn settling_a_handle_that_wrote_makes_the_file_durable() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    let h = v.create("/a").unwrap();
    v.write(h, 0, b"data").await.unwrap();
    let before = v.sync_counters();

    v.settle_writes(h).unwrap();

    let after = v.sync_counters();
    assert_eq!(after.file_fsyncs, before.file_fsyncs + 1);
    assert!(after.durable_commits > before.durable_commits);
    assert_eq!(v.take_delete_costs().1, 1);
}

#[tokio::test]
async fn the_time_spent_deleting_is_reported_once() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    unflushed_file(&v).await;
    v.delete("/a").unwrap();

    assert!(v.take_delete_costs().0 > Duration::ZERO);
    assert_eq!(v.take_delete_costs().0, Duration::ZERO);
}

/// Two queued small files, and the next job that is given back fails to be.
async fn two_jobs_and_a_failing_requeue(fx: &Fx) -> (Vol, NodeId) {
    let v = fx.open("boot");
    v.set_bundle_limit(1000);
    for path in ["/a", "/b"] {
        let h = put(&v, path, b"data").await;
        v.close(h).unwrap();
    }
    let b = v.stat("/b").unwrap().id;
    v.inner
        .queue
        .requeue_fails
        .store(true, std::sync::atomic::Ordering::SeqCst);
    (v, b)
}

/// Regression: a member left to the ordinary path was taken off the grouper's list before it
/// was given back, so a failed requeue left it claimed for good.
#[tokio::test]
async fn a_failed_requeue_of_a_busy_member_is_tried_again() {
    let fx = Fx::new(1 << 20);
    let (v, b) = two_jobs_and_a_failing_requeue(&fx).await;
    let _busy = v.upload_lock(b).try_lock_owned().unwrap();

    assert!(v.process_batch(&CancellationToken::new()).await.is_err());
    assert_eq!(job_state(&v, b), crate::queue::JobState::Queued);
}

/// Regression: the same for a member the RAM budget had no room for.
#[tokio::test]
async fn a_failed_requeue_of_a_member_without_room_is_tried_again() {
    let budget = crate::cache::RamBudget::new(64);
    let mut fx = Fx::new(1 << 20);
    fx.cfg.ram_budget = Some(budget.clone());
    let (v, b) = two_jobs_and_a_failing_requeue(&fx).await;
    // room for one file of four bytes
    let _taken = budget.try_reserve_owned(60).unwrap();

    assert!(v.process_batch(&CancellationToken::new()).await.is_err());
    assert_eq!(job_state(&v, b), crate::queue::JobState::Queued);
}

// ---------- a first file deleted while its round waits ----------

/// Nothing is left to send of a file deleted while its job waited for the grouper: the job is
/// dropped, and the round is not an error that would abort the other uploads with it.
#[tokio::test]
async fn a_first_file_deleted_while_its_round_waits_is_a_dropped_job() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    v.set_bundle_limit(1000);
    let h = put(&v, "/a", b"data").await;
    v.close(h).unwrap();

    let grouping = v.inner.bundling.lock().await;
    let token = CancellationToken::new();
    let (round, ()) = tokio::join!(v.process_batch(&token), async {
        v.delete("/a").unwrap();
        drop(grouping);
    });

    let reports = round.unwrap().unwrap();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].outcome, UploadOutcome::Dropped);
    assert_eq!(fx.storage.calls(Op::Put), 0);
}

// ---------- a queued job and a writer ----------

/// The job was queued by the last close; a handle opened since has changed part of the file
/// and is not done. What is on disk then is half old, half new, and is not to be published.
#[tokio::test]
async fn a_queued_file_being_rewritten_is_not_sent() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    let h = put(&v, "/f", b"first version").await;
    let node = v.stat("/f").unwrap().id;
    v.close(h).unwrap();
    let b = v.open_file("/f").unwrap();
    v.write(b, 0, b"half").await.unwrap();

    v.process_next().await.unwrap();
    assert_eq!(fx.storage.calls(Op::Put), 0);
    assert_eq!(job_state(&v, node), crate::queue::JobState::Staged);

    v.close(b).unwrap();
    upload_all(&v).await;
    assert_eq!(job_state(&v, node), crate::queue::JobState::RemoteConfirmed);
}

/// The same for a small file that would travel in a bundle, first of the round or not.
#[tokio::test]
async fn a_queued_small_file_being_rewritten_is_left_out_of_the_bundle() {
    for busy in 0..2 {
        let fx = Fx::new(1 << 20);
        let v = fx.open("boot");
        v.set_bundle_limit(1000);
        let paths = ["/a", "/b"];
        for path in paths {
            let h = put(&v, path, b"first version").await;
            v.close(h).unwrap();
        }
        let node = v.stat(paths[busy]).unwrap().id;
        let h = v.open_file(paths[busy]).unwrap();
        v.write(h, 0, b"half").await.unwrap();

        v.process_batch(&CancellationToken::new()).await.unwrap();
        v.process_batch(&CancellationToken::new()).await.unwrap();
        assert_eq!(
            job_state(&v, node),
            crate::queue::JobState::Staged,
            "{busy}"
        );

        v.close(h).unwrap();
        upload_all(&v).await;
        assert_eq!(
            job_state(&v, node),
            crate::queue::JobState::RemoteConfirmed,
            "{busy}"
        );
    }
}

// ---------- a refused truncate ----------

/// A truncate refused before it touched the file does not make its handle a writer: the job
/// queued by the last close still goes out while that handle stays open.
#[tokio::test]
async fn a_refused_truncate_does_not_hold_back_the_queued_file() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    let h = put(&v, "/f", b"first version").await;
    v.close(h).unwrap();
    let b = v.open_file("/f").unwrap();

    let refused = v.truncate(b, MAX_FILE_SIZE + 1).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::TooLarge);

    upload_all(&v).await;
    assert_eq!(fx.storage.calls(Op::Put), 1);
    v.close(b).unwrap();
}

/// The same through the truncate that the caller can cancel.
#[tokio::test]
async fn a_refused_cancellable_truncate_does_not_hold_back_the_queued_file() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    let h = put(&v, "/f", b"first version").await;
    v.close(h).unwrap();
    let b = v.open_file("/f").unwrap();

    let token = CancellationToken::new();
    let refused = v
        .truncate_cancellable(b, MAX_FILE_SIZE + 1, &token)
        .await
        .unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::TooLarge);

    upload_all(&v).await;
    assert_eq!(fx.storage.calls(Op::Put), 1);
    v.close(b).unwrap();
}

/// The same for a truncate that has to fetch a block and finds the remote out of reach.
#[tokio::test]
async fn a_truncate_that_cannot_fetch_does_not_hold_back_the_queued_file() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    let h = put(&v, "/f", &pattern(700)).await;
    v.close(h).unwrap();
    upload_all(&v).await;
    v.clear_read_cache().unwrap();
    let h = v.open_file("/f").unwrap();
    v.write(h, 0, b"x").await.unwrap();
    v.close(h).unwrap();
    let b = v.open_file("/f").unwrap();

    fx.storage.fail_always(Op::Get, Fault::Transient);
    v.truncate(b, 600).await.unwrap_err();
    fx.storage.clear_faults();

    upload_all(&v).await;
    let node = v.stat("/f").unwrap().id;
    assert_eq!(job_state(&v, node), crate::queue::JobState::RemoteConfirmed);
    v.close(b).unwrap();
}

/// The same for a growing truncate the RAM buffer has no room for.
#[tokio::test]
async fn a_truncate_without_room_does_not_hold_back_the_queued_file() {
    let mut fx = Fx::new(1 << 20);
    fx.cfg.memory_staging = true;
    fx.cfg.staging_limit = Some(150);
    fx.cfg.stall_timeout = Duration::from_millis(200);
    let v = fx.open("boot");
    let h = v.create("/f").unwrap();
    v.write(h, 0, &pattern(100)).await.unwrap();
    v.close(h).unwrap();
    let node = v.stat("/f").unwrap().id;
    let b = v.open_file("/f").unwrap();
    // out of the queue for now, so the writer cannot make room by sending it
    let set_state = |state: &str| {
        v.inner
            .db
            .tx(|c| {
                c.execute("UPDATE upload_jobs SET state = ?1", [state])?;
                Ok(())
            })
            .unwrap();
    };

    set_state("staged");
    let refused = v.truncate(b, 200).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::NoSpace);
    set_state("queued");

    upload_all(&v).await;
    assert_eq!(job_state(&v, node), crate::queue::JobState::RemoteConfirmed);
    v.close(b).unwrap();
}

/// The same for a write that has to fetch a block and finds the remote out of reach.
#[tokio::test]
async fn a_write_that_cannot_fetch_does_not_hold_back_the_queued_file() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    let h = put(&v, "/f", &pattern(700)).await;
    v.close(h).unwrap();
    upload_all(&v).await;
    v.clear_read_cache().unwrap();
    let h = v.open_file("/f").unwrap();
    v.write(h, 0, b"x").await.unwrap();
    v.close(h).unwrap();
    let b = v.open_file("/f").unwrap();

    fx.storage.fail_always(Op::Get, Fault::Transient);
    v.write(b, 600, b"y").await.unwrap_err();
    fx.storage.clear_faults();

    upload_all(&v).await;
    let node = v.stat("/f").unwrap().id;
    assert_eq!(job_state(&v, node), crate::queue::JobState::RemoteConfirmed);
    v.close(b).unwrap();
}

/// The same for a growing write the RAM buffer has no room for.
#[tokio::test]
async fn a_write_without_room_does_not_hold_back_the_queued_file() {
    let mut fx = Fx::new(1 << 20);
    fx.cfg.memory_staging = true;
    fx.cfg.staging_limit = Some(150);
    fx.cfg.stall_timeout = Duration::from_millis(200);
    let v = fx.open("boot");
    let h = v.create("/f").unwrap();
    v.write(h, 0, &pattern(100)).await.unwrap();
    v.close(h).unwrap();
    let node = v.stat("/f").unwrap().id;
    let b = v.open_file("/f").unwrap();
    // out of the queue for now, so the writer cannot make room by sending it
    let set_state = |state: &str| {
        v.inner
            .db
            .tx(|c| {
                c.execute("UPDATE upload_jobs SET state = ?1", [state])?;
                Ok(())
            })
            .unwrap();
    };

    set_state("staged");
    let refused = v.write(b, 100, &pattern(100)).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::NoSpace);
    set_state("queued");

    upload_all(&v).await;
    assert_eq!(job_state(&v, node), crate::queue::JobState::RemoteConfirmed);
    v.close(b).unwrap();
}

/// A part is only confirmed once what the remote hands back is what was sent.
#[tokio::test]
async fn a_verified_upload_that_reads_back_wrong_is_sent_again() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("a");
    v.set_verify_uploads(true);
    v.close(put(&v, "/f", &pattern(500)).await).unwrap();
    fx.storage.corrupt_next_gets(1);

    let reports = v.run_uploads(1).await.unwrap();
    assert_eq!(reports[0].outcome, UploadOutcome::Retry, "{reports:?}");
    upload_all(&v).await;

    assert_eq!(fx.storage.calls(Op::Put), 2);
    assert_eq!(fx.storage.part_count(), 1, "the bad copy is removed");
    assert_eq!(v.stats().unwrap().queue.pending_bytes, 0);
}

#[tokio::test]
async fn a_verified_upload_that_never_reads_back_is_never_reported_done() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("a");
    v.set_verify_uploads(true);
    v.close(put(&v, "/f", &pattern(500)).await).unwrap();
    fx.storage.corrupt_next_gets(100);

    let reports = v.run_uploads(1).await.unwrap();

    assert!(
        reports
            .iter()
            .all(|r| r.outcome != UploadOutcome::Confirmed),
        "{reports:?}"
    );
    let queue = v.stats().unwrap().queue;
    assert_eq!(
        (queue.failed, queue.failed_bytes),
        (1, 500),
        "kept, not dropped"
    );
}

#[tokio::test]
async fn verifying_reads_each_byte_back_once_and_is_opt_in_for_the_library() {
    for (on, downloaded) in [(false, 0), (true, 500)] {
        let fx = Fx::new(1 << 20);
        let v = fx.open("a");
        v.set_verify_uploads(on);
        v.close(put(&v, "/f", &pattern(500)).await).unwrap();
        upload_all(&v).await;
        assert_eq!(fx.storage.get_bytes(), downloaded, "verify {on}");
    }
}

/// Every write rotates the remote publication id, but the window holds the one it last listed.
#[tokio::test]
async fn cancel_and_pause_take_the_identity_listed_while_the_same_copy_is_writing() {
    let fx = Fx::new(64 * MIB);
    let v = fx.open("A");
    let h = v.create("/a.bin").unwrap();
    v.write(h, 0, b"first").await.unwrap();
    let listed = v.upload_progress(0).unwrap().0.remove(0);
    v.write(h, 5, b"more").await.unwrap();

    assert!(
        v.set_upload_paused("/a.bin", listed.node, listed.publication_id, true)
            .unwrap(),
        "the pause was refused while the same copy went on"
    );
    assert!(
        v.cancel_upload("/a.bin", listed.node, listed.publication_id)
            .unwrap(),
        "the cancel was refused while the same copy went on"
    );
}

/// Another file's permanent upload error, met while making room, is not this writer's error.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn another_files_large_upload_error_does_not_fail_this_writer() {
    let budget = crate::cache::RamBudget::new(2 * MIB);
    let fx = ram_fx(&budget);
    let v = fx.open("A");
    let h = v.create("/other.bin").unwrap();
    v.write(h, 0, &pattern(2 * MIB as usize)).await.unwrap();
    v.close(h).unwrap();
    fx.storage.fail_next(
        Op::Put,
        2, // both parts in flight
        Fault::Permanent,
    );

    let mine = v.create("/mine.bin").unwrap();
    v.write(mine, 0, b"x").await.unwrap();
}

/// The same for a file too small for a part, which only the queue can send.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn another_files_queued_upload_error_does_not_fail_this_writer() {
    let budget = crate::cache::RamBudget::new(2 * MIB);
    let mut fx = ram_fx(&budget);
    fx.cfg.block_size = MIB / 2;
    let v = fx.open("A");
    for path in ["/one.bin", "/two.bin", "/three.bin", "/four.bin"] {
        let h = v.create(path).unwrap();
        v.write(h, 0, &pattern(MIB as usize / 2)).await.unwrap();
        v.close(h).unwrap();
    }
    // every one of them: nothing frees room
    fx.storage.fail_next(Op::Put, 4, Fault::Permanent);

    let mine = v.create("/mine.bin").unwrap();
    let error = v.write(mine, 0, b"x").await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NoSpace, "{error}");
}

/// A copy of a file already on the drive hashes each part before sending it. The program goes on
/// writing further into the file meanwhile, which says nothing about that part: the copy must not
/// fail with "content changed during the upload".
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn writing_on_does_not_fail_the_duplicate_check_of_an_earlier_part() {
    let budget = crate::cache::RamBudget::new(8 * MIB);
    let fx = ram_fx(&budget);
    let v = fx.open("A");
    let data = pattern((6 * MIB) as usize);
    let a = v.create("/a.bin").unwrap();
    for (i, block) in data.chunks(MIB as usize).enumerate() {
        v.write(a, i as u64 * MIB, block).await.unwrap();
    }
    v.close(a).unwrap();
    upload_all(&v).await;

    let b = v.create("/b.bin").unwrap();
    let node = v.node_of(b).unwrap();
    let checks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (v2, seen) = (v.clone(), checks.clone());
    v.set_hook(move |p| {
        if p == "spill.reuse" {
            seen.fetch_add(1, Ordering::SeqCst);
            // what a write past every part under check does to the file's state
            lock(&v2.guard(node)).bump(100 * MIB, 101 * MIB);
        }
    });
    for (i, block) in data.chunks(MIB as usize).enumerate() {
        v.write(b, i as u64 * MIB, block).await.unwrap();
    }
    assert!(checks.load(Ordering::SeqCst) > 0, "no part was checked");
    v.set_hook(|_| {}); // the program is done writing
    v.close(b).unwrap();
    upload_all(&v).await;
    let b = v.open_file("/b.bin").unwrap();
    assert_eq!(v.read(b, 0, data.len()).await.unwrap(), data);
}

// ---------- part size and buffer changed while a file is being written ----------

/// Write a file eight times the RAM buffer, calling `change` halfway, then upload it. The file
/// keeps the part size it started with (`part` blocks), so every write succeeds and the content
/// arrives; a file started afterwards gets `next` blocks.
async fn settings_change_mid_file(part: u64, next: u64, change: fn(&Vol)) {
    const BLOCK: u64 = 256;
    let mut fx = Fx::new(1 << 20);
    fx.cfg.memory_staging = true;
    fx.cfg.staging_limit = Some(8 * BLOCK);
    fx.cfg.block_size = BLOCK;
    fx.cfg.stall_timeout = Duration::from_secs(10);
    let v = fx.open("A");
    v.set_part_size(part * BLOCK);
    let data = pattern((64 * BLOCK) as usize);
    let h = v.create("/big").unwrap();
    let mut shown = 0;
    for (i, chunk) in data.chunks(BLOCK as usize).enumerate() {
        if i == 32 {
            change(&v);
            shown = v.upload_progress(0).unwrap().0.remove(0).part_size_bytes;
        }
        v.write(h, i as u64 * BLOCK, chunk).await.unwrap();
    }
    v.close(h).unwrap();
    upload_all(&v).await;
    assert_eq!(v.stats().unwrap().queue.failed, 0);
    let h = v.open_file("/big").unwrap();
    assert_eq!(v.read(h, 0, data.len()).await.unwrap(), data);
    assert_eq!(shown, part * BLOCK);

    let h = v.create("/next").unwrap();
    v.write(h, 0, b"x").await.unwrap();
    v.close(h).unwrap();
    let progress = v.upload_progress(0).unwrap().0.remove(0);
    assert_eq!(progress.part_size_bytes, next * BLOCK);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_larger_part_size_chosen_mid_file_applies_to_the_next_file() {
    settings_change_mid_file(2, 4, |v| v.set_part_size(4 * 256)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_smaller_part_size_chosen_mid_file_applies_to_the_next_file() {
    settings_change_mid_file(4, 2, |v| v.set_part_size(2 * 256)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_buffer_shrunk_below_the_part_size_mid_file_does_not_fail_it() {
    settings_change_mid_file(4, 1, |v| v.set_staging_limit(2 * 256)).await;
}

/// Each pass of the grouper used to read every copy in the queue again, only to give it back:
/// the cost of one file grew with the queue.
#[tokio::test]
async fn the_grouper_reads_each_queued_file_about_once() {
    let mut fx = Fx::new(1 << 30);
    // the usual part size: the fixture's 1000 bytes would hold ten files a group
    fx.cfg.part_size = 32 * MIB;
    let v = fx.open("b1");
    v.set_bundle_limit(512);
    // a slow runner must not split the passes
    v.inner.bundle_gather_ms.store(600_000, Ordering::SeqCst);
    for i in 0..300 {
        let h = put(&v, &format!("/old{i}"), format!("{i:>100}").as_bytes()).await;
        v.close(h).unwrap();
    }
    upload_all(&v).await;
    for i in 0..300 {
        let new = i + 300;
        for (path, n) in [(format!("/new{i}"), new), (format!("/again{i}"), i)] {
            let h = put(&v, &path, format!("{n:>100}").as_bytes()).await;
            v.close(h).unwrap();
        }
    }
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = reads.clone();
    v.set_hook(move |p| {
        if p == "bundle.member" {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    });

    upload_all(&v).await;

    let reads = reads.load(std::sync::atomic::Ordering::SeqCst);
    assert!(reads <= 700, "{reads} reads for 600 files");
}

/// The copy goes on while its first part is on the wire: the part still shows as being sent.
#[tokio::test]
async fn upload_progress_keeps_a_part_on_the_wire_while_the_copy_goes_on() {
    let budget = Arc::new(crate::cache::RamBudget::new(8 * MIB));
    let mut fx = ram_fx(&budget);
    fx.cfg.block_size = 64 * 1024;
    let v = fx.open("A");
    fx.storage.stall_puts_after(256 * 1024);
    let h = v.create("/big.iso").unwrap();
    let data = vec![7; (2 * MIB) as usize];
    v.write(h, 0, &data).await.unwrap();
    v.start_ready_parts(h, 0, data.len() as u64).await.unwrap();
    let sent = || v.upload_progress(0).unwrap().0.remove(0).bytes_sent;
    tokio::time::timeout(Duration::from_secs(5), async {
        while sent() != 256 * 1024 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("a part sent a quarter of the way never showed as such");

    v.write(h, 2 * MIB, &[7; 1024]).await.unwrap();

    let file = v.upload_progress(0).unwrap().0.remove(0);
    assert_eq!((file.in_flight_parts, file.bytes_sent), (1, 256 * 1024));
    fx.storage.resume_puts();
}

/// Cancel all: a file never sent leaves the drive, one already sent keeps what was sent, and
/// hundreds of files cost one durable commit.
#[tokio::test]
async fn cancelling_every_upload_keeps_what_was_sent_and_commits_once() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("A");
    let h = v.create("/sent").unwrap();
    v.write(h, 0, &pattern(100)).await.unwrap();
    v.close(h).unwrap();
    assert_eq!(
        v.process_next().await.unwrap().unwrap().outcome,
        UploadOutcome::Confirmed
    );
    let h = v.open_file("/sent").unwrap();
    v.write(h, 100, &pattern(50)).await.unwrap();
    v.close(h).unwrap();
    for index in 0..200 {
        let h = v.create(&format!("/waiting-{index}")).unwrap();
        v.write(h, 0, &[1; 10]).await.unwrap();
        v.close(h).unwrap();
    }
    let still_copying = v.create("/copying").unwrap();
    v.write(still_copying, 0, &[1; 10]).await.unwrap();

    let commits = v.inner.db.durable_commits();
    assert_eq!(v.cancel_all_uploads().unwrap(), 202);
    assert_eq!(v.inner.db.durable_commits(), commits + 1);

    assert_eq!(v.stat("/sent").unwrap().size, 100);
    assert!(v.stat("/waiting-0").is_err());
    assert!(v.stat("/copying").is_err());
    assert!(v.upload_progress(i64::MAX).unwrap().0.is_empty());
    assert!(v.process_next().await.unwrap().is_none());
}

/// "Cancel all" that rolls back halfway must give the files back with their data.
async fn a_failed_cancel_all_keeps_the_data_of(fx: Fx) {
    let v = fx.open("A");
    let data = pattern(100);
    let mut ids = Vec::new();
    for path in ["/first", "/second"] {
        let h = v.create(path).unwrap();
        v.write(h, 0, &data).await.unwrap();
        v.close(h).unwrap();
        ids.push(v.stat(path).unwrap().id);
    }
    v.inner
        .db
        .with(|c| {
            c.execute_batch(&format!(
                "CREATE TRIGGER refuse BEFORE DELETE ON cache_entries WHEN OLD.node = {}
                 BEGIN SELECT RAISE(ABORT, 'refused'); END",
                ids[1]
            ))?;
            Ok(())
        })
        .unwrap();

    assert!(v.cancel_all_uploads().is_err());

    for path in ["/first", "/second"] {
        let h = v.open_file(path).unwrap();
        assert_eq!(v.read(h, 0, 100).await.unwrap(), data, "{path}");
    }
}

#[tokio::test]
async fn a_failed_cancel_all_keeps_the_data_on_disk() {
    a_failed_cancel_all_keeps_the_data_of(Fx::new(1 << 20)).await;
}

#[tokio::test]
async fn a_failed_cancel_all_keeps_the_data_in_ram() {
    a_failed_cancel_all_keeps_the_data_of(ram_fx(&crate::cache::RamBudget::new(8 * MIB))).await;
}

/// Regression (review 6562700305): the local copy went before the commit, so a delete whose
/// commit failed kept the file listed with its only content gone.
#[tokio::test]
async fn a_delete_whose_commit_fails_keeps_the_local_copy() {
    let fx = Fx::new(1 << 20);
    let v = fx.open("boot");
    let data = pattern(1000);
    let h = put(&v, "/f.bin", &data).await;
    v.close(h).unwrap();
    let sql = |sql: &str| v.inner.db.with(|c| Ok(c.execute_batch(sql)?)).unwrap();
    // a deferred foreign key is only checked by COMMIT, so the delete fails exactly there
    sql(
        "CREATE TABLE refused(node REFERENCES nodes(id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER refuse AFTER DELETE ON cache_entries
         BEGIN INSERT INTO refused VALUES (-1); END;",
    );
    assert!(v.delete("/f.bin").is_err());
    sql("DROP TRIGGER refuse");

    let h = v.open_file("/f.bin").unwrap();
    assert_eq!(v.read(h, 0, data.len()).await.unwrap(), data);
    v.close(h).unwrap();
    upload_all(&v).await;
}
