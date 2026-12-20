//! Spike: serve a tiny read-only in-memory filesystem through our own WinFsp FFI at a DIRECTORY
//! mount point. It never does I/O on its own volume; an external client (cmd, PowerShell,
//! Explorer) lists and reads it. 30 s watchdog; `quit` on stdin unmounts.

mod ffi;

use ffi::*;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::OnceLock;

const FILE_NAME: &str = "hello.txt";
const FILE_DATA: &[u8] = b"Hello from the Rust-TeleFS WinFsp spike!\r\n";

struct Global {
    api: Api,
    sd: Vec<u8>,
    now: u64,
}
static G: OnceLock<Global> = OnceLock::new();
fn g() -> &'static Global {
    G.get().expect("initialised before mount")
}

/// Per-open handle: node kind + WinFsp directory buffer (only used for the root).
struct Handle {
    is_dir: bool,
    dirbuf: *mut c_void,
}

fn lookup(name: &str) -> Option<bool> {
    // Some(true)=root dir, Some(false)=the file. Case-insensitive like NTFS.
    if name == "\\" {
        Some(true)
    } else if name.strip_prefix('\\').is_some_and(|n| n.eq_ignore_ascii_case(FILE_NAME)) {
        Some(false)
    } else {
        None
    }
}

fn info(is_dir: bool) -> FileInfo {
    let size = if is_dir { 0 } else { FILE_DATA.len() as u64 };
    FileInfo {
        FileAttributes: if is_dir { FILE_ATTRIBUTE_DIRECTORY } else { FILE_ATTRIBUTE_READONLY },
        AllocationSize: size.div_ceil(4096) * 4096,
        FileSize: size,
        CreationTime: g().now,
        LastAccessTime: g().now,
        LastWriteTime: g().now,
        ChangeTime: g().now,
        IndexNumber: if is_dir { 1 } else { 2 },
        ..Default::default()
    }
}

/// SAFETY: `p` must be a NUL-terminated UTF-16 string from WinFsp.
unsafe fn pwstr(p: PWSTR) -> String {
    let mut n = 0;
    while *p.add(n) != 0 {
        n += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
}

unsafe extern "C" fn get_volume_info(_: *mut FspFileSystem, vi: *mut VolumeInfo) -> NTSTATUS {
    let label: Vec<u16> = "TeleFS".encode_utf16().collect();
    (*vi).TotalSize = 1 << 20;
    (*vi).FreeSize = 0;
    (*vi).VolumeLabelLength = (label.len() * 2) as u16;
    std::ptr::copy_nonoverlapping(label.as_ptr(), (*vi).VolumeLabel.as_mut_ptr(), label.len());
    STATUS_SUCCESS
}

unsafe extern "C" fn get_security_by_name(
    _: *mut FspFileSystem, name: PWSTR, attrs: *mut u32, sd: *mut c_void, sd_len: *mut usize,
) -> NTSTATUS {
    let Some(is_dir) = lookup(&pwstr(name)) else { return STATUS_OBJECT_NAME_NOT_FOUND };
    if !attrs.is_null() {
        *attrs = info(is_dir).FileAttributes;
    }
    if !sd_len.is_null() {
        let need = g().sd.len();
        let have = *sd_len;
        *sd_len = need;
        if have < need {
            return STATUS_BUFFER_OVERFLOW;
        }
        if !sd.is_null() {
            std::ptr::copy_nonoverlapping(g().sd.as_ptr(), sd.cast::<u8>(), need);
        }
    }
    STATUS_SUCCESS
}

unsafe extern "C" fn open(
    _: *mut FspFileSystem, name: PWSTR, _opts: u32, _access: u32, ctx: *mut *mut c_void, fi: *mut FileInfo,
) -> NTSTATUS {
    let Some(is_dir) = lookup(&pwstr(name)) else { return STATUS_OBJECT_NAME_NOT_FOUND };
    *ctx = Box::into_raw(Box::new(Handle { is_dir, dirbuf: null_mut() })).cast();
    *fi = info(is_dir);
    STATUS_SUCCESS
}

/// Read-only volume: creating anything is refused. (x64 C ABI: ignoring the real arguments is harmless.)
unsafe extern "C" fn create_denied() -> NTSTATUS {
    STATUS_MEDIA_WRITE_PROTECTED
}

unsafe extern "C" fn close(_: *mut FspFileSystem, ctx: *mut c_void) {
    let mut h = Box::from_raw(ctx.cast::<Handle>());
    (g().api.FspFileSystemDeleteDirectoryBuffer)(&mut h.dirbuf);
}

unsafe extern "C" fn get_file_info(_: *mut FspFileSystem, ctx: *mut c_void, fi: *mut FileInfo) -> NTSTATUS {
    *fi = info((*ctx.cast::<Handle>()).is_dir);
    STATUS_SUCCESS
}

unsafe extern "C" fn read(
    _: *mut FspFileSystem, ctx: *mut c_void, buf: *mut c_void, offset: u64, len: u32, done: *mut u32,
) -> NTSTATUS {
    if (*ctx.cast::<Handle>()).is_dir {
        return STATUS_INVALID_DEVICE_REQUEST;
    }
    if offset >= FILE_DATA.len() as u64 {
        return STATUS_END_OF_FILE;
    }
    let n = (FILE_DATA.len() - offset as usize).min(len as usize);
    std::ptr::copy_nonoverlapping(FILE_DATA.as_ptr().add(offset as usize), buf.cast::<u8>(), n);
    *done = n as u32;
    STATUS_SUCCESS
}

unsafe extern "C" fn read_directory(
    _: *mut FspFileSystem, ctx: *mut c_void, _pattern: PWSTR, marker: PWSTR, buf: *mut c_void, len: u32,
    done: *mut u32,
) -> NTSTATUS {
    let h = &mut *ctx.cast::<Handle>();
    let api = &g().api;
    let mut status = STATUS_SUCCESS;
    // Acquire returns true when WE must (re)fill the buffer (first call / marker == null).
    if (api.FspFileSystemAcquireDirectoryBuffer)(&mut h.dirbuf, marker.is_null() as u8, &mut status) != 0 {
        // Variable-length record: header (104) + UTF-16 name. u64 storage keeps 8-byte alignment.
        let name: Vec<u16> = FILE_NAME.encode_utf16().collect();
        let total = std::mem::size_of::<DirInfoHeader>() + name.len() * 2;
        let mut rec = vec![0u64; total.div_ceil(8)];
        let hdr = rec.as_mut_ptr().cast::<DirInfoHeader>();
        (*hdr).Size = total as u16;
        (*hdr).FileInfo = info(false);
        let dst = rec.as_mut_ptr().cast::<u8>().add(std::mem::size_of::<DirInfoHeader>()).cast::<u16>();
        std::ptr::copy_nonoverlapping(name.as_ptr(), dst, name.len());
        (api.FspFileSystemFillDirectoryBuffer)(&mut h.dirbuf, hdr, &mut status);
        (api.FspFileSystemReleaseDirectoryBuffer)(&mut h.dirbuf);
    }
    if status < 0 {
        return status;
    }
    (api.FspFileSystemReadDirectoryBuffer)(&mut h.dirbuf, marker, buf, len, done);
    STATUS_SUCCESS
}

fn filetime_now() -> u64 {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    (s + 11_644_473_600) * 10_000_000
}

/// Read-only for everyone, full for SYSTEM/Administrators.
fn build_sd() -> Vec<u8> {
    let sddl = wide("O:BAG:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FRFX;;;WD)");
    let mut p: *mut c_void = null_mut();
    let mut len = 0u32;
    // SAFETY: valid SDDL string; on success WinFsp-agnostic LocalAlloc'd buffer of `len` bytes.
    unsafe {
        assert!(ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), 1, &mut p, &mut len) != 0);
        let v = std::slice::from_raw_parts(p.cast::<u8>(), len as usize).to_vec();
        LocalFree(p);
        v
    }
}

/// Hard limit on the spike's life: it unmounts and exits by then.
const WATCHDOG: std::time::Duration = std::time::Duration::from_secs(30);

fn hard_exit(code: u32) -> ! {
    // SAFETY: terminates this process; exit() could block behind the same stuck I/O.
    unsafe { TerminateProcess(GetCurrentProcess(), code) };
    std::process::abort()
}

/// Usage: `spike-winfsp --mount <directory>`; type `quit` (or close stdin) to unmount.
/// Rules (the file system process must never touch its own volume): no drive letters, no I/O on
/// the mount from this process, a 30 s watchdog, and a minimal IrpTimeout so the driver gives up
/// on a dead server.
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mount_dir = match args.iter().position(|a| a == "--mount").and_then(|i| args.get(i + 1)) {
        Some(m) => m.clone(),
        None => {
            eprintln!("usage: spike-winfsp --mount <directory>");
            std::process::exit(2);
        }
    };
    let m = mount_dir.trim_end_matches(['\\', '/']);
    if m == "*" || (m.len() == 2 && m.ends_with(':')) {
        eprintln!("refusing to mount on a drive letter: use a directory");
        std::process::exit(2);
    }
    let started = std::time::Instant::now();
    let api = match Api::load() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("WinFsp unavailable: {e}");
            std::process::exit(2);
        }
    };
    let _ = G.set(Global { api, sd: build_sd(), now: filetime_now() });
    let api = &g().api;

    // SAFETY: all-zero is a valid VolumeParams (plain integers/arrays).
    let mut vp: VolumeParams = unsafe { std::mem::zeroed() };
    vp.Version = std::mem::size_of::<VolumeParams>() as u16;
    vp.SectorSize = 512;
    vp.SectorsPerAllocationUnit = 1;
    vp.MaxComponentLength = 255;
    vp.VolumeCreationTime = g().now;
    vp.VolumeSerialNumber = 0x7e1e_f500;
    vp.FileInfoTimeout = 1000;
    vp.IrpTimeout = 60_000; // the minimum the driver accepts
    vp.Flags0 = VP_CASE_PRESERVED_NAMES | VP_UNICODE_ON_DISK | VP_PERSISTENT_ACLS | VP_READ_ONLY_VOLUME | VP_FLUSH_AND_PURGE_ON_CLEANUP | VP_UM_FILE_CONTEXT_IS_USER_CONTEXT2;
    for (i, c) in "TeleFS".encode_utf16().enumerate() {
        vp.FileSystemName[i] = c;
    }

    let mut iface: FsInterface = unsafe { std::mem::zeroed() };
    iface.GetVolumeInfo = Some(get_volume_info);
    iface.GetSecurityByName = Some(get_security_by_name);
    // FspFileSystemOpCreate (WinFsp fsop.c) rejects EVERY create/open IRP with INVALID_DEVICE_REQUEST unless Create(Ex), Open and Overwrite(Ex) are all non-NULL, even on a read-only volume.
    iface.Create = Some(create_denied);
    iface.Overwrite = Some(create_denied);
    iface.Open = Some(open);
    iface.Close = Some(close);
    iface.Read = Some(read);
    iface.GetFileInfo = Some(get_file_info);
    iface.ReadDirectory = Some(read_directory);

    let mut dev = wide("WinFsp.Disk");
    let mut fs: *mut FspFileSystem = null_mut();
    // SAFETY: vp/iface outlive the filesystem (iface is leaked on purpose: WinFsp keeps the pointer).
    let iface: &'static FsInterface = Box::leak(Box::new(iface));
    let st = unsafe { (api.FspFileSystemCreate)(dev.as_mut_ptr(), &vp, iface, &mut fs) };
    if st < 0 {
        eprintln!("FspFileSystemCreate -> {st:#010x}");
        std::process::exit(1);
    }
    let mut mp = wide(&mount_dir);
    let st = unsafe { (api.FspFileSystemSetMountPoint)(fs, mp.as_mut_ptr()) };
    if st < 0 {
        eprintln!("SetMountPoint -> {st:#010x}");
        unsafe { (api.FspFileSystemDelete)(fs) };
        std::process::exit(1);
    }
    let st = unsafe { (api.FspFileSystemStartDispatcher)(fs, 4) };
    if st < 0 {
        eprintln!("StartDispatcher -> {st:#010x}");
        unsafe { (api.FspFileSystemDelete)(fs) };
        std::process::exit(1);
    }
    println!("READY {mount_dir}");

    // Wait for `quit`/EOF on stdin or for the watchdog; an external client does the I/O.
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let mut line = String::new();
        loop {
            line.clear();
            match std::io::stdin().read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) if line.trim() == "quit" => break,
                Ok(_) => {}
            }
        }
        let _ = tx.send(());
    });
    let _ = rx.recv_timeout(WATCHDOG.saturating_sub(started.elapsed()));

    // Unmount on a helper thread; if it stalls, terminate instead of hanging.
    struct SendFs(*mut FspFileSystem);
    // SAFETY: only used by the unmount thread after the main thread stops touching it.
    unsafe impl Send for SendFs {}
    let fsp = SendFs(fs);
    let (dtx, drx) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let fsp = fsp;
        // SAFETY: stop first (waits for in-flight callbacks), then delete (removes the mount point).
        unsafe {
            (g().api.FspFileSystemStopDispatcher)(fsp.0);
            (g().api.FspFileSystemDelete)(fsp.0);
        }
        let _ = dtx.send(());
    });
    if drx.recv_timeout(std::time::Duration::from_secs(10)).is_ok() {
        println!("unmounted");
        hard_exit(0);
    }
    eprintln!("unmount did not finish: terminating");
    hard_exit(4);
}
