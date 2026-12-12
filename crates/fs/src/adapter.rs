//! WinFsp callbacks over a core `Volume`.
//!
//! Threading: WinFsp calls these on its dispatcher threads (their number bounds concurrency).
//! Core's async calls are driven with `Handle::block_on` on the calling dispatcher thread, so a
//! slow remote read only occupies that one thread; no lock of ours is held across a call into
//! core, and per-file state lives in the `FileCtx` of that open.
//! Every callback body runs under `catch_unwind`: a panic becomes `STATUS_INTERNAL_ERROR`
//! instead of unwinding into the driver.

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};
use telefs_core::catalog::{Node, NodeKind};
use telefs_core::error::CoreError;
use telefs_core::storage::RemoteStorage;
use telefs_core::volume::{Handle, Volume};
use winfsp_sys as w;
use winfsp_sys::{Api, DirInfoHeader, FileInfo, FsInterface, FspFileSystem, NTSTATUS, PWSTR};

use crate::append::{self, AppendLocks};
use crate::{status, translate};

/// State shared by all callbacks of one mount (reachable through `FSP_FILE_SYSTEM.UserContext`).
pub(crate) struct Shared<S: RemoteStorage> {
    pub vol: Volume<S>,
    pub rt: tokio::runtime::Handle,
    pub api: Api,
    pub sd: Vec<u8>,
    pub created_filetime: u64,
    pub capacity: u64,
    pub label: Vec<u16>,
    /// Number of live `FileCtx` (opens not yet closed); unmount waits for it to reach zero.
    pub open_count: AtomicUsize,
    /// Makes write-to-end-of-file atomic per file.
    pub append_locks: AppendLocks,
}

pub(crate) struct FileCtx {
    handle: Handle,
    is_dir: bool,
    dirbuf: AtomicPtr<c_void>,
}

// ---- helpers -----------------------------------------------------------------------------------

fn run(f: impl FnOnce() -> NTSTATUS) -> NTSTATUS {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(w::STATUS_INTERNAL_ERROR)
}

fn st(e: &CoreError) -> NTSTATUS {
    status::status_of(e.kind())
}

/// SAFETY (all four): WinFsp passes the pointers it received from us / the kernel and keeps
/// them valid for the duration of the callback.
unsafe fn shared<'a, S: RemoteStorage>(fs: *mut FspFileSystem) -> &'a Shared<S> {
    unsafe { &*((*fs).UserContext as *const Shared<S>) }
}

unsafe fn ctx<'a>(p: *mut c_void) -> &'a FileCtx {
    unsafe { &*(p as *const FileCtx) }
}

unsafe fn pwstr(p: PWSTR) -> String {
    let mut n = 0;
    unsafe {
        while *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }
}

fn info_of(n: &Node) -> FileInfo {
    let t = translate::ms_to_filetime;
    let dir = n.kind == NodeKind::Dir;
    FileInfo {
        FileAttributes: translate::attributes(n.kind, n.readonly),
        AllocationSize: if dir {
            0
        } else {
            translate::allocation_size(n.size)
        },
        FileSize: if dir { 0 } else { n.size },
        CreationTime: t(n.ctime_ms),
        LastAccessTime: t(n.atime_ms),
        LastWriteTime: t(n.mtime_ms),
        ChangeTime: t(n.mtime_ms),
        IndexNumber: n.id,
        ..Default::default()
    }
}

fn new_ctx<S: RemoteStorage>(sh: &Shared<S>, handle: Handle, is_dir: bool) -> *mut c_void {
    sh.open_count.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(FileCtx {
        handle,
        is_dir,
        dirbuf: AtomicPtr::new(std::ptr::null_mut()),
    }))
    .cast()
}

fn current_info<S: RemoteStorage>(sh: &Shared<S>, c: &FileCtx) -> Result<FileInfo, CoreError> {
    let node = if c.is_dir {
        sh.vol.stat_id(sh.vol.node_id(c.handle)?)?
    } else {
        sh.vol.fstat(c.handle)?
    };
    Ok(info_of(&node))
}

fn deny_readonly_file<S: RemoteStorage>(sh: &Shared<S>, c: &FileCtx) -> Result<(), NTSTATUS> {
    if c.is_dir {
        return Ok(());
    }
    match sh.vol.fstat(c.handle) {
        Ok(node) if node.readonly => Err(w::STATUS_ACCESS_DENIED),
        Ok(_) => Ok(()),
        Err(e) => Err(st(&e)),
    }
}

fn write_access(access: u32) -> bool {
    const FILE_WRITE_DATA: u32 = 0x0002;
    const FILE_APPEND_DATA: u32 = 0x0004;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const GENERIC_ALL: u32 = 0x1000_0000;
    access & (FILE_WRITE_DATA | FILE_APPEND_DATA | GENERIC_WRITE | GENERIC_ALL) != 0
}

// ---- callbacks ---------------------------------------------------------------------------------

unsafe extern "C" fn get_volume_info<S: RemoteStorage>(
    fs: *mut FspFileSystem,
    vi: *mut w::VolumeInfo,
) -> NTSTATUS {
    run(|| unsafe {
        let sh = shared::<S>(fs);
        let used = sh.vol.stats().map(|s| s.cache.used).unwrap_or(0);
        (*vi).TotalSize = sh.capacity;
        (*vi).FreeSize = sh.capacity.saturating_sub(used);
        let n = sh.label.len().min(32);
        (*vi).VolumeLabelLength = (n * 2) as u16;
        std::ptr::copy_nonoverlapping(sh.label.as_ptr(), (*vi).VolumeLabel.as_mut_ptr(), n);
        w::STATUS_SUCCESS
    })
}

unsafe fn copy_sd<S: RemoteStorage>(
    sh: &Shared<S>,
    sd: *mut c_void,
    sd_len: *mut usize,
) -> NTSTATUS {
    if sd_len.is_null() {
        return w::STATUS_SUCCESS;
    }
    unsafe {
        let need = sh.sd.len();
        let have = *sd_len;
        *sd_len = need;
        if have < need {
            return w::STATUS_BUFFER_OVERFLOW;
        }
        if !sd.is_null() {
            std::ptr::copy_nonoverlapping(sh.sd.as_ptr(), sd.cast::<u8>(), need);
        }
    }
    w::STATUS_SUCCESS
}

unsafe extern "C" fn get_security_by_name<S: RemoteStorage>(
    fs: *mut FspFileSystem,
    name: PWSTR,
    attrs: *mut u32,
    sd: *mut c_void,
    sd_len: *mut usize,
) -> NTSTATUS {
    run(|| unsafe {
        let sh = shared::<S>(fs);
        let node = match sh.vol.stat(&pwstr(name)) {
            Ok(n) => n,
            Err(e) => return st(&e),
        };
        if !attrs.is_null() {
            *attrs = translate::attributes(node.kind, node.readonly);
        }
        copy_sd(sh, sd, sd_len)
    })
}

unsafe extern "C" fn get_security<S: RemoteStorage>(
    fs: *mut FspFileSystem,
    _ctx: *mut c_void,
    sd: *mut c_void,
    sd_len: *mut usize,
) -> NTSTATUS {
    run(|| unsafe { copy_sd(shared::<S>(fs), sd, sd_len) })
}

unsafe extern "C" fn create<S: RemoteStorage>(
    fs: *mut FspFileSystem,
    name: PWSTR,
    options: u32,
    _access: u32,
    _attrs: u32,
    _sd: *mut c_void,
    _alloc: u64,
    out_ctx: *mut *mut c_void,
    fi: *mut FileInfo,
) -> NTSTATUS {
    run(|| unsafe {
        let sh = shared::<S>(fs);
        let path = pwstr(name);
        if translate::want(options) == translate::Want::Dir {
            match sh
                .vol
                .mkdir(&path)
                .and_then(|n| sh.vol.open_dir(&path).map(|h| (h, n)))
            {
                Ok((h, n)) => {
                    *fi = info_of(&n);
                    *out_ctx = new_ctx(sh, h, true);
                    w::STATUS_SUCCESS
                }
                Err(e) => status::status_of_for_create(e.kind()),
            }
        } else {
            let made = sh
                .vol
                .create(&path)
                .and_then(|h| sh.vol.fstat(h).map(|n| (h, n)));
            match made {
                Ok((h, n)) => {
                    *fi = info_of(&n);
                    *out_ctx = new_ctx(sh, h, false);
                    w::STATUS_SUCCESS
                }
                Err(e) => status::status_of_for_create(e.kind()),
            }
        }
    })
}

unsafe extern "C" fn open<S: RemoteStorage>(
    fs: *mut FspFileSystem,
    name: PWSTR,
    options: u32,
    access: u32,
    out_ctx: *mut *mut c_void,
    fi: *mut FileInfo,
) -> NTSTATUS {
    run(|| unsafe {
        let sh = shared::<S>(fs);
        let path = pwstr(name);
        let node = match sh.vol.stat(&path) {
            Ok(n) => n,
            Err(e) => return st(&e),
        };
        let want = translate::want(options);
        if node.kind == NodeKind::Dir {
            if want == translate::Want::File {
                return w::STATUS_FILE_IS_A_DIRECTORY;
            }
            let h = match sh.vol.open_dir(&path) {
                Ok(h) => h,
                Err(e) => return st(&e),
            };
            let node = match sh.vol.fstat(h) {
                Ok(n) => n,
                Err(e) => {
                    let _ = sh.vol.close(h);
                    return st(&e);
                }
            };
            *fi = info_of(&node);
            *out_ctx = new_ctx(sh, h, true);
            return w::STATUS_SUCCESS;
        }
        if want == translate::Want::Dir {
            return w::STATUS_NOT_A_DIRECTORY;
        }
        if node.readonly && write_access(access) {
            return w::STATUS_ACCESS_DENIED;
        }
        match sh
            .vol
            .open_file(&path)
            .and_then(|h| sh.vol.fstat(h).map(|n| (h, n)))
        {
            Ok((h, n)) => {
                *fi = info_of(&n);
                *out_ctx = new_ctx(sh, h, false);
                w::STATUS_SUCCESS
            }
            Err(e) => st(&e),
        }
    })
}

unsafe extern "C" fn overwrite<S: RemoteStorage>(
    fs: *mut FspFileSystem,
    c: *mut c_void,
    _attrs: u32,
    _replace_attrs: u8,
    _alloc: u64,
    fi: *mut FileInfo,
) -> NTSTATUS {
    run(|| unsafe {
        let sh = shared::<S>(fs);
        let c = ctx(c);
        if c.is_dir {
            return w::STATUS_FILE_IS_A_DIRECTORY;
        }
        if let Err(s) = deny_readonly_file(sh, c) {
            return s;
        }
        let r = sh
            .rt
            .block_on(sh.vol.truncate(c.handle, 0))
            .and_then(|()| current_info(sh, c));
        match r {
            Ok(i) => {
                *fi = i;
                w::STATUS_SUCCESS
            }
            Err(e) => st(&e),
        }
    })
}

unsafe extern "C" fn cleanup<S: RemoteStorage>(
    fs: *mut FspFileSystem,
    c: *mut c_void,
    name: PWSTR,
    flags: u32,
) {
    let _ = run(|| unsafe {
        let sh = shared::<S>(fs);
        let c = ctx(c);
        if flags & w::CLEANUP_DELETE != 0 && !name.is_null() {
            let path = pwstr(name);
            let readonly = sh
                .vol
                .stat(&path)
                .is_ok_and(|node| node.kind == NodeKind::File && node.readonly);
            if !readonly {
                let _ = sh.vol.delete(&path);
            }
        } else if !c.is_dir {
            // Make staged data durable and queue it for upload as soon as the last user handle closes.
            let _ = sh.vol.flush(c.handle);
        }
        w::STATUS_SUCCESS
    });
}

unsafe extern "C" fn close<S: RemoteStorage>(fs: *mut FspFileSystem, c: *mut c_void) {
    let _ = run(|| unsafe {
        let sh = shared::<S>(fs);
        // SAFETY: `c` came from `new_ctx` and WinFsp sends exactly one Close per open.
        let c = Box::from_raw(c.cast::<FileCtx>());
        let _ = sh.vol.close(c.handle);
        let mut db = c.dirbuf.load(Ordering::Acquire);
        (sh.api.FspFileSystemDeleteDirectoryBuffer)(&mut db);
        drop(c);
        sh.open_count.fetch_sub(1, Ordering::AcqRel);
        w::STATUS_SUCCESS
    });
}

unsafe extern "C" fn read<S: RemoteStorage>(
    fs: *mut FspFileSystem,
    c: *mut c_void,
    buf: *mut c_void,
    offset: u64,
    len: u32,
    done: *mut u32,
) -> NTSTATUS {
    run(|| unsafe {
        let sh = shared::<S>(fs);
        let c = ctx(c);
        if c.is_dir {
            return w::STATUS_INVALID_DEVICE_REQUEST;
        }
        match sh.rt.block_on(sh.vol.read(c.handle, offset, len as usize)) {
            Ok(data) if data.is_empty() && len > 0 => w::STATUS_END_OF_FILE,
            Ok(data) => {
                let n = data.len().min(len as usize);
                std::ptr::copy_nonoverlapping(data.as_ptr(), buf.cast::<u8>(), n);
                *done = n as u32;
                w::STATUS_SUCCESS
            }
            Err(e) => st(&e),
        }
    })
}

unsafe extern "C" fn write<S: RemoteStorage>(
    fs: *mut FspFileSystem,
    c: *mut c_void,
    buf: *mut c_void,
    offset: u64,
    len: u32,
    to_end: u8,
    constrained: u8,
    done: *mut u32,
    fi: *mut FileInfo,
) -> NTSTATUS {
    run(|| unsafe {
        let sh = shared::<S>(fs);
        let c = ctx(c);
        *done = 0;
        if c.is_dir {
            return w::STATUS_INVALID_DEVICE_REQUEST;
        }
        if let Err(s) = deny_readonly_file(sh, c) {
            return s;
        }
        let data = std::slice::from_raw_parts(buf.cast::<u8>(), len as usize);
        let req = append::WriteReq {
            offset,
            to_end: to_end != 0,
            constrained: constrained != 0,
        };
        match append::write(&sh.vol, &sh.rt, &sh.append_locks, c.handle, data, req) {
            Ok(n) => *done = n as u32,
            Err(e) => return st(&e),
        }
        match current_info(sh, c) {
            Ok(i) => {
                *fi = i;
                w::STATUS_SUCCESS
            }
            Err(e) => st(&e),
        }
    })
}

unsafe extern "C" fn flush<S: RemoteStorage>(
    fs: *mut FspFileSystem,
    c: *mut c_void,
    fi: *mut FileInfo,
) -> NTSTATUS {
    run(|| unsafe {
        if c.is_null() {
            return w::STATUS_SUCCESS; // whole-volume flush: data is already durable locally
        }
        let sh = shared::<S>(fs);
        let c = ctx(c);
        if !c.is_dir
            && let Err(e) = sh.vol.flush(c.handle)
        {
            return st(&e);
        }
        match current_info(sh, c) {
            Ok(i) => {
                *fi = i;
                w::STATUS_SUCCESS
            }
            Err(e) => st(&e),
        }
    })
}

unsafe extern "C" fn get_file_info<S: RemoteStorage>(
    fs: *mut FspFileSystem,
    c: *mut c_void,
    fi: *mut FileInfo,
) -> NTSTATUS {
    run(|| unsafe {
        match current_info(shared::<S>(fs), ctx(c)) {
            Ok(i) => {
                *fi = i;
                w::STATUS_SUCCESS
            }
            Err(e) => st(&e),
        }
    })
}

unsafe extern "C" fn set_basic_info<S: RemoteStorage>(
    fs: *mut FspFileSystem,
    c: *mut c_void,
    attrs: u32,
    ct: u64,
    at: u64,
    wt: u64,
    _cht: u64,
    fi: *mut FileInfo,
) -> NTSTATUS {
    run(|| unsafe {
        let sh = shared::<S>(fs);
        let c = ctx(c);
        if attrs != translate::INVALID_FILE_ATTRIBUTES
            && let Err(e) = sh
                .vol
                .set_readonly(c.handle, attrs & translate::FILE_ATTRIBUTE_READONLY != 0)
        {
            return st(&e);
        }
        let created = (ct != 0).then(|| translate::filetime_to_ms(ct));
        let modified = (wt != 0).then(|| translate::filetime_to_ms(wt));
        let accessed = (at != 0).then(|| translate::filetime_to_ms(at));
        if (created.is_some() || modified.is_some() || accessed.is_some())
            && let Err(e) = sh.vol.set_times(c.handle, created, modified, accessed)
        {
            return st(&e);
        }
        match current_info(sh, c) {
            Ok(i) => {
                *fi = i;
                w::STATUS_SUCCESS
            }
            Err(e) => st(&e),
        }
    })
}

unsafe extern "C" fn set_file_size<S: RemoteStorage>(
    fs: *mut FspFileSystem,
    c: *mut c_void,
    new_size: u64,
    set_allocation: u8,
    fi: *mut FileInfo,
) -> NTSTATUS {
    run(|| unsafe {
        let sh = shared::<S>(fs);
        let c = ctx(c);
        if c.is_dir {
            return w::STATUS_INVALID_DEVICE_REQUEST;
        }
        if let Err(s) = deny_readonly_file(sh, c) {
            return s;
        }
        let h = c.handle;
        let target = if set_allocation != 0 {
            match sh.vol.fstat(h) {
                Ok(n) => translate::allocation_truncates(new_size, n.size),
                Err(e) => return st(&e),
            }
        } else {
            Some(new_size)
        };
        if let Some(t) = target
            && let Err(e) = sh.rt.block_on(sh.vol.truncate(h, t))
        {
            return st(&e);
        }
        match current_info(sh, c) {
            Ok(i) => {
                *fi = i;
                w::STATUS_SUCCESS
            }
            Err(e) => st(&e),
        }
    })
}

unsafe extern "C" fn can_delete<S: RemoteStorage>(
    fs: *mut FspFileSystem,
    _c: *mut c_void,
    name: PWSTR,
) -> NTSTATUS {
    run(|| unsafe {
        let sh = shared::<S>(fs);
        let path = pwstr(name);
        let node = match sh.vol.stat(&path) {
            Ok(n) => n,
            Err(e) => return st(&e),
        };
        if node.parent.is_none() {
            return w::STATUS_ACCESS_DENIED; // the root
        }
        if node.kind == NodeKind::File && node.readonly {
            return w::STATUS_ACCESS_DENIED;
        }
        if node.kind == NodeKind::Dir {
            match sh.vol.list(&path) {
                Ok(v) if !v.is_empty() => return w::STATUS_DIRECTORY_NOT_EMPTY,
                Ok(_) => {}
                Err(e) => return st(&e),
            }
        }
        w::STATUS_SUCCESS
    })
}

unsafe extern "C" fn rename<S: RemoteStorage>(
    fs: *mut FspFileSystem,
    _c: *mut c_void,
    from: PWSTR,
    to: PWSTR,
    replace: u8,
) -> NTSTATUS {
    run(|| unsafe {
        let sh = shared::<S>(fs);
        let (from, to) = (pwstr(from), pwstr(to));
        match sh.vol.rename(&from, &to, replace != 0) {
            Ok(_) => w::STATUS_SUCCESS,
            // Replacing a directory (or a directory by a file) is refused by Windows semantics.
            Err(CoreError::AlreadyExists) if replace != 0 => w::STATUS_ACCESS_DENIED,
            Err(e) => status::status_of_for_create(e.kind()),
        }
    })
}

/// Appends one entry to the directory buffer. Returns false when WinFsp could not store it.
unsafe fn fill_entry<S: RemoteStorage>(
    sh: &Shared<S>,
    dirbuf: *mut *mut c_void,
    name: &str,
    info: &FileInfo,
    status: &mut NTSTATUS,
) -> bool {
    let name16: Vec<u16> = name.encode_utf16().collect();
    let total = size_of::<DirInfoHeader>() + name16.len() * 2;
    // u64 storage keeps the 8-byte alignment of the header.
    let mut rec = vec![0u64; total.div_ceil(8)];
    unsafe {
        let hdr = rec.as_mut_ptr().cast::<DirInfoHeader>();
        (*hdr).Size = total as u16;
        (*hdr).FileInfo = *info;
        let dst = rec
            .as_mut_ptr()
            .cast::<u8>()
            .add(size_of::<DirInfoHeader>())
            .cast::<u16>();
        std::ptr::copy_nonoverlapping(name16.as_ptr(), dst, name16.len());
        (sh.api.FspFileSystemFillDirectoryBuffer)(dirbuf, hdr, status) != 0
    }
}

unsafe extern "C" fn read_directory<S: RemoteStorage>(
    fs: *mut FspFileSystem,
    c: *mut c_void,
    _pattern: PWSTR,
    marker: PWSTR,
    buf: *mut c_void,
    len: u32,
    done: *mut u32,
) -> NTSTATUS {
    run(|| unsafe {
        let sh = shared::<S>(fs);
        let c = ctx(c);
        if !c.is_dir {
            return w::STATUS_NOT_A_DIRECTORY;
        }
        let dirbuf = c.dirbuf.as_ptr();
        let mut status = w::STATUS_SUCCESS;
        // `true` = this call must (re)build the listing (first call, or restart with no marker).
        if (sh.api.FspFileSystemAcquireDirectoryBuffer)(dirbuf, marker.is_null() as u8, &mut status)
            != 0
        {
            match sh
                .vol
                .node_id(c.handle)
                .and_then(|id| sh.vol.stat_id(id))
                .and_then(|d| sh.vol.list_handle(c.handle).map(|children| (d, children)))
            {
                Ok((dir, children)) => {
                    if let Some(parent_id) = dir.parent {
                        match sh.vol.stat_id(parent_id) {
                            Ok(parent) => {
                                fill_entry(sh, dirbuf, ".", &info_of(&dir), &mut status);
                                fill_entry(sh, dirbuf, "..", &info_of(&parent), &mut status);
                            }
                            Err(e) => status = st(&e),
                        }
                    }
                    if status >= 0 {
                        for n in &children {
                            if !fill_entry(sh, dirbuf, &n.name, &info_of(n), &mut status) {
                                break;
                            }
                        }
                    }
                }
                Err(e) => status = st(&e),
            }
            (sh.api.FspFileSystemReleaseDirectoryBuffer)(dirbuf);
        }
        if status < 0 {
            return status;
        }
        (sh.api.FspFileSystemReadDirectoryBuffer)(dirbuf, marker, buf, len, done);
        w::STATUS_SUCCESS
    })
}

pub(crate) fn interface<S: RemoteStorage>() -> FsInterface {
    let mut i = FsInterface::zeroed();
    i.GetVolumeInfo = Some(get_volume_info::<S>);
    i.GetSecurityByName = Some(get_security_by_name::<S>);
    i.Create = Some(create::<S>);
    i.Open = Some(open::<S>);
    i.Overwrite = Some(overwrite::<S>);
    i.Cleanup = Some(cleanup::<S>);
    i.Close = Some(close::<S>);
    i.Read = Some(read::<S>);
    i.Write = Some(write::<S>);
    i.Flush = Some(flush::<S>);
    i.GetFileInfo = Some(get_file_info::<S>);
    i.SetBasicInfo = Some(set_basic_info::<S>);
    i.SetFileSize = Some(set_file_size::<S>);
    i.CanDelete = Some(can_delete::<S>);
    i.Rename = Some(rename::<S>);
    i.GetSecurity = Some(get_security::<S>);
    i.ReadDirectory = Some(read_directory::<S>);
    i
}
