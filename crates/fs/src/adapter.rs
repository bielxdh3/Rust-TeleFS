//! WinFsp callbacks over a core `Volume`.
//!
//! Threading: WinFsp calls these on its dispatcher threads (their number bounds concurrency).
//! Core's async calls are driven with `Handle::block_on` on the calling dispatcher thread, so a
//! slow remote read only occupies that one thread; no lock of ours is held across a call into
//! core, and per-file state lives in the `FileCtx` of that open.
//! Every callback body runs under `catch_unwind`: a panic becomes `STATUS_INTERNAL_ERROR`
//! instead of unwinding into the driver.

use std::collections::HashMap;
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use telefs_core::catalog::{Node, NodeKind};
use telefs_core::error::CoreError;
use telefs_core::storage::RemoteStorage;
use telefs_core::volume::{Handle, Volume};
use winfsp_sys as w;
use winfsp_sys::{Api, DirInfoHeader, FileInfo, FsInterface, FspFileSystem, NTSTATUS, PWSTR};

use crate::append::{self, AppendLocks};
use crate::pending::{Gate, Pending};
use crate::probe::{Call, Probe, Reply};
use crate::{status, translate};

/// State shared by all callbacks of one mount (reachable through `FSP_FILE_SYSTEM.UserContext`).
pub(crate) struct Shared<S: RemoteStorage> {
    pub vol: Volume<S>,
    pub rt: tokio::runtime::Handle,
    pub api: Api,
    pub sd: Vec<u8>,
    pub created_filetime: u64,
    /// The drive size Windows is told; it can change while mounted.
    pub capacity: AtomicU64,
    pub label: Vec<u16>,
    /// Number of live `FileCtx` (opens not yet closed); unmount waits for it to reach zero.
    pub open_count: AtomicUsize,
    /// Whole directory listings built so far: the cost that grows with the folder.
    pub listings: AtomicU64,
    /// Owns callback contexts until Close or dispatcher shutdown.
    pub contexts: ContextRegistry,
    /// Makes write-to-end-of-file atomic per file.
    pub append_locks: AppendLocks,
    /// Set when the mount starts to stop: reads waiting on remote data give up at once.
    pub reads_stop: tokio::sync::watch::Sender<bool>,
    /// Set by test hosts only.
    pub probe: Option<Probe>,
    /// Closed before the file system is deleted: answers sent later go nowhere.
    pub gate: Arc<Gate>,
}

pub(crate) struct FileCtx {
    handle: Handle,
    is_dir: bool,
    /// This handle created the file as read-only. As on NTFS, the attribute is checked when a
    /// file is opened, so its creator still writes the content (a copy of a read-only file).
    made_read_only: bool,
    /// This handle created the file: only such a writer can declare a direct copy.
    created: bool,
    /// The copy through this handle goes straight to the remote, and its calls may be held.
    direct: AtomicBool,
    dirbuf: AtomicPtr<c_void>,
}

impl FileCtx {
    fn is_dir(&self) -> bool {
        self.is_dir
    }
}

#[derive(Default)]
pub(crate) struct ContextRegistry(Mutex<HashMap<usize, Box<FileCtx>>>);

impl ContextRegistry {
    pub(crate) fn insert(&self, context: FileCtx) -> *mut c_void {
        let mut context = Box::new(context);
        let ptr = (&mut *context as *mut FileCtx).cast();
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(ptr as usize, context);
        ptr
    }

    pub(crate) fn take(&self, ptr: *mut c_void) -> Option<Box<FileCtx>> {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&(ptr as usize))
    }

    pub(crate) fn drain_with(&self, mut release: impl FnMut(Box<FileCtx>)) -> usize {
        let contexts = std::mem::take(&mut *self.0.lock().unwrap_or_else(|p| p.into_inner()));
        let count = contexts.len();
        for context in contexts.into_values() {
            release(context);
        }
        count
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).len()
    }
}

pub(crate) fn release_ctx<S: RemoteStorage>(
    vol: &Volume<S>,
    open_count: &AtomicUsize,
    context: Box<FileCtx>,
    delete_directory_buffer: impl FnOnce(&mut *mut c_void),
) {
    let _ = vol.close(context.handle);
    drop_ctx(open_count, context, delete_directory_buffer);
}

/// [`release_ctx`] for a handle the application never closed: the drive is being unmounted.
pub(crate) fn abandon_ctx<S: RemoteStorage>(
    vol: &Volume<S>,
    open_count: &AtomicUsize,
    context: Box<FileCtx>,
    delete_directory_buffer: impl FnOnce(&mut *mut c_void),
) {
    let _ = vol.abandon(context.handle);
    drop_ctx(open_count, context, delete_directory_buffer);
}

fn drop_ctx(
    open_count: &AtomicUsize,
    context: Box<FileCtx>,
    delete_directory_buffer: impl FnOnce(&mut *mut c_void),
) {
    let mut dirbuf = context.dirbuf.load(Ordering::Acquire);
    delete_directory_buffer(&mut dirbuf);
    drop(context);
    open_count.fetch_sub(1, Ordering::AcqRel);
}

// ---- helpers -----------------------------------------------------------------------------------

fn run(f: impl FnOnce() -> NTSTATUS) -> NTSTATUS {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(w::STATUS_INTERNAL_ERROR)
}

fn st(e: &CoreError) -> NTSTATUS {
    logged(e, status::status_of(e.kind()))
}

fn st_on_open_file(e: &CoreError) -> NTSTATUS {
    logged(e, status::status_of_open_file(e.kind()))
}

fn st_direct(e: &CoreError) -> NTSTATUS {
    logged(e, status::status_of_direct(e.kind()))
}

fn st_for_create(e: &CoreError) -> NTSTATUS {
    logged(e, status::status_of_for_create(e.kind()))
}

fn logged(e: &CoreError, status: NTSTATUS) -> NTSTATUS {
    if status::is_fault(e.kind()) {
        let status_hex = format_args!("{status:#010x}");
        tracing::warn!(reason = %e, status = %status_hex, "returning an error to Windows");
    }
    status
}

const DELETE: u32 = 0x0001_0000;

/// Access that changes a file's bytes. DELETE is not in it: as on NTFS, a read-only file opens
/// for delete and rename, which is how Explorer deletes it without asking for an administrator.
fn requests_write_access(access: u32) -> bool {
    const FILE_WRITE_DATA: u32 = 0x0000_0002;
    const FILE_APPEND_DATA: u32 = 0x0000_0004;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const GENERIC_ALL: u32 = 0x1000_0000;
    access & (FILE_WRITE_DATA | FILE_APPEND_DATA | GENERIC_WRITE | GENERIC_ALL) != 0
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

fn attributes_of<S: RemoteStorage>(vol: &Volume<S>, n: &Node) -> u32 {
    let attributes = translate::attributes(n.kind, n.readonly);
    let remote = n.kind == NodeKind::File && n.readonly;
    if remote && vol.is_remote_view(n).unwrap_or(false) {
        translate::remote_view(attributes)
    } else {
        attributes
    }
}

fn info_of<S: RemoteStorage>(vol: &Volume<S>, n: &Node) -> FileInfo {
    let t = translate::ms_to_filetime;
    let dir = n.kind == NodeKind::Dir;
    FileInfo {
        FileAttributes: attributes_of(vol, n),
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
    insert_ctx(sh, handle, is_dir, false, false)
}

fn insert_ctx<S: RemoteStorage>(
    sh: &Shared<S>,
    handle: Handle,
    is_dir: bool,
    made_read_only: bool,
    created: bool,
) -> *mut c_void {
    sh.open_count.fetch_add(1, Ordering::AcqRel);
    sh.contexts.insert(FileCtx {
        handle,
        is_dir,
        made_read_only,
        created,
        direct: AtomicBool::new(false),
        dirbuf: AtomicPtr::new(std::ptr::null_mut()),
    })
}

/// Pairs a freshly opened handle with its metadata, for the callbacks that open a file and then
/// need its node. When the metadata cannot be read the handle is closed here: nothing else knows
/// about it yet, so it would otherwise stay open in core with no WinFsp context to release it.
fn open_with_node(
    opened: Result<Handle, CoreError>,
    mut stat: impl FnMut(Handle) -> Result<Node, CoreError>,
    mut close: impl FnMut(Handle),
) -> Result<(Handle, Node), CoreError> {
    let handle = opened?;
    match stat(handle) {
        Ok(node) => Ok((handle, node)),
        Err(error) => {
            close(handle);
            Err(error)
        }
    }
}

/// Waits for a callback's remote work, unless the mount has started to stop. A read blocked on a
/// remote that never answers would otherwise keep its dispatcher thread, and `StopDispatcher`
/// waits for that thread: the stop could then only finish after a cancel that comes too late.
async fn until_stopped<T>(
    stop: &tokio::sync::watch::Sender<bool>,
    work: impl std::future::Future<Output = Result<T, CoreError>>,
) -> Result<T, CoreError> {
    let mut stopping = stop.subscribe();
    tokio::select! {
        out = work => out,
        _ = stopping.wait_for(|stopped| *stopped) => Err(CoreError::Cancelled),
    }
}

fn current_info<S: RemoteStorage>(sh: &Shared<S>, c: &FileCtx) -> Result<FileInfo, CoreError> {
    let node = if c.is_dir {
        sh.vol.stat_id(sh.vol.node_id(c.handle)?)?
    } else {
        sh.vol.fstat(c.handle)?
    };
    Ok(info_of(&sh.vol, &node))
}

fn deny_readonly_file<S: RemoteStorage>(sh: &Shared<S>, c: &FileCtx) -> Result<(), NTSTATUS> {
    if c.is_dir || c.made_read_only {
        return Ok(());
    }
    match sh.vol.fstat(c.handle) {
        Ok(node) if node.readonly => Err(w::STATUS_ACCESS_DENIED),
        Ok(_) => Ok(()),
        Err(e) => Err(st_on_open_file(&e)),
    }
}

/// Shows a callback to the test host's probe, if there is one.
fn probed<S: RemoteStorage>(
    sh: &Shared<S>,
    op: &'static str,
    c: *mut c_void,
    end: u64,
    detail: impl FnOnce() -> String,
) -> Reply {
    match &sh.probe {
        Some(probe) => (probe.0)(&Call {
            op,
            ctx: c as usize,
            detail: &detail(),
            end,
        }),
        None => Reply::Serve,
    }
}

/// Answers a write on a direct copy once `work` is done, without keeping this dispatcher thread:
/// `work` may wait for the remote for as long as the copy takes. Only read, write and list may be
/// answered later. On success the answer carries
/// `written` and the file as it then is.
///
/// Only inside the write callback for `fs`, which must return the status this returns.
fn answer_later<S: RemoteStorage>(
    fs: *mut FspFileSystem,
    sh: &Shared<S>,
    handle: Handle,
    written: u32,
    work: impl AsyncFnOnce(&Volume<S>) -> Result<(), CoreError> + Send + 'static,
) -> NTSTATUS {
    let Some(mut pending) = Pending::capture(&sh.api, &sh.gate, fs) else {
        return w::STATUS_INTERNAL_ERROR;
    };
    let (vol, rt) = (sh.vol.clone(), sh.rt.clone());
    // one blocking-pool thread for each held call
    sh.rt.spawn_blocking(move || {
        let done = rt.block_on(async { work(&vol).await.and_then(|()| vol.fstat(handle)) });
        match done {
            Ok(node) => {
                pending.carry(written, info_of(&vol, &node));
                pending.send(w::STATUS_SUCCESS);
            }
            Err(e) => pending.send(st_direct(&e)),
        }
    });
    w::STATUS_PENDING
}

/// `direct_finish` with the answer left to the caller. Nothing of ours cancels it: the token
/// would end the whole copy, and a drive going away says so itself.
async fn finish_direct<S: RemoteStorage>(vol: &Volume<S>, h: Handle) -> Result<(), CoreError> {
    vol.direct_finish(h, &Default::default()).await.map(drop)
}

// ---- callbacks ---------------------------------------------------------------------------------

unsafe extern "C" fn get_volume_info<S: RemoteStorage>(
    fs: *mut FspFileSystem,
    vi: *mut w::VolumeInfo,
) -> NTSTATUS {
    run(|| unsafe {
        let sh = shared::<S>(fs);
        let used = sh.vol.used_bytes().unwrap_or(0);
        ((*vi).TotalSize, (*vi).FreeSize) =
            translate::volume_space(sh.capacity.load(Ordering::Relaxed), used);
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
        let node = match sh.vol.drive_stat(&pwstr(name)) {
            Ok(n) => n,
            Err(e) => return st(&e),
        };
        if !attrs.is_null() {
            *attrs = attributes_of(&sh.vol, &node);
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
    attrs: u32,
    _sd: *mut c_void,
    alloc: u64,
    out_ctx: *mut *mut c_void,
    fi: *mut FileInfo,
) -> NTSTATUS {
    run(|| unsafe {
        let sh = shared::<S>(fs);
        let path = pwstr(name);
        let seen = probed(sh, "create", std::ptr::null_mut(), 0, || {
            format!("{path} options={options:#x} attrs={attrs:#x} alloc={alloc}")
        });
        if let Reply::Fail(s) = seen {
            return s;
        }
        if let Err(e) = sh.vol.admit_arrival() {
            return st_for_create(&e);
        }
        if translate::want(options) == translate::Want::Dir {
            match sh.vol.mkdir(&path) {
                Ok(n) => match sh.vol.open_dir(&path) {
                    Ok(h) => {
                        *fi = info_of(&sh.vol, &n);
                        *out_ctx = new_ctx(sh, h, true);
                        w::STATUS_SUCCESS
                    }
                    Err(e) => {
                        let _ = sh.vol.delete(&path);
                        st(&e)
                    }
                },
                Err(e) => st_for_create(&e),
            }
        } else {
            let made = open_with_node(
                sh.vol.create(&path),
                |h| sh.vol.fstat(h),
                |h| {
                    let _ = sh.vol.close(h);
                },
            );
            match made {
                Ok((h, _)) => {
                    if attrs & translate::FILE_ATTRIBUTE_READONLY != 0
                        && let Err(e) = sh.vol.set_readonly(h, true)
                    {
                        let _ = sh.vol.close(h);
                        let _ = sh.vol.delete(&path);
                        return st(&e);
                    }
                    let n = match sh.vol.fstat(h) {
                        Ok(n) => n,
                        Err(e) => {
                            let _ = sh.vol.close(h);
                            return st(&e);
                        }
                    };
                    *fi = info_of(&sh.vol, &n);
                    let read_only = attrs & translate::FILE_ATTRIBUTE_READONLY != 0;
                    *out_ctx = insert_ctx(sh, h, false, read_only, true);
                    w::STATUS_SUCCESS
                }
                Err(e) => st_for_create(&e),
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
        let seen = probed(sh, "open", std::ptr::null_mut(), 0, || {
            format!("{path} access={access:#x}")
        });
        if let Reply::Fail(s) = seen {
            return s;
        }
        let node = match sh.vol.drive_stat(&path) {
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
            *fi = info_of(&sh.vol, &node);
            *out_ctx = new_ctx(sh, h, true);
            return w::STATUS_SUCCESS;
        }
        if want == translate::Want::Dir {
            return w::STATUS_NOT_A_DIRECTORY;
        }
        // a remote view is read-only because the app keeps it so: it cannot be deleted either
        let protected_delete = access & DELETE != 0 && sh.vol.is_remote_view(&node).unwrap_or(true);
        if node.readonly && (requests_write_access(access) || protected_delete) {
            return w::STATUS_ACCESS_DENIED;
        }
        match open_with_node(
            sh.vol.open_file(&path),
            |h| sh.vol.fstat(h),
            |h| {
                let _ = sh.vol.close(h);
            },
        ) {
            Ok((h, n)) => {
                *fi = info_of(&sh.vol, &n);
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
    alloc: u64,
    fi: *mut FileInfo,
) -> NTSTATUS {
    run(|| unsafe {
        let sh = shared::<S>(fs);
        let seen = probed(sh, "overwrite", c, 0, || format!("alloc={alloc}"));
        if let Reply::Fail(s) = seen {
            return s;
        }
        let c = ctx(c);
        if c.is_dir() {
            return w::STATUS_FILE_IS_A_DIRECTORY;
        }
        if let Err(s) = deny_readonly_file(sh, c) {
            return s;
        }
        if let Err(e) = sh.vol.admit_arrival() {
            return st_for_create(&e);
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
        // cleanup has no status to fail with: the probe only watches
        let _ = probed(sh, "cleanup", c, 0, || format!("flags={flags:#x}"));
        let c = ctx(c);
        if flags & w::CLEANUP_DELETE != 0 && !name.is_null() {
            let path = pwstr(name);
            let deleted = match sh.vol.stat(&path) {
                Ok(node) if !node.readonly => sh.vol.delete(&path),
                Ok(_) => Ok(()),
                Err(e) => Err(e),
            };
            if let Err(e) = deleted {
                // the kind only: an error's text may carry file names
                tracing::warn!(kind = ?e.kind(), "could not delete");
            }
        } else if !c.is_dir() {
            // Make staged data durable and queue it for upload as soon as the last user handle closes.
            let _ = sh.vol.settle_writes(c.handle);
        }
        w::STATUS_SUCCESS
    });
}

unsafe extern "C" fn close<S: RemoteStorage>(fs: *mut FspFileSystem, c: *mut c_void) {
    let _ = run(|| unsafe {
        let sh = shared::<S>(fs);
        let _ = probed(sh, "close", c, 0, String::new);
        if let Some(context) = sh.contexts.take(c) {
            release_ctx(&sh.vol, &sh.open_count, context, |db| {
                (sh.api.FspFileSystemDeleteDirectoryBuffer)(db)
            });
        }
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
        if c.is_dir() {
            return w::STATUS_INVALID_DEVICE_REQUEST;
        }
        let read = until_stopped(&sh.reads_stop, sh.vol.read(c.handle, offset, len as usize));
        match sh.rt.block_on(read) {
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
        // an append arrives as offset u64::MAX
        let end = offset.saturating_add(u64::from(len));
        let seen = probed(sh, "write", c, end, || {
            format!("off={offset} len={len} to_end={to_end} constrained={constrained}")
        });
        let later = match seen {
            Reply::Serve => None,
            Reply::Fail(s) => return s,
            Reply::Defer(later) => Some(later),
        };
        let c = ctx(c);
        *done = 0;
        if c.is_dir() {
            return w::STATUS_INVALID_DEVICE_REQUEST;
        }
        if let Err(s) = deny_readonly_file(sh, c) {
            return s;
        }
        let data = std::slice::from_raw_parts(buf.cast::<u8>(), len as usize);
        if c.direct.load(Ordering::Acquire) {
            let size = match sh.vol.fstat(c.handle) {
                Ok(n) => n.size,
                Err(e) => return st_on_open_file(&e),
            };
            let window =
                translate::write_window(offset, data.len(), size, to_end != 0, constrained != 0);
            // nothing to write (paging I/O past the end): answered below, as any other
            if let Some((at, n)) = window.filter(|&(_, n)| n > 0) {
                // WinFsp's buffer is only ours until the request is answered
                let data = data[..n].to_vec();
                let h = c.handle;
                return answer_later(
                    fs,
                    sh,
                    h,
                    n as u32,
                    async move |vol: &Volume<S>| -> Result<(), CoreError> {
                        vol.write_cancellable(h, at, &data, &Default::default())
                            .await?;
                        finish_direct(vol, h).await
                    },
                );
            }
        }
        let req = append::WriteReq {
            offset,
            to_end: to_end != 0,
            constrained: constrained != 0,
        };
        match append::write(&sh.vol, &sh.rt, &sh.append_locks, c.handle, data, req) {
            Ok(n) => *done = n as u32,
            Err(e) => return st_on_open_file(&e),
        }
        match current_info(sh, c) {
            Ok(i) => {
                *fi = i;
                if let Some(later) = later
                    && let Some(mut pending) = Pending::capture(&sh.api, &sh.gate, fs)
                {
                    pending.carry(*done, i);
                    later(pending);
                    return w::STATUS_PENDING;
                }
                w::STATUS_SUCCESS
            }
            Err(e) => st_on_open_file(&e),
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
        if let Reply::Fail(s) = probed(sh, "flush", c, 0, String::new) {
            return s;
        }
        let c = ctx(c);
        // A complete direct copy is held here too. WinFsp only lets read, write and list answer
        // later, so this one waits on its thread: the held last write has done the waiting.
        if c.direct.load(Ordering::Acquire)
            && let Err(e) = sh.rt.block_on(finish_direct(&sh.vol, c.handle))
        {
            return st_direct(&e);
        }
        if !c.is_dir()
            && let Err(e) = sh.vol.flush(c.handle)
        {
            return st_on_open_file(&e);
        }
        match current_info(sh, c) {
            Ok(i) => {
                *fi = i;
                w::STATUS_SUCCESS
            }
            Err(e) => st_on_open_file(&e),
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

/// Set Win32 basic metadata. WinFsp passes zero for fields that should remain unchanged.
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
        let seen = probed(sh, "basicinfo", c, 0, || {
            format!(
                "attrs={attrs:#x} created={} accessed={} written={}",
                ct != 0,
                at != 0,
                wt != 0
            )
        });
        if let Reply::Fail(s) = seen {
            return s;
        }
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
        let seen = probed(sh, "setsize", c, 0, || {
            format!("size={new_size} allocation={set_allocation}")
        });
        if let Reply::Fail(s) = seen {
            return s;
        }
        let c = ctx(c);
        if c.is_dir() {
            return w::STATUS_INVALID_DEVICE_REQUEST;
        }
        if let Err(s) = deny_readonly_file(sh, c) {
            return s;
        }
        let target = if set_allocation != 0 {
            match sh.vol.fstat(c.handle) {
                Ok(n) => translate::allocation_truncates(new_size, n.size),
                Err(e) => return st_on_open_file(&e),
            }
        } else {
            Some(new_size)
        };
        // The writer of a new file saying how long it will be, before writing it.
        if c.created
            && set_allocation == 0
            && new_size > 0
            && !c.direct.load(Ordering::Acquire)
            && matches!(sh.vol.fstat(c.handle), Ok(n) if n.size == 0)
        {
            match sh.vol.direct_begin(c.handle, new_size) {
                Ok(direct) => c.direct.store(direct, Ordering::Release),
                Err(e) => return st_on_open_file(&e),
            }
        }
        if let Some(t) = target
            && let Err(e) = sh.rt.block_on(sh.vol.truncate(c.handle, t))
        {
            return st_on_open_file(&e);
        }
        // After any size change, as the engine asks; it waits only for a copy that is complete.
        if target.is_some()
            && c.direct.load(Ordering::Acquire)
            && let Err(e) = sh.rt.block_on(finish_direct(&sh.vol, c.handle))
        {
            return st_direct(&e);
        }
        match current_info(sh, c) {
            Ok(i) => {
                *fi = i;
                w::STATUS_SUCCESS
            }
            Err(e) => st_on_open_file(&e),
        }
    })
}

unsafe extern "C" fn can_delete<S: RemoteStorage>(
    fs: *mut FspFileSystem,
    c: *mut c_void,
    name: PWSTR,
) -> NTSTATUS {
    run(|| unsafe {
        let sh = shared::<S>(fs);
        let path = pwstr(name);
        if let Reply::Fail(s) = probed(sh, "candelete", c, 0, || path.clone()) {
            return s;
        }
        let node = match sh.vol.stat(&path) {
            Ok(n) => n,
            Err(e) => return st(&e),
        };
        if node.parent.is_none() {
            return w::STATUS_ACCESS_DENIED; // the root
        }
        if node.readonly {
            return w::STATUS_ACCESS_DENIED;
        }
        // `cleanup` cannot report a failure: a delete that would fail is refused here
        if let Err(e) = sh.vol.require_writable() {
            return st(&e);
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
    c: *mut c_void,
    from: PWSTR,
    to: PWSTR,
    replace: u8,
) -> NTSTATUS {
    run(|| unsafe {
        let sh = shared::<S>(fs);
        let (from, to) = (pwstr(from), pwstr(to));
        let seen = probed(sh, "rename", c, 0, || format!("{from} -> {to}"));
        if let Reply::Fail(s) = seen {
            return s;
        }
        match sh.vol.rename(&from, &to, replace != 0) {
            Ok(_) => w::STATUS_SUCCESS,
            // Replacing a directory (or a directory by a file) is refused by Windows semantics.
            Err(CoreError::AlreadyExists) if replace != 0 => w::STATUS_ACCESS_DENIED,
            Err(e) => st_for_create(&e),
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
        if !c.is_dir() {
            return w::STATUS_NOT_A_DIRECTORY;
        }
        let dirbuf = c.dirbuf.as_ptr();
        let mut status = w::STATUS_SUCCESS;
        // `true` = this call must (re)build the listing (first call, or restart with no marker).
        if (sh.api.FspFileSystemAcquireDirectoryBuffer)(dirbuf, marker.is_null() as u8, &mut status)
            != 0
        {
            sh.listings.fetch_add(1, Ordering::Relaxed);
            match sh
                .vol
                .node_id(c.handle)
                .and_then(|id| sh.vol.stat_id(id))
                .and_then(|d| {
                    sh.vol
                        .drive_list_handle(c.handle)
                        .map(|children| (d, children))
                }) {
                Ok((dir, children)) => {
                    if let Some(parent_id) = dir.parent {
                        match sh.vol.stat_id(parent_id) {
                            Ok(parent) => {
                                fill_entry(sh, dirbuf, ".", &info_of(&sh.vol, &dir), &mut status);
                                fill_entry(
                                    sh,
                                    dirbuf,
                                    "..",
                                    &info_of(&sh.vol, &parent),
                                    &mut status,
                                );
                            }
                            Err(e) => status = st(&e),
                        }
                    }
                    if status >= 0 {
                        for n in &children {
                            if !fill_entry(sh, dirbuf, &n.name, &info_of(&sh.vol, n), &mut status) {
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

/// Answers a directory query that names one file. Without it WinFsp asks `read_directory` for the
/// whole folder each time, so every such lookup gets slower as the folder gets larger.
unsafe extern "C" fn get_dir_info_by_name<S: RemoteStorage>(
    fs: *mut FspFileSystem,
    c: *mut c_void,
    name: PWSTR,
    out: *mut DirInfoHeader,
) -> NTSTATUS {
    run(|| unsafe {
        let sh = shared::<S>(fs);
        let c = ctx(c);
        let node = match sh.vol.drive_lookup_handle(c.handle, &pwstr(name)) {
            Ok(n) => n,
            Err(e) => return st(&e),
        };
        // the stored name, which may differ in case from the one asked for
        let name16: Vec<u16> = node.name.encode_utf16().collect();
        // WinFsp's buffer holds names up to `MaxComponentLength`
        if name16.len() > 255 {
            return w::STATUS_INTERNAL_ERROR;
        }
        out.write_bytes(0, 1);
        (*out).Size = (size_of::<DirInfoHeader>() + name16.len() * 2) as u16;
        (*out).FileInfo = info_of(&sh.vol, &node);
        std::ptr::copy_nonoverlapping(name16.as_ptr(), out.add(1).cast::<u16>(), name16.len());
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
    i.GetDirInfoByName = Some(get_dir_info_by_name::<S>);
    i
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use telefs_core::storage::MemoryStorage;
    use telefs_core::volume::VolumeConfig;

    #[test]
    fn draining_contexts_closes_volume_handles_and_directory_buffers() {
        let root = tempfile::tempdir().unwrap();
        let volume = Volume::open(
            &root.path().join("vol"),
            Arc::new(MemoryStorage::new()),
            VolumeConfig::default(),
        )
        .unwrap();
        volume.mkdir("/open-dir").unwrap();
        let handle = volume.open_dir("/open-dir").unwrap();
        let open_count = AtomicUsize::new(1);
        let contexts = ContextRegistry::default();
        let directory_buffer = Box::into_raw(Box::new(7_u8)).cast::<c_void>();
        contexts.insert(FileCtx {
            handle,
            is_dir: true,
            made_read_only: false,
            created: false,
            direct: AtomicBool::new(false),
            dirbuf: AtomicPtr::new(directory_buffer),
        });
        let deleted_buffers = AtomicUsize::new(0);

        let drained = contexts.drain_with(|context| {
            release_ctx(&volume, &open_count, context, |buffer| unsafe {
                assert_eq!(*buffer, directory_buffer);
                drop(Box::from_raw((*buffer).cast::<u8>()));
                *buffer = std::ptr::null_mut();
                deleted_buffers.fetch_add(1, Ordering::SeqCst);
            });
        });

        assert_eq!(drained, 1);
        assert_eq!(contexts.len(), 0);
        assert!(volume.fstat(handle).is_err());
        assert_eq!(open_count.load(Ordering::SeqCst), 0);
        assert_eq!(deleted_buffers.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_forced_release_does_not_queue_a_file_still_being_written() {
        let root = tempfile::tempdir().unwrap();
        let volume = Volume::open(
            &root.path().join("vol"),
            Arc::new(MemoryStorage::new()),
            VolumeConfig::default(),
        )
        .unwrap();
        let handle = volume.create("/copy.bin").unwrap();
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(volume.write(handle, 0, b"partial"))
            .unwrap();
        let open_count = AtomicUsize::new(1);
        let context = Box::new(FileCtx {
            handle,
            is_dir: false,
            made_read_only: false,
            created: false,
            direct: AtomicBool::new(false),
            dirbuf: AtomicPtr::new(std::ptr::null_mut()),
        });

        abandon_ctx(&volume, &open_count, context, |_| {});

        assert_eq!(volume.unverified().unwrap().len(), 1);
        assert_eq!(open_count.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_handle_whose_metadata_cannot_be_read_is_closed_before_the_error_returns() {
        let root = tempfile::tempdir().unwrap();
        let volume = Volume::open(
            &root.path().join("vol"),
            Arc::new(MemoryStorage::new()),
            VolumeConfig::default(),
        )
        .unwrap();
        volume.mkdir("/dir").unwrap();
        let handle = volume.open_dir("/dir").unwrap();
        let closed = std::cell::RefCell::new(Vec::new());

        let failed = open_with_node(
            Ok(handle),
            |_| Err(CoreError::NotFound),
            |h| closed.borrow_mut().push(h),
        );

        assert!(matches!(failed, Err(CoreError::NotFound)));
        assert_eq!(
            *closed.borrow(),
            vec![handle],
            "the handle outlived the failed open"
        );
    }

    #[test]
    fn a_read_that_never_answers_gives_up_once_the_mount_stops() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let (stop, _) = tokio::sync::watch::channel(false);
        let trigger = stop.clone();
        let outcome = rt.block_on(async {
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                trigger.send_replace(true);
            });
            tokio::time::timeout(
                std::time::Duration::from_secs(5),
                until_stopped(&stop, std::future::pending::<Result<Vec<u8>, CoreError>>()),
            )
            .await
        });
        match outcome {
            Ok(result) => assert!(
                matches!(result, Err(CoreError::Cancelled)),
                "a stopped mount must cancel the read, got {result:?}"
            ),
            Err(_) => panic!("a read kept its callback after the mount started to stop"),
        }
    }

    #[test]
    fn a_read_that_finishes_before_the_stop_keeps_its_data() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let (stop, _) = tokio::sync::watch::channel(false);
        let data = rt.block_on(until_stopped(&stop, async {
            Ok::<Vec<u8>, CoreError>(vec![7, 8])
        }));
        assert_eq!(data.unwrap(), vec![7, 8]);
    }

    #[test]
    fn a_failed_open_has_no_handle_to_close_and_a_good_one_is_kept_open() {
        let root = tempfile::tempdir().unwrap();
        let volume = Volume::open(
            &root.path().join("vol"),
            Arc::new(MemoryStorage::new()),
            VolumeConfig::default(),
        )
        .unwrap();
        volume.mkdir("/dir").unwrap();
        let handle = volume.open_dir("/dir").unwrap();
        let closed = std::cell::Cell::new(0_u32);

        let none = open_with_node(
            Err(CoreError::NotFound),
            |h| volume.fstat(h),
            |_| closed.set(closed.get() + 1),
        );
        assert!(matches!(none, Err(CoreError::NotFound)));
        assert_eq!(closed.get(), 0);

        let (kept, node) = open_with_node(
            Ok(handle),
            |h| volume.fstat(h),
            |_| closed.set(closed.get() + 1),
        )
        .unwrap();
        assert_eq!(kept, handle);
        assert_eq!(node.kind, NodeKind::Dir);
        assert_eq!(closed.get(), 0);
        volume.close(handle).unwrap();
    }
}
