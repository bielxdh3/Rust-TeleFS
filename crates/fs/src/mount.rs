//! Mounting, dispatcher lifetime and clean unmount.

use std::ffi::c_void;
use std::os::windows::io::AsRawHandle;
use std::ptr::{NonNull, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use telefs_core::storage::RemoteStorage;
use telefs_core::volume::Volume;
use windows_sys::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_SUBKEY_WOW6432KEY, RegGetValueW,
};
use windows_sys::Win32::UI::Shell::{
    SHCNE_DRIVEADD, SHCNE_DRIVEREMOVED, SHCNE_UPDATEDIR, SHCNE_UPDATEITEM, SHCNF_FLUSHNOWAIT,
    SHCNF_PATHW, SHChangeNotify,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};
use winfsp_sys as w;
use winfsp_sys::{Api, FspFileSystem};

use crate::adapter::{self, Shared};
use crate::pending::Gate;
use crate::probe::Probe;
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
    /// Test hosts only: watches callbacks and may answer them.
    pub probe: Option<Probe>,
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
            probe: None,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShellChange {
    DriveAdded,
    DriveRemoved,
    UpdateDirectory,
    UpdateItem,
}

trait ShellChangeNotifier: Send + Sync {
    fn notify(&self, event: ShellChange, path: &str);
}

struct WindowsShellChangeNotifier;

impl ShellChangeNotifier for WindowsShellChangeNotifier {
    fn notify(&self, event: ShellChange, path: &str) {
        let event = match event {
            ShellChange::DriveAdded => SHCNE_DRIVEADD,
            ShellChange::DriveRemoved => SHCNE_DRIVEREMOVED,
            ShellChange::UpdateDirectory => SHCNE_UPDATEDIR,
            ShellChange::UpdateItem => SHCNE_UPDATEITEM,
        };
        let path: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
        // SAFETY: `path` is NUL-terminated and remains alive through the nonblocking call.
        unsafe {
            SHChangeNotify(
                event as i32,
                SHCNF_PATHW | SHCNF_FLUSHNOWAIT,
                path.as_ptr().cast(),
                std::ptr::null(),
            );
        }
    }
}

/// The mount points to try, in order, for the one asked for.
///
/// A letter from the mount manager is seen by every program, those run as administrator too; the
/// plain letter is only seen by programs run like the one that mounts it, and is what is left when
/// the mount manager refuses.
fn mount_candidates(requested: &str, mount_manager: bool) -> Vec<String> {
    let letter = matches!(requested.as_bytes(), [l, b':'] if l.is_ascii_alphabetic());
    let mut points = Vec::with_capacity(2);
    if mount_manager && letter {
        points.push(format!(r"\\.\{requested}"));
    }
    points.push(requested.to_owned());
    points
}

/// Whether WinFsp may use the mount manager without administrator rights (set by the installer).
fn mount_manager_enabled() -> bool {
    let key = w::wide(r"SOFTWARE\WinFsp");
    let name = w::wide("MountUseMountmgrFromFSD");
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: NUL-terminated names, and `value` holds exactly `size` bytes. WinFsp keeps its
    // settings in the 32-bit view of the registry.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD | RRF_SUBKEY_WOW6432KEY,
            null_mut(),
            std::ptr::from_mut(&mut value).cast(),
            &mut size,
        )
    };
    status == 0 && value == 1
}

/// The name of a mount point as the person knows it.
fn shown_mount_point(mount_point: &str) -> &str {
    mount_point.strip_prefix(r"\\.\").unwrap_or(mount_point)
}

fn drive_root(mount_point: &str) -> Option<String> {
    let point = mount_point.strip_suffix('\\').unwrap_or(mount_point);
    let bytes = point.as_bytes();
    (bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        .then(|| format!("{point}\\"))
}

fn notify_mount_point(mount_point: &str, notifier: &dyn ShellChangeNotifier) {
    if let Some(root) = drive_root(mount_point) {
        notifier.notify(ShellChange::DriveAdded, &root);
        notifier.notify(ShellChange::UpdateItem, &root);
    } else {
        notifier.notify(ShellChange::UpdateDirectory, mount_point);
    }
}

fn notify_unmount_point(mount_point: &str, notifier: &dyn ShellChangeNotifier) {
    if let Some(root) = drive_root(mount_point) {
        notifier.notify(ShellChange::DriveRemoved, &root);
    } else {
        notifier.notify(ShellChange::UpdateDirectory, mount_point);
    }
}

fn mount_and_notify<T, E>(
    start: impl FnOnce() -> Result<(T, String), E>,
    notifier: &dyn ShellChangeNotifier,
    after_mount: impl FnOnce(&mut T, &str),
) -> Result<T, E> {
    let (mut mount, mount_point) = start()?;
    after_mount(&mut mount, &mount_point);
    notify_mount_point(&mount_point, notifier);
    Ok(mount)
}

fn notify_after_unmount<T>(
    unmount: impl FnOnce() -> T,
    mount_point: &str,
    notifier: &dyn ShellChangeNotifier,
) -> T {
    let result = unmount();
    notify_unmount_point(mount_point, notifier);
    result
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ShellIdentity {
    window: isize,
    process_id: u32,
}

fn shell_identity() -> Option<ShellIdentity> {
    // SAFETY: these APIs inspect the current interactive Windows shell.
    let window = unsafe { GetShellWindow() };
    if window.is_null() {
        return None;
    }
    let mut process_id = 0;
    unsafe { GetWindowThreadProcessId(window, &mut process_id) };
    (process_id != 0).then_some(ShellIdentity {
        window: window as isize,
        process_id,
    })
}

fn shell_needs_mount_refresh(
    previous: Option<ShellIdentity>,
    current: Option<ShellIdentity>,
) -> bool {
    current.is_some() && current != previous
}

fn notify_if_shell_changed(
    previous: Option<ShellIdentity>,
    current: Option<ShellIdentity>,
    mount_point: &str,
    notifier: &dyn ShellChangeNotifier,
) {
    if shell_needs_mount_refresh(previous, current) {
        notify_mount_point(mount_point, notifier);
    }
}

struct ShellRestartWatcher {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl ShellRestartWatcher {
    fn start(mount_point: String, notifier: Arc<dyn ShellChangeNotifier>) -> Option<Self> {
        // SHChangeNotify is not durable for a shell that starts after this mount.
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let mut previous = shell_identity();
        let worker = thread::Builder::new()
            .name("telefs-shell-notify".into())
            .spawn(move || {
                while !worker_stop.load(Ordering::Acquire) {
                    thread::park_timeout(Duration::from_secs(1));
                    if worker_stop.load(Ordering::Acquire) {
                        break;
                    }
                    let current = shell_identity();
                    notify_if_shell_changed(previous, current, &mount_point, notifier.as_ref());
                    previous = current;
                }
            })
            .ok()?;
        Some(Self {
            stop,
            worker: Some(worker),
        })
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

impl Drop for ShellRestartWatcher {
    fn drop(&mut self) {
        self.stop();
    }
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
    notifier: Arc<dyn ShellChangeNotifier>,
    shell_watcher: Option<ShellRestartWatcher>,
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
        let notifier: Arc<dyn ShellChangeNotifier> = Arc::new(WindowsShellChangeNotifier);
        let start_notifier = Arc::clone(&notifier);
        mount_and_notify(
            move || Self::start_unnotified(vol, rt, opts, start_notifier),
            notifier.as_ref(),
            |mount, mount_point| {
                mount.shell_watcher =
                    ShellRestartWatcher::start(mount_point.to_owned(), Arc::clone(&notifier));
            },
        )
    }

    fn start_unnotified(
        vol: Volume<S>,
        rt: Option<tokio::runtime::Handle>,
        opts: MountOptions,
        notifier: Arc<dyn ShellChangeNotifier>,
    ) -> Result<(Self, String), MountError> {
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
            capacity: AtomicU64::new(opts.capacity),
            label,
            open_count: AtomicUsize::new(0),
            listings: AtomicU64::new(0),
            contexts: adapter::ContextRegistry::default(),
            append_locks: Default::default(),
            reads_stop: tokio::sync::watch::channel(false).0,
            probe: opts.probe.clone(),
            gate: Arc::new(Gate::default()),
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
            | w::VP_PASS_QUERY_DIRECTORY_FILE_NAME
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
        let mut rc = 0;
        for point in mount_candidates(&opts.mount_point, mount_manager_enabled()) {
            let mut mp = w::wide(&point);
            // SAFETY: valid NUL-terminated mount point.
            rc = unsafe { (shared.api.FspFileSystemSetMountPoint)(fs, mp.as_mut_ptr()) };
            if rc >= 0 {
                break;
            }
        }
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
            shown_mount_point(&String::from_utf16_lossy(std::slice::from_raw_parts(p, n)))
                .to_owned()
        };
        let notification_mount_point = mount_point.clone();
        let mount = Self {
            fs,
            shared,
            interface: Some(interface),
            mount_point,
            drain_timeout: opts.drain_timeout,
            rt: own_rt,
            notifier,
            shell_watcher: None,
            stopped: false,
        };
        Ok((mount, notification_mount_point))
    }

    /// The mount point actually used (`"Y:"`, or the directory).
    /// Changes the drive size Windows is told, at its next volume query.
    pub fn set_capacity(&self, bytes: u64) {
        self.shared.capacity.store(bytes, Ordering::Relaxed);
    }

    pub fn mount_point(&self) -> &str {
        &self.mount_point
    }

    /// Whole directory listings built since the mount started.
    pub fn listings_built(&self) -> u64 {
        self.shared.listings.load(Ordering::Relaxed)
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
        if let Some(mut watcher) = self.shell_watcher.take() {
            watcher.stop();
        }
        let mount_point = self.mount_point.clone();
        let notifier = Arc::clone(&self.notifier);
        notify_after_unmount(
            || {
                // Reads still waiting on a remote give up now, so their callbacks return and the drain
                // and the dispatcher stop can finish; the drive's own cancel comes only after this.
                self.shared.reads_stop.send_replace(true);
                // Direct copies being held say so to their programs, which then close.
                self.shared.vol.interrupt_direct_copies();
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
                    adapter::abandon_ctx(
                        &self.shared.vol,
                        &self.shared.open_count,
                        context,
                        |buffer| unsafe {
                            (self.shared.api.FspFileSystemDeleteDirectoryBuffer)(buffer)
                        },
                    );
                });
                // The stop cancelled whatever was still unanswered: nothing may be sent any more.
                self.shared.gate.close();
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
            },
            &mount_point,
            notifier.as_ref(),
        )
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
    fn a_drive_letter_is_first_asked_of_the_mount_manager_when_it_is_enabled() {
        assert_eq!(mount_candidates("T:", true), [r"\\.\T:", "T:"]);
        assert_eq!(mount_candidates("T:", false), ["T:"]);
        // A free letter and a folder are not the mount manager's to choose.
        for point in ["*:", r"C:\folder\mnt"] {
            assert_eq!(mount_candidates(point, true), [point]);
        }
    }

    #[test]
    fn a_mount_manager_drive_is_still_called_by_its_letter() {
        assert_eq!(shown_mount_point(r"\\.\T:"), "T:");
        assert_eq!(shown_mount_point("T:"), "T:");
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

    #[derive(Debug, PartialEq, Eq)]
    enum RecordedShellEvent {
        MountFinished,
        MountFailed,
        WatcherStarted,
        Change(ShellChange, String),
        UnmountFinished,
    }

    #[derive(Clone, Default)]
    struct RecordingShellNotifier(Arc<std::sync::Mutex<Vec<RecordedShellEvent>>>);

    impl ShellChangeNotifier for RecordingShellNotifier {
        fn notify(&self, event: ShellChange, path: &str) {
            self.0
                .lock()
                .unwrap()
                .push(RecordedShellEvent::Change(event, path.to_owned()));
        }
    }

    #[test]
    fn drive_mount_notifies_after_success_and_unmount_notifies_after_removal() {
        let notifier = RecordingShellNotifier::default();
        let mounted = mount_and_notify(
            || {
                notifier
                    .0
                    .lock()
                    .unwrap()
                    .push(RecordedShellEvent::MountFinished);
                Ok::<_, ()>(("mounted", "Y:".to_owned()))
            },
            &notifier,
            |_, _| {
                notifier
                    .0
                    .lock()
                    .unwrap()
                    .push(RecordedShellEvent::WatcherStarted);
            },
        )
        .unwrap();
        assert_eq!(mounted, "mounted");
        assert_eq!(
            *notifier.0.lock().unwrap(),
            [
                RecordedShellEvent::MountFinished,
                RecordedShellEvent::WatcherStarted,
                RecordedShellEvent::Change(ShellChange::DriveAdded, "Y:\\".into()),
                RecordedShellEvent::Change(ShellChange::UpdateItem, "Y:\\".into()),
            ]
        );

        notifier.0.lock().unwrap().clear();
        notifier
            .0
            .lock()
            .unwrap()
            .push(RecordedShellEvent::UnmountFinished);
        assert_eq!(
            notify_after_unmount(|| "unmounted", "Y:", &notifier),
            "unmounted"
        );
        assert_eq!(
            *notifier.0.lock().unwrap(),
            [
                RecordedShellEvent::UnmountFinished,
                RecordedShellEvent::Change(ShellChange::DriveRemoved, "Y:\\".into()),
            ]
        );
    }

    #[test]
    fn failed_mount_is_never_notified_and_folder_mounts_only_update_the_directory() {
        let notifier = RecordingShellNotifier::default();
        notifier
            .0
            .lock()
            .unwrap()
            .push(RecordedShellEvent::MountFailed);
        assert_eq!(
            mount_and_notify(
                || Err::<((), String), _>("failed"),
                &notifier,
                |_, _| panic!("failed mount must not start the shell watcher"),
            ),
            Err("failed")
        );
        assert_eq!(
            *notifier.0.lock().unwrap(),
            [RecordedShellEvent::MountFailed]
        );

        notifier.0.lock().unwrap().clear();
        mount_and_notify(
            || Ok::<_, ()>(((), r"C:\mount".to_owned())),
            &notifier,
            |_, _| {},
        )
        .unwrap();
        assert_eq!(
            *notifier.0.lock().unwrap(),
            [RecordedShellEvent::Change(
                ShellChange::UpdateDirectory,
                r"C:\mount".into()
            )]
        );
    }

    #[test]
    fn a_new_or_restarted_shell_replays_the_active_mount() {
        let notifier = RecordingShellNotifier::default();
        let original = ShellIdentity {
            window: 100,
            process_id: 7,
        };
        let restarted = ShellIdentity {
            window: 200,
            process_id: 8,
        };
        notify_if_shell_changed(None, Some(original), "Y:", &notifier);
        assert_eq!(
            *notifier.0.lock().unwrap(),
            [
                RecordedShellEvent::Change(ShellChange::DriveAdded, "Y:\\".into()),
                RecordedShellEvent::Change(ShellChange::UpdateItem, "Y:\\".into()),
            ]
        );

        notifier.0.lock().unwrap().clear();
        notify_if_shell_changed(Some(original), Some(restarted), "Y:", &notifier);
        assert_eq!(
            *notifier.0.lock().unwrap(),
            [
                RecordedShellEvent::Change(ShellChange::DriveAdded, "Y:\\".into()),
                RecordedShellEvent::Change(ShellChange::UpdateItem, "Y:\\".into()),
            ]
        );

        notifier.0.lock().unwrap().clear();
        notify_if_shell_changed(Some(original), None, "Y:", &notifier);
        notify_if_shell_changed(Some(original), Some(original), "Y:", &notifier);
        assert!(notifier.0.lock().unwrap().is_empty());
    }
}
