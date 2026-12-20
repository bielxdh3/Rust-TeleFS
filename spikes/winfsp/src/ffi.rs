//! Minimal, hand-written WinFsp FFI (layouts verified against the public WinFsp
//! headers `winfsp/winfsp.h` and `winfsp/fsctl.h`, including their static asserts:
//! VOLUME_PARAMS = 504, VOLUME_INFO = 88, FILE_INFO = 72, DIR_INFO = 104,
//! FSP_FILE_SYSTEM_INTERFACE = 64 pointers).
//!
//! The DLL is loaded at run time (LoadLibraryW) so there is no link-time dependency
//! on WinFsp: the application starts and can show a friendly "install WinFsp"
//! message when the driver is absent.

#![allow(non_snake_case, non_camel_case_types, dead_code)]

use std::ffi::c_void;

pub type NTSTATUS = i32;
pub type PWSTR = *mut u16;

pub const STATUS_SUCCESS: NTSTATUS = 0;
pub const STATUS_BUFFER_OVERFLOW: NTSTATUS = 0x8000_0005u32 as i32;
pub const STATUS_INVALID_DEVICE_REQUEST: NTSTATUS = 0xC000_0010u32 as i32;
pub const STATUS_MEDIA_WRITE_PROTECTED: NTSTATUS = 0xC000_00A2u32 as i32;
pub const STATUS_END_OF_FILE: NTSTATUS = 0xC000_0011u32 as i32;
pub const STATUS_OBJECT_NAME_NOT_FOUND: NTSTATUS = 0xC000_0034u32 as i32;

pub const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;

/// FSP_FSCTL_FILE_INFO (72 bytes).
#[repr(C)]
#[derive(Clone, Copy, Default)]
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

/// FSP_FSCTL_DIR_INFO header (104 bytes) followed by the UTF-16 name (no NUL).
#[repr(C)]
pub struct DirInfoHeader {
    pub Size: u16,
    pub FileInfo: FileInfo,
    pub NextOffset_or_padding: [u8; 24],
}

/// FSP_FSCTL_VOLUME_PARAMS (V1, 504 bytes). Bitfields are kept as raw u32 words.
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
    /// Bit 0 CaseSensitiveSearch, 1 CasePreservedNames, 2 UnicodeOnDisk,
    /// 3 PersistentAcls, 9 ReadOnlyVolume, 10 PostCleanupWhenModifiedOnly, ...
    pub Flags0: u32,
    pub Prefix: [u16; 192],
    pub FileSystemName: [u16; 16],
    /// V1 flags (VolumeInfoTimeoutValid ...), unused here.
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

pub const VP_CASE_PRESERVED_NAMES: u32 = 1 << 1;
pub const VP_UNICODE_ON_DISK: u32 = 1 << 2;
pub const VP_PERSISTENT_ACLS: u32 = 1 << 3;
pub const VP_READ_ONLY_VOLUME: u32 = 1 << 9;
pub const VP_FLUSH_AND_PURGE_ON_CLEANUP: u32 = 1 << 14;
/// Per-open FileContext (each Open returns a distinct pointer and gets exactly one Close).
pub const VP_UM_FILE_CONTEXT_IS_USER_CONTEXT2: u32 = 1 << 16;

/// Opaque FSP_FILE_SYSTEM. We only need the pointer (792 bytes on x64; allocated by WinFsp).
#[repr(C)]
pub struct FspFileSystem {
    _opaque: [u8; 0],
}

type Fs = *mut FspFileSystem;

/// FSP_FILE_SYSTEM_INTERFACE: exactly 64 function-pointer slots, in header order.
/// Unused operations stay `None` (WinFsp then answers STATUS_INVALID_DEVICE_REQUEST).
#[repr(C)]
pub struct FsInterface {
    pub GetVolumeInfo: Option<unsafe extern "C" fn(Fs, *mut VolumeInfo) -> NTSTATUS>,
    pub SetVolumeLabel: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub GetSecurityByName:
        Option<unsafe extern "C" fn(Fs, PWSTR, *mut u32, *mut c_void, *mut usize) -> NTSTATUS>,
    pub Create: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub Open:
        Option<unsafe extern "C" fn(Fs, PWSTR, u32, u32, *mut *mut c_void, *mut FileInfo) -> NTSTATUS>,
    pub Overwrite: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub Cleanup: Option<unsafe extern "C" fn(Fs, *mut c_void, PWSTR, u32)>,
    pub Close: Option<unsafe extern "C" fn(Fs, *mut c_void)>,
    pub Read:
        Option<unsafe extern "C" fn(Fs, *mut c_void, *mut c_void, u64, u32, *mut u32) -> NTSTATUS>,
    pub Write: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub Flush: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub GetFileInfo: Option<unsafe extern "C" fn(Fs, *mut c_void, *mut FileInfo) -> NTSTATUS>,
    pub SetBasicInfo: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub SetFileSize: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub CanDelete: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub Rename: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub GetSecurity: Option<unsafe extern "C" fn(Fs, *mut c_void, *mut c_void, *mut usize) -> NTSTATUS>,
    pub SetSecurity: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub ReadDirectory: Option<
        unsafe extern "C" fn(Fs, *mut c_void, PWSTR, PWSTR, *mut c_void, u32, *mut u32) -> NTSTATUS,
    >,
    pub ResolveReparsePoints: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub GetReparsePoint: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub SetReparsePoint: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub DeleteReparsePoint: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub GetStreamInfo: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub GetDirInfoByName: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub Control: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub SetDelete: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub CreateEx: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub OverwriteEx: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub GetEa: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub SetEa: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub Obsolete0: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub DispatcherStopped: Option<unsafe extern "C" fn(Fs, u8)>,
    pub Reserved: [usize; 31],
}

const _: () = assert!(std::mem::size_of::<FsInterface>() == 64 * 8);
const _: () = assert!(std::mem::size_of::<VolumeParams>() == 504);
const _: () = assert!(std::mem::size_of::<VolumeInfo>() == 88);
const _: () = assert!(std::mem::size_of::<FileInfo>() == 72);
const _: () = assert!(std::mem::size_of::<DirInfoHeader>() == 104);

// ---- hand-declared Win32 (kernel32 / advapi32) ------------------------------------
#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    pub fn LocalFree(p: *mut c_void) -> *mut c_void;
    pub fn GetStdHandle(n: u32) -> *mut c_void;
    pub fn GetCurrentProcess() -> *mut c_void;
    pub fn TerminateProcess(h: *mut c_void, code: u32) -> i32;
}
#[link(name = "advapi32")]
extern "system" {
    fn RegGetValueW(
        hkey: isize,
        sub: *const u16,
        value: *const u16,
        flags: u32,
        ty: *mut u32,
        data: *mut c_void,
        len: *mut u32,
    ) -> i32;
    pub fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        sddl: *const u16,
        revision: u32,
        out_sd: *mut *mut c_void,
        out_len: *mut u32,
    ) -> i32;
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// InstallDir of WinFsp from the registry (the installer writes the 32-bit view key).
pub fn install_dir() -> Option<String> {
    const HKLM: isize = 0x8000_0002u32 as i32 as isize;
    const RRF_RT_REG_SZ: u32 = 0x2;
    let sub = wide(r"SOFTWARE\WOW6432Node\WinFsp");
    let val = wide("InstallDir");
    let mut buf = [0u16; 520];
    let mut len = (buf.len() * 2) as u32;
    // SAFETY: valid NUL-terminated strings; buf/len describe a writable buffer.
    let rc = unsafe {
        RegGetValueW(HKLM, sub.as_ptr(), val.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(),
                     buf.as_mut_ptr().cast(), &mut len)
    };
    if rc != 0 {
        return None;
    }
    let n = (len as usize / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(&buf[..n]))
}

/// Function table resolved with GetProcAddress. Missing symbol => load error.
pub struct Api {
    pub FspFileSystemCreate:
        unsafe extern "C" fn(PWSTR, *const VolumeParams, *const FsInterface, *mut Fs) -> NTSTATUS,
    pub FspFileSystemDelete: unsafe extern "C" fn(Fs),
    pub FspFileSystemSetMountPoint: unsafe extern "C" fn(Fs, PWSTR) -> NTSTATUS,
    pub FspFileSystemStartDispatcher: unsafe extern "C" fn(Fs, u32) -> NTSTATUS,
    pub FspFileSystemStopDispatcher: unsafe extern "C" fn(Fs),
    pub FspFileSystemMountPointF: unsafe extern "C" fn(Fs) -> PWSTR,
    pub FspFileSystemAddDirInfo:
        unsafe extern "C" fn(*mut DirInfoHeader, *mut c_void, u32, *mut u32) -> u8,
    pub FspFileSystemAcquireDirectoryBuffer:
        unsafe extern "C" fn(*mut *mut c_void, u8, *mut NTSTATUS) -> u8,
    pub FspFileSystemFillDirectoryBuffer:
        unsafe extern "C" fn(*mut *mut c_void, *mut DirInfoHeader, *mut NTSTATUS) -> u8,
    pub FspFileSystemReleaseDirectoryBuffer: unsafe extern "C" fn(*mut *mut c_void),
    pub FspFileSystemReadDirectoryBuffer:
        unsafe extern "C" fn(*mut *mut c_void, PWSTR, *mut c_void, u32, *mut u32),
    pub FspFileSystemDeleteDirectoryBuffer: unsafe extern "C" fn(*mut *mut c_void),
    pub FspFileSystemSetDebugLogF: unsafe extern "C" fn(Fs, u32),
    pub FspDebugLogSetHandle: unsafe extern "C" fn(*mut c_void),
    pub FspVersion: Option<unsafe extern "C" fn(*mut u32) -> NTSTATUS>,
}

impl Api {
    /// Locate and load winfsp-x64.dll. Err(String) is user-presentable.
    pub fn load() -> Result<Api, String> {
        let dir = install_dir().ok_or("WinFsp not installed (registry key HKLM\\SOFTWARE\\WOW6432Node\\WinFsp missing)")?;
        let path = format!("{}bin\\winfsp-x64.dll", if dir.ends_with('\\') { dir } else { format!("{dir}\\") });
        let w = wide(&path);
        // SAFETY: path is NUL-terminated; the module stays loaded for the process lifetime.
        let h = unsafe { LoadLibraryW(w.as_ptr()) };
        if h.is_null() {
            return Err(format!("cannot load {path}"));
        }
        macro_rules! sym {
            ($n:literal) => {{
                // SAFETY: symbol names are NUL-terminated; transmute target types mirror winfsp.h.
                let p = unsafe { GetProcAddress(h, concat!($n, "\0").as_ptr()) };
                if p.is_null() {
                    return Err(format!("missing export {}", $n));
                }
                unsafe { std::mem::transmute(p) }
            }};
        }
        let opt = unsafe { GetProcAddress(h, b"FspVersion\0".as_ptr()) };
        Ok(Api {
            FspFileSystemCreate: sym!("FspFileSystemCreate"),
            FspFileSystemDelete: sym!("FspFileSystemDelete"),
            FspFileSystemSetMountPoint: sym!("FspFileSystemSetMountPoint"),
            FspFileSystemStartDispatcher: sym!("FspFileSystemStartDispatcher"),
            FspFileSystemStopDispatcher: sym!("FspFileSystemStopDispatcher"),
            FspFileSystemMountPointF: sym!("FspFileSystemMountPointF"),
            FspFileSystemAddDirInfo: sym!("FspFileSystemAddDirInfo"),
            FspFileSystemAcquireDirectoryBuffer: sym!("FspFileSystemAcquireDirectoryBuffer"),
            FspFileSystemFillDirectoryBuffer: sym!("FspFileSystemFillDirectoryBuffer"),
            FspFileSystemReleaseDirectoryBuffer: sym!("FspFileSystemReleaseDirectoryBuffer"),
            FspFileSystemReadDirectoryBuffer: sym!("FspFileSystemReadDirectoryBuffer"),
            FspFileSystemDeleteDirectoryBuffer: sym!("FspFileSystemDeleteDirectoryBuffer"),
            FspFileSystemSetDebugLogF: sym!("FspFileSystemSetDebugLogF"),
            FspDebugLogSetHandle: sym!("FspDebugLogSetHandle"),
            FspVersion: if opt.is_null() { None } else { Some(unsafe { std::mem::transmute(opt) }) },
        })
    }
}
