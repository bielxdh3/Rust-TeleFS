//! Mounting, dispatcher lifetime and clean unmount.

use std::ffi::c_void;
use std::os::windows::io::AsRawHandle;
use std::ptr::{NonNull, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use telefs_core::storage::RemoteStorage;
use telefs_core::volume::Volume;
use winfsp_sys as w;
use winfsp_sys::{Api, FspFileSystem};

use crate::adapter::{self, Shared};
use crate::{security, translate};

struct OwnedInterface(Box<w::FsInterface>);

impl OwnedInterface {
    fn new<S: RemoteStorage>() -> Self {
        #[cfg(test)]
        LIVE_INTERFACES.fetch_add(1, Ordering::SeqCst);
        Self(Box::new(adapter::interface::<S>()))
    }

    fn as_ptr(&self) -> *const w::FsInterface {
        &*self.0
    }
}

impl Drop for OwnedInterface {
    fn drop(&mut self) {
        #[cfg(test)]
        LIVE_INTERFACES.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
static LIVE_INTERFACES: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone)]
pub struct MountOptions {
    /// `"X:"`, `"*:"` (first free letter, searched from Z down) or an empty directory path.
    pub mount_point: String,
    /// WinFsp dispatcher threads = maximum simultaneous file system calls (1..=32).
    pub threads: u32,
    /// Size reported to Windows as total volume size.
    pub capacity: u64,
    pub label: String,
    /// How long unmount waits for open handles to close before stopping anyway.
    pub drain_timeout: Duration,
    /// Print WinFsp's operation trace to stderr.
    pub debug_log: bool,
    /// `VolumeParams.IrpTimeout` in ms: how long the driver waits for a pending request before it
    /// gives up on a dead file system process. WinFsp enforces 60_000..=600_000; `None` keeps its
    /// default (5 min). Test hosts use the minimum so a hung server is released quickly.
    pub irp_timeout_ms: Option<u32>,
}

impl Default for MountOptions {
    fn default() -> Self {
        Self {
            mount_point: "*:".into(),
            threads: 8,
            capacity: 1 << 40,
            label: "TeleFS".into(),
            drain_timeout: Duration::from_secs(10),
            debug_log: false,
            irp_timeout_ms: None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MountError {
    #[error("{}", crate::WINFSP_INSTALL_NOTICE)]
    NotInstalled,
    #[error("{0}")]
    Load(String),
    #[error("cannot build the security descriptor: {0}")]
    Security(String),
    #[error("WinFsp {op} failed with NTSTATUS {status:#010x}")]
    Status { op: &'static str, status: i32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnmountReport {
    /// All opens were closed before the dispatcher was stopped.
    pub drained: bool,
    /// Opens still alive when the drain timeout expired and then forcibly released.
    pub open_handles_left: usize,
}

/// Whether the WinFsp DLL can be loaded (integration tests skip when it cannot).
pub fn winfsp_available() -> bool {
    Api::load().is_ok()
}

pub struct Mount<S: RemoteStorage> {
    fs: *mut FspFileSystem,
    shared: Arc<Shared<S>>,
    interface: Option<OwnedInterface>,
    mount_point: String,
    drain_timeout: Duration,
    rt: Option<tokio::runtime::Runtime>,
    stopped: bool,
}

// SAFETY: `fs` is only used from `unmount`, which takes `&mut self`; WinFsp calls back on its own threads.
unsafe impl<S: RemoteStorage> Send for Mount<S> {}

fn chk(op: &'static str, status: i32) -> Result<(), MountError> {
    if status < 0 {
        Err(MountError::Status { op, status })
    } else {
        Ok(())
    }
}

/// `STATUS_UNSUCCESSFUL`: reported when WinFsp claims success but returns no object.
const STATUS_UNSUCCESSFUL: i32 = 0xC000_0001_u32 as i32;

/// Checks a WinFsp create call: it must succeed and hand back a non-null object.
fn created<T>(op: &'static str, status: i32, object: *mut T) -> Result<NonNull<T>, MountError> {
    chk(op, status)?;
    NonNull::new(object).ok_or(MountError::Status {
        op,
        status: STATUS_UNSUCCESSFUL,
    })
}

impl<S: RemoteStorage> Mount<S> {
    /// Mount `vol`. `rt` is the runtime used for core's async calls; `None` creates a small private one.
    pub fn start(
        vol: Volume<S>,
        rt: Option<tokio::runtime::Handle>,
        opts: MountOptions,
    ) -> Result<Self, MountError> {
        let api = Api::load().map_err(|e| match e {
            w::LoadError::NotInstalled => MountError::NotInstalled,
            other => MountError::Load(other.to_string()),
        })?;
        let (own_rt, rt_handle) = match rt {
            Some(h) => (None, h),
            None => {
                let r = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .thread_name("telefs-fs-rt")
                    .build()
                    .map_err(|e| MountError::Load(e.to_string()))?;
                let h = r.handle().clone();
                (Some(r), h)
            }
        };
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let label: Vec<u16> = opts.label.encode_utf16().take(32).collect();
        let shared = Arc::new(Shared {
            vol,
            rt: rt_handle,
            api,
            sd: security::volume_descriptor().map_err(MountError::Security)?,
            created_filetime: translate::ms_to_filetime(now_ms),
            capacity: opts.capacity,
            label,
            open_count: AtomicUsize::new(0),
            contexts: adapter::ContextRegistry::default(),
            append_locks: Default::default(),
            reads_stop: tokio::sync::watch::channel(false).0,
        });

        let mut vp = w::VolumeParams::zeroed();
        vp.Version = size_of::<w::VolumeParams>() as u16;
        vp.SectorSize = 512;
        vp.SectorsPerAllocationUnit = (translate::ALLOCATION_UNIT / 512) as u16;
        vp.MaxComponentLength = 255;
        vp.VolumeCreationTime = shared.created_filetime;
        vp.VolumeSerialNumber = (shared.created_filetime >> 8) as u32;
        vp.FileInfoTimeout = 1000;
        if let Some(t) = opts.irp_timeout_ms {
            vp.IrpTimeout = t.clamp(60_000, 600_000);
        }
        // FlushAndPurgeOnCleanup: when the last user handle closes, the kernel drops its cache of
        // the file and sends Close promptly. Without it Close can arrive long after the app is
        // done, which delays drain at unmount. Cost: re-reads go through our cache layer, which
        // is what we want for a remote-backed drive.
        vp.Flags0 = w::VP_CASE_PRESERVED_NAMES
            | w::VP_UNICODE_ON_DISK
            | w::VP_PERSISTENT_ACLS
            | w::VP_FLUSH_AND_PURGE_ON_CLEANUP
            | w::VP_UM_FILE_CONTEXT_IS_USER_CONTEXT2;
        for (i, c) in "TeleFS".encode_utf16().enumerate() {
            vp.FileSystemName[i] = c;
        }

        // WinFsp keeps this pointer for the life of the file system; the owner is moved into the
        // returned Mount, or dropped on every error path after any created filesystem is deleted.
        let interface = OwnedInterface::new::<S>();
        let mut dev = w::wide("WinFsp.Disk");
        let mut fs: *mut FspFileSystem = null_mut();
        // SAFETY: valid params/interface; WinFsp copies `vp` and `dev`.
        let rc = unsafe {
            (shared.api.FspFileSystemCreate)(dev.as_mut_ptr(), &vp, interface.as_ptr(), &mut fs)
        };
        let fs = created("FspFileSystemCreate", rc, fs)?.as_ptr();
        // SAFETY: `fs` is the non-null live object just created; the Arc is released again in `unmount`.
        unsafe { (*fs).UserContext = Arc::into_raw(shared.clone()) as *mut c_void };

        let fail = |op, rc| -> MountError {
            // SAFETY: undo the two steps above in reverse order.
            unsafe {
                drop(Arc::from_raw((*fs).UserContext as *const Shared<S>));
                (shared.api.FspFileSystemDelete)(fs);
            }
            MountError::Status { op, status: rc }
        };
        if opts.debug_log {
            // SAFETY: stderr's handle is valid for the process lifetime.
            unsafe {
                (shared.api.FspDebugLogSetHandle)(std::io::stderr().as_raw_handle().cast());
                (shared.api.FspFileSystemSetDebugLogF)(fs, u32::MAX);
            }
        }
        let mut mp = w::wide(&opts.mount_point);
        // SAFETY: valid NUL-terminated mount point.
        let rc = unsafe { (shared.api.FspFileSystemSetMountPoint)(fs, mp.as_mut_ptr()) };
        if rc < 0 {
            return Err(fail("FspFileSystemSetMountPoint", rc));
        }
        // SAFETY: as above; `0` threads would mean WinFsp's default.
        let rc =
            unsafe { (shared.api.FspFileSystemStartDispatcher)(fs, opts.threads.clamp(1, 32)) };
        if rc < 0 {
            // SAFETY: mount point was set.
            unsafe { (shared.api.FspFileSystemRemoveMountPoint)(fs) };
            return Err(fail("FspFileSystemStartDispatcher", rc));
        }
        // SAFETY: returns a NUL-terminated string owned by `fs`.
        let mount_point = unsafe {
            let p = (shared.api.FspFileSystemMountPointF)(fs);
            let mut n = 0;
            while *p.add(n) != 0 {
                n += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
        };
        Ok(Self {
            fs,
            shared,
            interface: Some(interface),
            mount_point,
            drain_timeout: opts.drain_timeout,
            rt: own_rt,
            stopped: false,
        })
    }

    /// The mount point actually used (`"Y:"`, or the directory).
    pub fn mount_point(&self) -> &str {
        &self.mount_point
    }

    /// Number of opens not yet closed.
    pub fn open_handles(&self) -> usize {
        self.shared.open_count.load(Ordering::Acquire)
    }

    /// Wait for open handles to drain, stop the dispatcher and remove the mount point.
    pub fn unmount(&mut self) -> UnmountReport {
        if self.stopped {
            return UnmountReport {
                drained: true,
                open_handles_left: 0,
            };
        }
        self.stopped = true;
        // Reads still waiting on a remote give up now, so their callbacks return and the drain
        // and the dispatcher stop can finish; the drive's own cancel comes only after this.
        self.shared.reads_stop.send_replace(true);
        let deadline = Instant::now() + self.drain_timeout;
        while self.open_handles() > 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let left = self.open_handles();
        let interface = self.interface.take();
        // SAFETY: StopDispatcher waits for in-flight callbacks and bars new ones.
        let user = unsafe { (*self.fs).UserContext as *const Shared<S> };
        unsafe {
            (self.shared.api.FspFileSystemStopDispatcher)(self.fs);
        }
        self.shared.contexts.drain_with(|context| {
            adapter::release_ctx(
                &self.shared.vol,
                &self.shared.open_count,
                context,
                |buffer| unsafe { (self.shared.api.FspFileSystemDeleteDirectoryBuffer)(buffer) },
            );
        });
        // SAFETY: no callbacks can access the contexts or UserContext after the dispatcher stops.
        unsafe {
            (self.shared.api.FspFileSystemDelete)(self.fs);
            drop(Arc::from_raw(user));
        }
        drop(interface);
        if let Some(rt) = self.rt.take() {
            rt.shutdown_timeout(Duration::from_secs(2));
        }
        UnmountReport {
            drained: left == 0,
            open_handles_left: left,
        }
    }
}

impl<S: RemoteStorage> Drop for Mount<S> {
    fn drop(&mut self) {
        self.unmount();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_successful_create_without_a_filesystem_object_is_an_error() {
        let mut object = 0_u8;
        assert!(created("FspFileSystemCreate", 0, &mut object as *mut u8).is_ok());
        assert!(matches!(
            created::<u8>("FspFileSystemCreate", 0, std::ptr::null_mut()),
            Err(MountError::Status {
                op: "FspFileSystemCreate",
                status: STATUS_UNSUCCESSFUL
            })
        ));
        assert!(matches!(
            created::<u8>("FspFileSystemCreate", -1, &mut object as *mut u8),
            Err(MountError::Status { status: -1, .. })
        ));
    }

    #[test]
    fn missing_winfsp_error_points_to_the_official_installer() {
        let message = MountError::NotInstalled.to_string();
        assert!(message.contains("https://winfsp.dev/rel/"));
        assert!(message.contains("will not bundle or install WinFsp"));
    }

    use telefs_core::storage::MemoryStorage;

    #[test]
    fn callback_interface_owner_releases_its_table() {
        let before = LIVE_INTERFACES.load(Ordering::SeqCst);
        {
            let _interface = OwnedInterface::new::<MemoryStorage>();
            assert_eq!(LIVE_INTERFACES.load(Ordering::SeqCst), before + 1);
        }
        assert_eq!(LIVE_INTERFACES.load(Ordering::SeqCst), before);
    }
}
