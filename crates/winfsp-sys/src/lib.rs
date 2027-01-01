//! Minimal, hand-written FFI to WinFsp.
//!
//! Struct layouts mirror the public `winfsp/winfsp.h` and `winfsp/fsctl.h` ABI and are pinned
//! by compile-time size asserts. The DLL is loaded at run time (`LoadLibraryW`) from the
//! install directory in the registry, so there is no link-time dependency: an application
//! can start without WinFsp and explain what is missing.
//!
//! WinFsp is GPLv3 with a FLOSS exception: software that uses it must itself be distributed
//! under an OSI-approved licence and show "WinFsp - Windows File System Proxy, Copyright (C)
//! Bill Zissimopoulos" with a link to <https://github.com/winfsp/winfsp>.
//!
//! Layouts follow the WinFsp 2.x headers (tested against 2.2).
//!
//! The crate is empty on non-Windows targets.
#![cfg(windows)]
#![allow(non_snake_case, non_camel_case_types)]

use std::ffi::c_void;
use std::fmt;
use std::sync::{Mutex, OnceLock};

pub type NTSTATUS = i32;
pub type PWSTR = *mut u16;

pub const STATUS_SUCCESS: NTSTATUS = 0;
pub const STATUS_PENDING: NTSTATUS = 0x0000_0103;
pub const STATUS_BUFFER_OVERFLOW: NTSTATUS = 0x8000_0005u32 as i32;
pub const STATUS_UNSUCCESSFUL: NTSTATUS = 0xC000_0001u32 as i32;
pub const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as i32;
pub const STATUS_INVALID_DEVICE_REQUEST: NTSTATUS = 0xC000_0010u32 as i32;
pub const STATUS_END_OF_FILE: NTSTATUS = 0xC000_0011u32 as i32;
pub const STATUS_ACCESS_DENIED: NTSTATUS = 0xC000_0022u32 as i32;
pub const STATUS_OBJECT_NAME_INVALID: NTSTATUS = 0xC000_0033u32 as i32;
pub const STATUS_OBJECT_NAME_NOT_FOUND: NTSTATUS = 0xC000_0034u32 as i32;
pub const STATUS_OBJECT_NAME_COLLISION: NTSTATUS = 0xC000_0035u32 as i32;
pub const STATUS_OBJECT_PATH_NOT_FOUND: NTSTATUS = 0xC000_003Au32 as i32;
pub const STATUS_DISK_FULL: NTSTATUS = 0xC000_007Fu32 as i32;
pub const STATUS_MEDIA_WRITE_PROTECTED: NTSTATUS = 0xC000_00A2u32 as i32;
pub const STATUS_INTERNAL_ERROR: NTSTATUS = 0xC000_00E5u32 as i32;
pub const STATUS_FILE_IS_A_DIRECTORY: NTSTATUS = 0xC000_00BAu32 as i32;
pub const STATUS_NOT_A_DIRECTORY: NTSTATUS = 0xC000_0103u32 as i32;
pub const STATUS_DIRECTORY_NOT_EMPTY: NTSTATUS = 0xC000_0101u32 as i32;
pub const STATUS_FILE_CORRUPT_ERROR: NTSTATUS = 0xC000_0102u32 as i32;
pub const STATUS_CANCELLED: NTSTATUS = 0xC000_0120u32 as i32;
pub const STATUS_INVALID_HANDLE: NTSTATUS = 0xC000_0008u32 as i32;
pub const STATUS_DEVICE_NOT_READY: NTSTATUS = 0xC000_00A3u32 as i32;
pub const STATUS_IO_DEVICE_ERROR: NTSTATUS = 0xC000_0185u32 as i32;
pub const STATUS_DEVICE_BUSY: NTSTATUS = 0x8000_0011u32 as i32;
pub const STATUS_CANNOT_DELETE: NTSTATUS = 0xC000_0121u32 as i32;
pub const STATUS_NOT_SUPPORTED: NTSTATUS = 0xC000_00BBu32 as i32;

pub const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
pub const FILE_ATTRIBUTE_ARCHIVE: u32 = 0x20;
pub const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;

pub const FILE_DIRECTORY_FILE: u32 = 0x0000_0001;
pub const FILE_NON_DIRECTORY_FILE: u32 = 0x0000_0040;
pub const FILE_DELETE_ON_CLOSE: u32 = 0x0000_1000;

/// `Cleanup` flags (`FspCleanup*`).
pub const CLEANUP_DELETE: u32 = 0x01;
pub const CLEANUP_SET_ALLOCATION_SIZE: u32 = 0x02;

/// FSP_FSCTL_FILE_INFO (72 bytes).
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct FileInfo {
    pub FileAttributes: u32,
    pub ReparseTag: u32,
    pub AllocationSize: u64,
    pub FileSize: u64,
    pub CreationTime: u64,
    pub LastAccessTime: u64,
    pub LastWriteTime: u64,
    pub ChangeTime: u64,
    pub IndexNumber: u64,
    pub HardLinks: u32,
    pub EaSize: u32,
}

/// FSP_FSCTL_VOLUME_INFO (88 bytes).
#[repr(C)]
pub struct VolumeInfo {
    pub TotalSize: u64,
    pub FreeSize: u64,
    pub VolumeLabelLength: u16,
    pub VolumeLabel: [u16; 32],
}

/// FSP_FSCTL_DIR_INFO header (104 bytes), followed in memory by the UTF-16 name (no NUL).
#[repr(C)]
pub struct DirInfoHeader {
    pub Size: u16,
    pub FileInfo: FileInfo,
    pub NextOffset_or_padding: [u8; 24],
}

/// FSP_FSCTL_VOLUME_PARAMS (V1, 504 bytes). Bitfields are kept as raw `u32` words.
#[repr(C)]
pub struct VolumeParams {
    pub Version: u16,
    pub SectorSize: u16,
    pub SectorsPerAllocationUnit: u16,
    pub MaxComponentLength: u16,
    pub VolumeCreationTime: u64,
    pub VolumeSerialNumber: u32,
    pub TransactTimeout: u32,
    pub IrpTimeout: u32,
    pub IrpCapacity: u32,
    pub FileInfoTimeout: u32,
    /// See the `VP_*` bits.
    pub Flags0: u32,
    pub Prefix: [u16; 192],
    pub FileSystemName: [u16; 16],
    pub Flags1: u32,
    pub VolumeInfoTimeout: u32,
    pub DirInfoTimeout: u32,
    pub SecurityTimeout: u32,
    pub StreamInfoTimeout: u32,
    pub EaTimeout: u32,
    pub FsextControlCode: u32,
    pub Reserved32: [u32; 1],
    pub Reserved64: [u64; 2],
}

pub const VP_CASE_SENSITIVE_SEARCH: u32 = 1 << 0;
pub const VP_CASE_PRESERVED_NAMES: u32 = 1 << 1;
pub const VP_UNICODE_ON_DISK: u32 = 1 << 2;
pub const VP_PERSISTENT_ACLS: u32 = 1 << 3;
pub const VP_READ_ONLY_VOLUME: u32 = 1 << 9;
pub const VP_POST_CLEANUP_WHEN_MODIFIED_ONLY: u32 = 1 << 10;
/// Tell the file system when a directory query names one file: `GetDirInfoByName` answers it.
pub const VP_PASS_QUERY_DIRECTORY_FILE_NAME: u32 = 1 << 13;
pub const VP_FLUSH_AND_PURGE_ON_CLEANUP: u32 = 1 << 14;
/// `FileContext` is a per-open descriptor (UserContext2), not a shared file node. REQUIRED when each
/// `Open`/`Create` returns a distinct pointer; otherwise WinFsp assumes the same pointer for every
/// open of a name and the per-open `Close` frees it twice (the spike heap corruption).
pub const VP_UM_FILE_CONTEXT_IS_USER_CONTEXT2: u32 = 1 << 16;

/// Prefix of FSP_FILE_SYSTEM: the only fields we read (`UserContext` carries our state pointer).
#[repr(C)]
pub struct FspFileSystem {
    pub Version: u16,
    pub UserContext: *mut c_void,
}

type Fs = *mut FspFileSystem;
type Slot = Option<unsafe extern "C" fn()>;

/// The head of FSP_FSCTL_TRANSACT_REQ: what a response sent later has to echo.
#[repr(C)]
pub struct TransactRequestHead {
    pub Version: u16,
    pub Size: u16,
    pub Kind: u32,
    pub Hint: u64,
}

/// FSP_FSCTL_TRANSACT_RSP (128 bytes) for the calls whose answer is a file information: write,
/// flush and set information. `Rest` is the part of its union those do not use.
#[repr(C)]
pub struct TransactResponse {
    pub Version: u16,
    pub Size: u16,
    pub Kind: u32,
    pub Hint: u64,
    /// IoStatus: the bytes a write wrote, then the status.
    pub Information: u32,
    pub Status: u32,
    pub FileInfo: FileInfo,
    pub Rest: [u64; 4],
}

/// FSP_FILE_SYSTEM_OPERATION_CONTEXT: the request and response of the callback running on this
/// thread.
#[repr(C)]
pub struct OperationContext {
    pub Request: *const TransactRequestHead,
    pub Response: *mut c_void,
}

/// FSP_FILE_SYSTEM_INTERFACE: exactly 64 pointer slots in header order. `None` slots are
/// answered by WinFsp with STATUS_INVALID_DEVICE_REQUEST.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FsInterface {
    pub GetVolumeInfo: Option<unsafe extern "C" fn(Fs, *mut VolumeInfo) -> NTSTATUS>,
    pub SetVolumeLabel: Slot,
    pub GetSecurityByName:
        Option<unsafe extern "C" fn(Fs, PWSTR, *mut u32, *mut c_void, *mut usize) -> NTSTATUS>,
    pub Create: Option<
        unsafe extern "C" fn(
            Fs,
            PWSTR,
            u32,
            u32,
            u32,
            *mut c_void,
            u64,
            *mut *mut c_void,
            *mut FileInfo,
        ) -> NTSTATUS,
    >,
    pub Open: Option<
        unsafe extern "C" fn(Fs, PWSTR, u32, u32, *mut *mut c_void, *mut FileInfo) -> NTSTATUS,
    >,
    pub Overwrite:
        Option<unsafe extern "C" fn(Fs, *mut c_void, u32, u8, u64, *mut FileInfo) -> NTSTATUS>,
    pub Cleanup: Option<unsafe extern "C" fn(Fs, *mut c_void, PWSTR, u32)>,
    pub Close: Option<unsafe extern "C" fn(Fs, *mut c_void)>,
    pub Read:
        Option<unsafe extern "C" fn(Fs, *mut c_void, *mut c_void, u64, u32, *mut u32) -> NTSTATUS>,
    pub Write: Option<
        unsafe extern "C" fn(
            Fs,
            *mut c_void,
            *mut c_void,
            u64,
            u32,
            u8,
            u8,
            *mut u32,
            *mut FileInfo,
        ) -> NTSTATUS,
    >,
    pub Flush: Option<unsafe extern "C" fn(Fs, *mut c_void, *mut FileInfo) -> NTSTATUS>,
    pub GetFileInfo: Option<unsafe extern "C" fn(Fs, *mut c_void, *mut FileInfo) -> NTSTATUS>,
    pub SetBasicInfo: Option<
        unsafe extern "C" fn(Fs, *mut c_void, u32, u64, u64, u64, u64, *mut FileInfo) -> NTSTATUS,
    >,
    pub SetFileSize:
        Option<unsafe extern "C" fn(Fs, *mut c_void, u64, u8, *mut FileInfo) -> NTSTATUS>,
    pub CanDelete: Option<unsafe extern "C" fn(Fs, *mut c_void, PWSTR) -> NTSTATUS>,
    pub Rename: Option<unsafe extern "C" fn(Fs, *mut c_void, PWSTR, PWSTR, u8) -> NTSTATUS>,
    pub GetSecurity:
        Option<unsafe extern "C" fn(Fs, *mut c_void, *mut c_void, *mut usize) -> NTSTATUS>,
    pub SetSecurity: Option<unsafe extern "C" fn(Fs, *mut c_void, u32, *mut c_void) -> NTSTATUS>,
    pub ReadDirectory: Option<
        unsafe extern "C" fn(Fs, *mut c_void, PWSTR, PWSTR, *mut c_void, u32, *mut u32) -> NTSTATUS,
    >,
    pub ResolveReparsePoints: Slot,
    pub GetReparsePoint: Slot,
    pub SetReparsePoint: Slot,
    pub DeleteReparsePoint: Slot,
    pub GetStreamInfo: Slot,
    pub GetDirInfoByName:
        Option<unsafe extern "C" fn(Fs, *mut c_void, PWSTR, *mut DirInfoHeader) -> NTSTATUS>,
    pub Control: Slot,
    pub SetDelete: Option<unsafe extern "C" fn(Fs, *mut c_void, PWSTR, u8) -> NTSTATUS>,
    pub CreateEx: Slot,
    pub OverwriteEx: Slot,
    pub GetEa: Slot,
    pub SetEa: Slot,
    pub Obsolete0: Slot,
    pub DispatcherStopped: Option<unsafe extern "C" fn(Fs, u8)>,
    pub Reserved: [usize; 31],
}

impl FsInterface {
    pub fn zeroed() -> Self {
        // SAFETY: every field is an `Option<fn>` (None = 0) or an integer array.
        unsafe { std::mem::zeroed() }
    }
}

impl VolumeParams {
    pub fn zeroed() -> Self {
        // SAFETY: plain integers and arrays.
        unsafe { std::mem::zeroed() }
    }
}

const _: () = assert!(std::mem::size_of::<FsInterface>() == 64 * 8);
const _: () = assert!(std::mem::size_of::<VolumeParams>() == 504);
const _: () = assert!(std::mem::size_of::<VolumeInfo>() == 88);
const _: () = assert!(std::mem::size_of::<FileInfo>() == 72);
const _: () = assert!(std::mem::size_of::<DirInfoHeader>() == 104);
const _: () = assert!(std::mem::offset_of!(FspFileSystem, UserContext) == 8);
const _: () = assert!(std::mem::size_of::<TransactResponse>() == 128);
const _: () = assert!(std::mem::offset_of!(TransactResponse, FileInfo) == 24);
const _: () = assert!(std::mem::offset_of!(TransactRequestHead, Hint) == 8);
// Slot positions that the header fixes (a reorder would silently break the ABI).
const _: () = assert!(std::mem::offset_of!(FsInterface, GetSecurityByName) == 2 * 8);
const _: () = assert!(std::mem::offset_of!(FsInterface, Read) == 8 * 8);
const _: () = assert!(std::mem::offset_of!(FsInterface, ReadDirectory) == 18 * 8);
const _: () = assert!(std::mem::offset_of!(FsInterface, SetDelete) == 26 * 8);
const _: () = assert!(std::mem::offset_of!(FsInterface, DispatcherStopped) == 32 * 8);

// ---- hand-declared Win32 ------------------------------------------------------------------------
#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    fn FreeLibrary(module: *mut c_void) -> i32;
}
#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegGetValueW(
        hkey: isize,
        sub: *const u16,
        value: *const u16,
        flags: u32,
        ty: *mut u32,
        data: *mut c_void,
        len: *mut u32,
    ) -> i32;
}

/// NUL-terminated UTF-16.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// WinFsp `InstallDir` from the registry (the installer writes the 32-bit view key).
pub fn install_dir() -> Option<String> {
    const HKLM: isize = 0x8000_0002u32 as i32 as isize;
    const RRF_RT_REG_SZ: u32 = 0x2;
    let sub = wide(r"SOFTWARE\WOW6432Node\WinFsp");
    let val = wide("InstallDir");
    let mut buf = [0u16; 520];
    let mut len = (buf.len() * 2) as u32;
    // SAFETY: NUL-terminated strings; buf/len describe a writable buffer.
    let rc = unsafe {
        RegGetValueW(
            HKLM,
            sub.as_ptr(),
            val.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if rc != 0 {
        return None;
    }
    Some(String::from_utf16_lossy(
        &buf[..(len as usize / 2).saturating_sub(1)],
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    NotInstalled,
    CannotLoad(String),
    MissingExport(&'static str),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInstalled => f.write_str("WinFsp is not installed"),
            Self::CannotLoad(p) => write!(f, "cannot load {p}"),
            Self::MissingExport(n) => write!(f, "WinFsp is missing the export {n}"),
        }
    }
}

impl std::error::Error for LoadError {}

fn load_cached<T: Copy, E>(
    cache: &Mutex<Option<T>>,
    load: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    let mut value = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(value) = *value {
        return Ok(value);
    }
    let loaded = load()?;
    *value = Some(loaded);
    Ok(loaded)
}

fn resolve_or_release<H: Copy, T, E>(
    module: H,
    resolve: impl FnOnce(H) -> Result<T, E>,
    release: impl FnOnce(H),
) -> Result<T, E> {
    match resolve(module) {
        Ok(value) => Ok(value),
        Err(error) => {
            release(module);
            Err(error)
        }
    }
}

macro_rules! api {
    ($( $name:ident : $ty:ty ),* $(,)?) => {
        /// Copyable function table resolved once for the process from `winfsp-x64.dll`.
        #[derive(Clone, Copy)]
        pub struct Api { $( pub $name: $ty, )* }

        impl Api {
            fn resolve(h: *mut c_void) -> Result<Api, LoadError> {
                Ok(Api { $( $name: {
                    // SAFETY: NUL-terminated name; the declared type mirrors winfsp.h.
                    let p = unsafe { GetProcAddress(h, concat!(stringify!($name), "\0").as_ptr()) };
                    if p.is_null() { return Err(LoadError::MissingExport(stringify!($name))); }
                    unsafe { std::mem::transmute::<*mut c_void, $ty>(p) }
                }, )* })
            }
        }
    };
}

api! {
    FspFileSystemCreate: unsafe extern "C" fn(PWSTR, *const VolumeParams, *const FsInterface, *mut Fs) -> NTSTATUS,
    FspFileSystemDelete: unsafe extern "C" fn(Fs),
    FspFileSystemSetMountPoint: unsafe extern "C" fn(Fs, PWSTR) -> NTSTATUS,
    FspFileSystemRemoveMountPoint: unsafe extern "C" fn(Fs),
    FspFileSystemStartDispatcher: unsafe extern "C" fn(Fs, u32) -> NTSTATUS,
    FspFileSystemStopDispatcher: unsafe extern "C" fn(Fs),
    FspFileSystemMountPointF: unsafe extern "C" fn(Fs) -> PWSTR,
    FspFileSystemAcquireDirectoryBuffer: unsafe extern "C" fn(*mut *mut c_void, u8, *mut NTSTATUS) -> u8,
    FspFileSystemFillDirectoryBuffer: unsafe extern "C" fn(*mut *mut c_void, *mut DirInfoHeader, *mut NTSTATUS) -> u8,
    FspFileSystemReleaseDirectoryBuffer: unsafe extern "C" fn(*mut *mut c_void),
    FspFileSystemReadDirectoryBuffer: unsafe extern "C" fn(*mut *mut c_void, PWSTR, *mut c_void, u32, *mut u32),
    FspFileSystemDeleteDirectoryBuffer: unsafe extern "C" fn(*mut *mut c_void),
    FspFileSystemSetDebugLogF: unsafe extern "C" fn(Fs, u32),
    FspDebugLogSetHandle: unsafe extern "C" fn(*mut c_void),
    FspFileSystemSendResponse: unsafe extern "C" fn(Fs, *mut TransactResponse),
    FspFileSystemGetOperationContext: unsafe extern "C" fn() -> *const OperationContext,
}

static API_CACHE: OnceLock<Mutex<Option<Api>>> = OnceLock::new();

impl Api {
    /// Locate `winfsp-x64.dll` through the registry and load it.
    pub fn load() -> Result<Api, LoadError> {
        let cache = API_CACHE.get_or_init(|| Mutex::new(None));
        load_cached(cache, || {
            let dir = install_dir().ok_or(LoadError::NotInstalled)?;
            let sep = if dir.ends_with('\\') { "" } else { "\\" };
            let path = format!("{dir}{sep}bin\\winfsp-x64.dll");
            let w = wide(&path);
            // SAFETY: NUL-terminated path; successful resolution retains this one reference so
            // every copied function pointer remains valid for the process lifetime.
            let module = unsafe { LoadLibraryW(w.as_ptr()) };
            if module.is_null() {
                return Err(LoadError::CannotLoad(path));
            }
            resolve_or_release(module, Self::resolve, |module| {
                // SAFETY: `module` is the successful LoadLibraryW result above.
                unsafe { FreeLibrary(module) };
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn wide_is_nul_terminated() {
        assert_eq!(wide("ab"), vec![97, 98, 0]);
    }

    #[test]
    fn load_succeeds_or_reports_not_installed() {
        match Api::load() {
            Ok(_) => {}
            Err(LoadError::NotInstalled) => {}
            Err(e) => panic!("WinFsp present but unusable: {e}"),
        }
    }

    #[test]
    fn successful_module_load_is_reused_and_failures_are_not_cached() {
        let cache = Mutex::new(None);
        let loads = AtomicUsize::new(0);
        let error = load_cached(&cache, || {
            loads.fetch_add(1, Ordering::SeqCst);
            Err::<u8, _>("module unavailable")
        })
        .unwrap_err();
        assert_eq!(error, "module unavailable");

        let first = load_cached(&cache, || {
            loads.fetch_add(1, Ordering::SeqCst);
            Ok::<_, &str>(17u8)
        })
        .unwrap();
        let second = load_cached(&cache, || {
            loads.fetch_add(1, Ordering::SeqCst);
            Ok::<_, &str>(23u8)
        })
        .unwrap();

        assert_eq!(first, 17);
        assert_eq!(second, 17);
        assert_eq!(loads.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn failed_export_resolution_releases_the_module_reference() {
        let releases = AtomicUsize::new(0);
        let error = resolve_or_release(
            7u8,
            |_| Err::<(), _>("missing export"),
            |_| {
                releases.fetch_add(1, Ordering::SeqCst);
            },
        )
        .unwrap_err();

        assert_eq!(error, "missing export");
        assert_eq!(releases.load(Ordering::SeqCst), 1);
    }
}
