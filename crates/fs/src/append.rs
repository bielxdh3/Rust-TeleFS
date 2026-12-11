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
        rt.block_on(vol.write(h, off, &data[..n]))?;
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use telefs_core::storage::MemoryStorage;
    use telefs_core::volume::VolumeConfig;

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
