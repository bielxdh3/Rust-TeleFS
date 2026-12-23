#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use telefs_core::crypto::MasterKey;
use telefs_core::queue::QueueConfig;
use telefs_core::storage::MemoryStorage;
use telefs_core::volume::{Handle, UploadOutcome, Volume, VolumeConfig};

pub type Vol = Volume<MemoryStorage>;

pub struct Fx {
    pub dir: tempfile::TempDir,
    pub storage: Arc<MemoryStorage>,
    pub vol: Vol,
    pub cfg: VolumeConfig,
    pub key: Option<MasterKey>,
}

pub fn config(part_size: u64, cache_limit: u64) -> VolumeConfig {
    VolumeConfig {
        purge_grace: Duration::ZERO,
        direct_mode: false,
        boot_id: None,
        cache_limit,
        cache_retention: None,
        staging_limit: None,
        memory_staging: false,
        stall_timeout: Duration::from_secs(5),
        preview_limit: 0,
        read_cache: true,
        cache_dir: None,
        sparse: None,
        part_size,
        block_size: 256,
        queue: QueueConfig {
            retry_base: Duration::ZERO,
            max_attempts: 4,
        },
        max_remote_concurrency: 4,
        disk_free_reserve_percent: 0,
        free_space: None,
        ram_budget: None,
    }
}

impl Fx {
    pub fn new(part_size: u64, cache_limit: u64) -> Self {
        Self::with_config(config(part_size, cache_limit))
    }

    pub fn with_config(cfg: VolumeConfig) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(MemoryStorage::new());
        let vol = Volume::open(&dir.path().join("vol"), storage.clone(), cfg.clone()).unwrap();
        Self {
            dir,
            storage,
            vol,
            cfg,
            key: None,
        }
    }

    /// A volume that encrypts every uploaded block with `key`.
    pub fn encrypted(part_size: u64, cache_limit: u64, key: MasterKey) -> Self {
        let mut fx = Self::new(part_size, cache_limit);
        fx.key = Some(key);
        fx.reopen();
        fx
    }

    fn open_vol(&self) -> Vol {
        match &self.key {
            Some(k) => {
                Volume::open_encrypted(&self.root(), self.storage.clone(), self.cfg.clone(), k)
                    .unwrap()
            }
            None => Volume::open(&self.root(), self.storage.clone(), self.cfg.clone()).unwrap(),
        }
    }

    pub fn root(&self) -> PathBuf {
        self.dir.path().join("vol")
    }

    /// Drop the open volume (closing its files), as a process exit would.
    fn close(&mut self) {
        let parked = Volume::open(
            &self.dir.path().join("parked"),
            self.storage.clone(),
            self.cfg.clone(),
        )
        .unwrap();
        drop(std::mem::replace(&mut self.vol, parked));
    }

    /// Simulate a restart: drop the volume and open the same directory again.
    pub fn reopen(&mut self) {
        self.close();
        self.vol = self.open_vol();
    }

    /// Restart with an empty cache directory, so every read must come from the remote.
    pub fn reopen_with_cold_cache(&mut self) {
        self.close();
        for e in std::fs::read_dir(self.root().join("cache")).unwrap() {
            std::fs::remove_file(e.unwrap().path()).unwrap();
        }
        self.vol = self.open_vol();
    }

    /// Write `data` to a new file and flush it; returns the open handle. In RAM mode the data is
    /// queued but not durable, so the flush reports that instead of succeeding (F01).
    pub async fn put_file(&self, path: &str, data: &[u8]) -> Handle {
        let h = self.vol.create(path).unwrap();
        self.vol.write(h, 0, data).await.unwrap();
        if self.cfg.memory_staging {
            let e = self.vol.flush(h).unwrap_err();
            assert_eq!(e.kind(), telefs_core::error::ErrorKind::Io);
        } else {
            self.vol.flush(h).unwrap();
        }
        h
    }

    pub async fn upload_all(&self) {
        let reports = self.vol.run_uploads(2).await.unwrap();
        assert!(
            reports
                .iter()
                .all(|r| r.outcome == UploadOutcome::Confirmed),
            "{reports:?}"
        );
    }
}

pub fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 % 251) as u8).collect()
}

/// Poll until `cond` holds, failing the test after 20 seconds instead of hanging CI.
pub async fn wait_until(mut cond: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !cond() {
        assert!(
            std::time::Instant::now() < deadline,
            "condition not reached within 20 s"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}
