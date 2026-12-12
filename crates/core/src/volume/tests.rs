//! Unit tests that need the volume's internals.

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
