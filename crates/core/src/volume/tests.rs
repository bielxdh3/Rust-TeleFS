//! Unit tests that stop the volume at an exact point ([`Volume::hook`]): races are forced
//! instead of hoped for, and a panic at a hook point stands in for a crash of the process.

use super::*;
use crate::storage::MemoryStorage;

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
