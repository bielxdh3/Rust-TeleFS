//! Write path shared by the WinFsp callback and its tests: resolves `WriteToEndOfFile` and
//! `ConstrainedIo` against the file size, and makes appends atomic per file.

use crate::translate;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use telefs_core::catalog::NodeId;
use telefs_core::error::Result;
use telefs_core::storage::RemoteStorage;
use telefs_core::volume::{Handle, Volume};

/// One lock per file that has had a write-to-EOF, so "read size, then write there" is atomic
/// between handles. Core's own per-file lock only covers the inner `write`, not the size read.
#[derive(Default)]
pub struct AppendLocks(Mutex<HashMap<NodeId, Arc<Mutex<()>>>>);

impl AppendLocks {
    fn lock_for(&self, id: NodeId) -> Arc<Mutex<()>> {
        let mut m = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        // Entries nobody else holds are dropped, so the map does not grow with the number of files.
        m.retain(|_, l| Arc::strong_count(l) > 1);
        m.entry(id).or_default().clone()
    }
}

/// Performs one WinFsp `Write`; returns the number of bytes written (0 when constrained I/O
/// starts at or beyond EOF).
/// Position and flags of one `Write` request.
#[derive(Clone, Copy)]
pub struct WriteReq {
    pub offset: u64,
    pub to_end: bool,
    pub constrained: bool,
}

pub fn write<S: RemoteStorage>(
    vol: &Volume<S>,
    rt: &tokio::runtime::Handle,
    locks: &AppendLocks,
    h: Handle,
    data: &[u8],
    req: WriteReq,
) -> Result<usize> {
    let WriteReq {
        offset,
        to_end,
        constrained,
    } = req;
    let node = vol.fstat(h)?;
    let lock = to_end.then(|| locks.lock_for(node.id));
    let _guard = lock
        .as_ref()
        .map(|l| l.lock().unwrap_or_else(PoisonError::into_inner));
    // The size must be read after taking the lock when appending.
    let size = if to_end {
        vol.fstat(h)?.size
    } else {
        node.size
    };
    let Some((off, n)) = translate::write_window(offset, data.len(), size, to_end, constrained)
    else {
        return Ok(0);
    };
    if n > 0 {
        rt.block_on(async {
            vol.write(h, off, &data[..n]).await?;
            // a cancel waits for this call: keep the upload ahead of the buffer
            // The bytes are applied: reporting an error would make an append be repeated.
            if let Err(e) = vol.start_ready_parts(h, off, n as u64).await {
                tracing::warn!("could not start an early part upload: {e}");
            }
            Result::Ok(())
        })?;
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use telefs_core::cache::RamBudget;
    use telefs_core::error::StorageError;
    use telefs_core::storage::{MemoryStorage, RemoteRef, RemoteStorage};
    use telefs_core::volume::VolumeConfig;
    use tokio::io::AsyncReadExt;

    const MIB: u64 = 1 << 20;
    const PART: u64 = 32 << 20;

    struct CountingStorage {
        expected_byte: u8,
        calls: std::sync::atomic::AtomicU64,
        bytes: std::sync::atomic::AtomicU64,
        wrong_bytes: std::sync::atomic::AtomicU64,
    }

    impl CountingStorage {
        fn new(expected_byte: u8) -> Self {
            Self {
                expected_byte,
                calls: std::sync::atomic::AtomicU64::new(0),
                bytes: std::sync::atomic::AtomicU64::new(0),
                wrong_bytes: std::sync::atomic::AtomicU64::new(0),
            }
        }
    }

    impl RemoteStorage for CountingStorage {
        async fn put_part<R>(
            &self,
            len: u64,
            mut data: R,
        ) -> std::result::Result<RemoteRef, StorageError>
        where
            R: tokio::io::AsyncRead + Send + Unpin,
        {
            let mut buf = vec![0u8; 128 << 10];
            let expected = vec![self.expected_byte; buf.len()];
            let mut bytes = 0;
            let mut wrong = 0;
            loop {
                let n = data
                    .read(&mut buf)
                    .await
                    .map_err(|e| StorageError::transient(e.to_string()))?;
                if n == 0 {
                    break;
                }
                bytes += n as u64;
                // Keep the simulated remote's common path to a slice comparison.
                if buf[..n] != expected[..n] {
                    wrong += buf[..n]
                        .iter()
                        .filter(|&&byte| byte != self.expected_byte)
                        .count() as u64;
                }
            }
            if bytes != len {
                return Err(StorageError::permanent(format!(
                    "expected {len} bytes, received {bytes}"
                )));
            }
            let id = self
                .calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.bytes
                .fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
            self.wrong_bytes
                .fetch_add(wrong, std::sync::atomic::Ordering::Relaxed);
            Ok(RemoteRef(format!("part-{id}")))
        }

        async fn get_range(
            &self,
            _remote: &RemoteRef,
            _offset: u64,
            _len: u64,
        ) -> std::result::Result<Vec<u8>, StorageError> {
            Err(StorageError::permanent("counting storage is write-only"))
        }

        async fn delete(&self, _remote: &RemoteRef) -> std::result::Result<(), StorageError> {
            Ok(())
        }
    }

    fn drive_write_chunks<S: RemoteStorage>(
        vol: Volume<S>,
        rt: tokio::runtime::Handle,
        handle: Handle,
        len: u64,
        fill: u8,
        barrier: Option<Arc<std::sync::Barrier>>,
    ) -> std::result::Result<(), String> {
        let locks = AppendLocks::default();
        let data = vec![fill; MIB as usize];
        if let Some(barrier) = barrier {
            barrier.wait();
        }
        for offset in (0..len).step_by(MIB as usize) {
            let amount = (len - offset).min(MIB) as usize;
            let written = write(
                &vol,
                &rt,
                &locks,
                handle,
                &data[..amount],
                WriteReq {
                    offset,
                    to_end: false,
                    constrained: false,
                },
            )
            .map_err(|e| format!("write at {offset}: {e}"))?;
            if written != amount {
                return Err(format!("write at {offset} returned only {written} bytes"));
            }
        }
        Ok(())
    }

    async fn drive_write_crosses_ram_limit(limit: u64, fill: u8, len: u64) {
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(CountingStorage::new(fill));
        let vol = Volume::open(
            &dir.path().join("volume"),
            storage.clone(),
            VolumeConfig {
                cache_limit: 2 * limit,
                staging_limit: Some(limit),
                memory_staging: true,
                part_size: PART,
                block_size: MIB,
                max_remote_concurrency: 4,
                ram_budget: Some(RamBudget::new(limit)),
                ..VolumeConfig::default()
            },
        )
        .unwrap();
        let handle = vol.create("/large.iso").unwrap();
        vol.truncate(handle, len).await.unwrap();
        assert_eq!(
            vol.memory_staging_stats().0,
            0,
            "pre-sizing reserves no RAM"
        );

        // The agent polls its upload queue every five seconds, even while the file stays open.
        let uploader_vol = vol.clone();
        let uploader = tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                uploader_vol.run_uploads(2).await.unwrap();
            }
        });

        let rt = tokio::runtime::Handle::current();
        let writer_vol = vol.clone();
        let mut writer = tokio::task::spawn_blocking(move || {
            drive_write_chunks(writer_vol, rt, handle, len, fill, None)
        });
        // This deadline makes a backpressure deadlock fail the test instead of hanging CI.
        let completed = tokio::time::timeout(Duration::from_secs(90), &mut writer).await;
        if completed.is_err() {
            let used = vol.memory_staging_stats().0;
            let puts = storage.calls.load(std::sync::atomic::Ordering::Relaxed);
            vol.quiesce();
            uploader.abort();
            let _ = uploader.await;
            let cleanup = tokio::time::timeout(Duration::from_secs(2), &mut writer).await;
            panic!(
                "drive WRITE timed out at limit {limit} with {used} RAM bytes and {puts} part uploads; quiesce cleanup: {}",
                cleanup.is_ok()
            );
        }
        completed.unwrap().unwrap().unwrap_or_else(|error| {
            panic!(
                "drive WRITE failed at RAM limit {limit}: {error}; buffered={}, part uploads={}",
                vol.memory_staging_stats().0,
                storage.calls.load(std::sync::atomic::Ordering::Relaxed)
            )
        });
        uploader.abort();
        let _ = uploader.await;

        assert!(storage.calls.load(std::sync::atomic::Ordering::Relaxed) > 0);
        assert_eq!(
            storage
                .wrong_bytes
                .load(std::sync::atomic::Ordering::Relaxed),
            0,
            "only fully written parts may be uploaded"
        );
        assert!(vol.memory_staging_stats().0 <= limit);
        assert!(vol.memory_staging_stats().1 <= limit);
        assert_eq!(vol.stats().unwrap().storage.local_write_staging_bytes, 0);
        let data = vol.read(handle, len - MIB, MIB as usize).await.unwrap();
        assert_eq!(data, vec![fill; MIB as usize]);
        vol.close(handle).unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn drive_write_spills_pre_sized_files_through_both_ram_limits() {
        drive_write_crosses_ram_limit(1 << 30, 0x5a, 8_700_000_000).await;
        drive_write_crosses_ram_limit(256 << 20, 0xa5, 2 << 30).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_drive_writers_share_the_ram_budget_while_each_file_is_open() {
        const LIMIT: u64 = 256 << 20;
        let dir = tempfile::tempdir().unwrap();
        let budget = RamBudget::new(LIMIT);
        let storage_a = Arc::new(CountingStorage::new(0x31));
        let storage_b = Arc::new(CountingStorage::new(0x72));
        let config = || VolumeConfig {
            cache_limit: 2 * LIMIT,
            staging_limit: Some(LIMIT),
            memory_staging: true,
            part_size: PART,
            block_size: MIB,
            max_remote_concurrency: 4,
            ram_budget: Some(budget.clone()),
            ..VolumeConfig::default()
        };
        let a = Volume::open(&dir.path().join("a"), storage_a.clone(), config()).unwrap();
        let b = Volume::open(&dir.path().join("b"), storage_b.clone(), config()).unwrap();
        let ha = a.create("/large-a.iso").unwrap();
        let hb = b.create("/large-b.iso").unwrap();
        let len = 2 * LIMIT;
        a.truncate(ha, len).await.unwrap();
        b.truncate(hb, len).await.unwrap();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let rt = tokio::runtime::Handle::current();
        let mut write_a = {
            let (vol, rt, barrier) = (a.clone(), rt.clone(), barrier.clone());
            tokio::task::spawn_blocking(move || {
                drive_write_chunks(vol, rt, ha, len, 0x31, Some(barrier))
            })
        };
        let mut write_b = {
            let (vol, rt, barrier) = (b.clone(), rt, barrier);
            tokio::task::spawn_blocking(move || {
                drive_write_chunks(vol, rt, hb, len, 0x72, Some(barrier))
            })
        };

        // Both independent drive writes must progress without exceeding their shared budget.
        let completed = tokio::time::timeout(Duration::from_secs(60), async {
            tokio::join!(&mut write_a, &mut write_b)
        })
        .await;
        if completed.is_err() {
            let used = budget.used();
            a.quiesce();
            b.quiesce();
            let cleanup = tokio::time::timeout(Duration::from_secs(2), async {
                tokio::join!(&mut write_a, &mut write_b)
            })
            .await;
            panic!(
                "two drive writes timed out with {used} shared RAM bytes, puts a={} b={}; quiesce cleanup: {}",
                storage_a.calls.load(std::sync::atomic::Ordering::Relaxed),
                storage_b.calls.load(std::sync::atomic::Ordering::Relaxed),
                cleanup.is_ok()
            );
        }
        let (result_a, result_b) = completed.unwrap();
        result_a
            .unwrap()
            .unwrap_or_else(|error| panic!("drive A write failed: {error}"));
        result_b
            .unwrap()
            .unwrap_or_else(|error| panic!("drive B write failed: {error}"));

        assert!(storage_a.calls.load(std::sync::atomic::Ordering::Relaxed) > 0);
        assert!(storage_b.calls.load(std::sync::atomic::Ordering::Relaxed) > 0);
        assert_eq!(
            storage_a
                .wrong_bytes
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        assert_eq!(
            storage_b
                .wrong_bytes
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        assert!(budget.used() <= LIMIT);
        assert!(a.memory_staging_stats().1 <= LIMIT);
        assert!(b.memory_staging_stats().1 <= LIMIT);
        assert_eq!(
            a.read(ha, len - MIB, MIB as usize).await.unwrap(),
            vec![0x31; MIB as usize]
        );
        assert_eq!(
            b.read(hb, len - MIB, MIB as usize).await.unwrap(),
            vec![0x72; MIB as usize]
        );
        a.close(ha).unwrap();
        b.close(hb).unwrap();
    }

    #[test]
    fn concurrent_appends_on_two_handles_lose_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let vol = Volume::open(
            &dir.path().join("v"),
            Arc::new(MemoryStorage::new()),
            VolumeConfig::default(),
        )
        .unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let first = vol.create("/log").unwrap();
        let handles = [
            first,
            vol.open_file("/log").unwrap(),
            vol.open_file("/log").unwrap(),
        ];
        let locks = Arc::new(AppendLocks::default());
        const RECORDS: usize = 120;
        let workers: Vec<_> = handles
            .into_iter()
            .enumerate()
            .map(|(t, h)| {
                let (vol, locks, rt) = (vol.clone(), locks.clone(), rt.handle().clone());
                std::thread::spawn(move || {
                    let rec = [b'a' + t as u8; 16];
                    for _ in 0..RECORDS {
                        assert_eq!(
                            write(
                                &vol,
                                &rt,
                                &locks,
                                h,
                                &rec,
                                WriteReq {
                                    offset: 0,
                                    to_end: true,
                                    constrained: false
                                }
                            )
                            .unwrap(),
                            16
                        );
                    }
                })
            })
            .collect();
        for w in workers {
            w.join().unwrap();
        }
        let size = vol.fstat(first).unwrap().size;
        assert_eq!(
            size,
            (3 * RECORDS * 16) as u64,
            "appends overwrote each other"
        );
        let data = rt.block_on(vol.read(first, 0, size as usize)).unwrap();
        for t in 0..3u8 {
            let n = data.iter().filter(|&&b| b == b'a' + t).count();
            assert_eq!(n, RECORDS * 16, "records of handle {t} were lost");
        }
    }

    #[test]
    fn a_failed_early_upload_does_not_turn_an_applied_write_into_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let vol = Volume::open(
            &dir.path().join("v"),
            Arc::new(MemoryStorage::new()),
            VolumeConfig {
                cache_limit: 16 * MIB,
                staging_limit: Some(8 * MIB),
                memory_staging: true,
                part_size: 2 * MIB,
                block_size: MIB,
                ram_budget: Some(RamBudget::new(8 * MIB)),
                ..VolumeConfig::default()
            },
        )
        .unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let h = vol.create("/big").unwrap();
        let locks = AppendLocks::default();
        let data = vec![7u8; 3 * MIB as usize];
        let append = |len: usize| {
            write(
                &vol,
                rt.handle(),
                &locks,
                h,
                &data[..len],
                WriteReq {
                    offset: 0,
                    to_end: true,
                    constrained: false,
                },
            )
        };
        assert_eq!(append(MIB as usize).unwrap(), MIB as usize);
        // The next write rotates the upload identity: break it, so planning the part fails.
        rusqlite::Connection::open(dir.path().join("v").join("catalog.db"))
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER broken_identity AFTER UPDATE OF upload_id ON upload_jobs
                 BEGIN UPDATE upload_jobs SET upload_id = NULL WHERE node = new.node; END;",
            )
            .unwrap();
        assert_eq!(append(3 * MIB as usize).unwrap(), 3 * MIB as usize);
        assert_eq!(vol.fstat(h).unwrap().size, 4 * MIB);
    }

    #[test]
    fn constrained_write_never_extends() {
        let dir = tempfile::tempdir().unwrap();
        let vol = Volume::open(
            &dir.path().join("v"),
            Arc::new(MemoryStorage::new()),
            VolumeConfig::default(),
        )
        .unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let h = vol.create("/f").unwrap();
        let locks = AppendLocks::default();
        assert_eq!(
            write(
                &vol,
                rt.handle(),
                &locks,
                h,
                b"0123456789",
                WriteReq {
                    offset: 0,
                    to_end: false,
                    constrained: false
                }
            )
            .unwrap(),
            10
        );
        assert_eq!(
            write(
                &vol,
                rt.handle(),
                &locks,
                h,
                b"abcdef",
                WriteReq {
                    offset: 8,
                    to_end: false,
                    constrained: true
                }
            )
            .unwrap(),
            2
        );
        assert_eq!(
            write(
                &vol,
                rt.handle(),
                &locks,
                h,
                b"zz",
                WriteReq {
                    offset: 10,
                    to_end: false,
                    constrained: true
                }
            )
            .unwrap(),
            0
        );
        assert_eq!(vol.fstat(h).unwrap().size, 10);
    }
}
