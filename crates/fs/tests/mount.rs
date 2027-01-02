//! Windows integration tests. The volume is served by a SEPARATE process (`telefs-fs-host`) at a
//! directory mount point under the target dir; these tests are pure clients and never serve or
//! mount anything themselves. The host has a 30 s watchdog and the parent kills it on timeout,
//! so a hung file system can never take a test process down with it. They skip (pass) when WinFsp
//! is absent. See `hygiene.rs` for the rules enforced on this file.
#![cfg(windows)]

use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::windows::fs::{FileTimesExt, MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant, UNIX_EPOCH};
use telefs_fs::host::parse_bye;
use telefs_fs::winfsp_available;
use windows_sys::Win32::Foundation::{FILETIME, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_BOTH_DIR_INFO, FileIdBothDirectoryRestartInfo, FindClose,
    FindFirstFileW, GetFileInformationByHandleEx, SetFileTime, WIN32_FIND_DATAW,
};
use windows_sys::Win32::UI::Shell::{FO_COPY, FO_DELETE, SHFILEOPSTRUCTW, SHFileOperationW};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Fx {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    root: PathBuf,
    _state: tempfile::TempDir,
}

/// Starts a host serving a fresh in-memory volume. `None` = WinFsp missing (skip).
fn host(part_size: u64, drain_ms: u64) -> Option<Fx> {
    host_with(part_size, drain_ms, None)
}

fn host_with(part_size: u64, drain_ms: u64, staging: Option<u64>) -> Option<Fx> {
    host_full(part_size, drain_ms, staging, false)
}

fn host_full(part_size: u64, drain_ms: u64, staging: Option<u64>, ram: bool) -> Option<Fx> {
    host_args(part_size, drain_ms, staging, ram, &[])
}

fn host_args(
    part_size: u64,
    drain_ms: u64,
    staging: Option<u64>,
    ram: bool,
    extra: &[&str],
) -> Option<Fx> {
    if !winfsp_available() {
        eprintln!("WinFsp not installed: skipping");
        return None;
    }
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    fs::create_dir_all(&base).unwrap();
    let state = tempfile::tempdir_in(&base).unwrap();
    let root = base.join(format!(
        "mnt-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir(&root); // the mount point must not exist; its parent does
    let mut child = Command::new(env!("CARGO_BIN_EXE_telefs-fs-host"))
        .args([
            "--mount",
            root.to_str().unwrap(),
            "--state",
            state.path().to_str().unwrap(),
        ])
        .args([
            "--part-size",
            &part_size.to_string(),
            "--drain-ms",
            &drain_ms.to_string(),
        ])
        .args(
            staging
                .map(|s| vec!["--staging".to_owned(), s.to_string()])
                .unwrap_or_default(),
        )
        .args(if ram {
            vec!["--memory-staging", "1"]
        } else {
            vec![]
        })
        .args(extra)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn telefs-fs-host");
    let stdin = child.stdin.take();
    let out = child.stdout.take().unwrap();
    let (tx, lines) = channel();
    std::thread::spawn(move || {
        for l in BufReader::new(out).lines().map_while(Result::ok) {
            if tx.send(l).is_err() {
                break;
            }
        }
    });
    let mut fx = Fx {
        child,
        stdin,
        lines,
        root,
        _state: state,
    };
    match fx.lines.recv_timeout(Duration::from_secs(20)) {
        Ok(l) if l == "READY" => Some(fx),
        other => {
            fx.kill();
            panic!("host did not become ready: {other:?}");
        }
    }
}

fn mount(part_size: u64) -> Option<Fx> {
    host(part_size, 10_000)
}

impl Fx {
    fn p(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    /// Path that bypasses Win32 name normalisation (reserved names, trailing dots).
    fn raw(&self, rel: &str) -> PathBuf {
        PathBuf::from(format!(r"\\?\{}\{}", self.root.display(), rel))
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end && self.child.try_wait().ok().flatten().is_none() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn send(&mut self, line: &str) {
        let s = self.stdin.as_mut().expect("stdin open");
        writeln!(s, "{line}").unwrap();
        s.flush().unwrap();
    }

    fn wait_line(&self, prefix: &str, secs: u64) -> String {
        let end = Instant::now() + Duration::from_secs(secs);
        loop {
            match self
                .lines
                .recv_timeout(end.saturating_duration_since(Instant::now()))
            {
                Ok(l) if l.starts_with(prefix) => return l,
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                    panic!("no {prefix:?} line from the host")
                }
            }
        }
    }

    /// Asks the host to unmount and exit. Returns its drain report; kills it on timeout.
    fn finish(&mut self) -> (bool, usize) {
        self.send("quit");
        self.stdin = None;
        let bye = self.wait_line("BYE", 25);
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end && self.child.try_wait().ok().flatten().is_none() {
            std::thread::sleep(Duration::from_millis(20));
        }
        if self.child.try_wait().ok().flatten().is_none() {
            self.kill();
        }
        parse_bye(&bye).expect("BYE line")
    }
}

impl Drop for Fx {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            self.stdin = None; // EOF = quit
            let end = Instant::now() + Duration::from_secs(15);
            while Instant::now() < end && self.child.try_wait().ok().flatten().is_none() {
                std::thread::sleep(Duration::from_millis(20));
            }
            if self.child.try_wait().ok().flatten().is_none() {
                self.kill();
            }
        }
    }
}

fn pattern(n: usize) -> Vec<u8> {
    (0..n)
        .map(|i| (i.wrapping_mul(31) ^ (i >> 7)) as u8)
        .collect()
}

macro_rules! fx {
    ($e:expr) => {
        match $e {
            Some(f) => f,
            None => return,
        }
    };
}

fn filetime(unix_ms: u64) -> FILETIME {
    let ticks = 116_444_736_000_000_000u64 + unix_ms * 10_000;
    FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    }
}

fn filetime_value(time: &FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

fn set_times(file: &fs::File, times: [u64; 3]) {
    let creation = filetime(times[0]);
    let access = filetime(times[1]);
    let write = filetime(times[2]);
    // SAFETY: `file` is open, and all three FILETIME inputs remain live for the call.
    assert_ne!(
        unsafe { SetFileTime(file.as_raw_handle(), &creation, &access, &write) },
        0,
        "SetFileTime"
    );
}

fn assert_times(metadata: &fs::Metadata, times: [u64; 3]) {
    assert_eq!(
        metadata.creation_time(),
        filetime_value(&filetime(times[0]))
    );
    assert_eq!(
        metadata.last_access_time(),
        filetime_value(&filetime(times[1]))
    );
    assert_eq!(
        metadata.last_write_time(),
        filetime_value(&filetime(times[2]))
    );
}

fn directory_names(file: &fs::File) -> Vec<String> {
    let mut buffer = vec![0u64; 8 * 1024];
    // SAFETY: the open directory handle is valid; the aligned buffer is writable for its length.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdBothDirectoryRestartInfo,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * std::mem::size_of::<u64>()) as u32,
        )
    };
    assert_ne!(
        ok, 0,
        "GetFileInformationByHandleEx(FileIdBothDirectoryRestartInfo)"
    );

    let base = buffer.as_ptr().cast::<u8>();
    let buffer_bytes = std::mem::size_of_val(buffer.as_slice());
    let name_offset = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
    let mut offset = 0;
    let mut names = Vec::new();
    loop {
        assert!(
            offset <= buffer_bytes.saturating_sub(std::mem::size_of::<FILE_ID_BOTH_DIR_INFO>()),
            "directory record header exceeds buffer"
        );
        // SAFETY: the record header fits in `buffer`, as checked above.
        let entry = unsafe { &*base.add(offset).cast::<FILE_ID_BOTH_DIR_INFO>() };
        let name_len = entry.FileNameLength as usize / std::mem::size_of::<u16>();
        assert!(
            name_len <= (buffer_bytes - offset - name_offset) / std::mem::size_of::<u16>(),
            "directory record name exceeds buffer"
        );
        // SAFETY: `FileNameLength` is bounded by the allocated buffer above.
        let name = unsafe { std::slice::from_raw_parts(entry.FileName.as_ptr(), name_len) };
        names.push(String::from_utf16_lossy(name));
        let next = entry.NextEntryOffset as usize;
        if next == 0 {
            break;
        }
        assert!(next >= name_offset + name_len * std::mem::size_of::<u16>());
        assert!(
            next <= buffer_bytes - offset,
            "next directory record exceeds buffer"
        );
        offset += next;
    }
    names
}

#[test]
fn create_write_read_overwrite_append() {
    let fx = fx!(mount(1 << 20));
    let f = fx.p("a.txt");
    fs::write(&f, b"hello").unwrap();
    assert_eq!(fs::read(&f).unwrap(), b"hello");
    assert_eq!(fs::metadata(&f).unwrap().len(), 5);

    fs::write(&f, b"HI").unwrap(); // overwrite truncates
    assert_eq!(fs::read(&f).unwrap(), b"HI");

    let mut h = OpenOptions::new().append(true).open(&f).unwrap(); // write-to-EOF
    h.write_all(b"-more").unwrap();
    h.write_all(b"-end").unwrap();
    drop(h);
    assert_eq!(fs::read(&f).unwrap(), b"HI-more-end");

    let mut h = OpenOptions::new().read(true).write(true).open(&f).unwrap();
    h.seek(SeekFrom::Start(3)).unwrap();
    h.write_all(b"MORE").unwrap();
    let mut s = String::new();
    h.seek(SeekFrom::Start(0)).unwrap();
    h.read_to_string(&mut s).unwrap();
    assert_eq!(s, "HI-MORE-end");

    assert!(
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&f)
            .is_err(),
        "create_new on existing"
    );
    assert!(fs::read(fx.p("missing")).is_err());
}

#[test]
fn rename_replace_and_case_only() {
    let fx = fx!(mount(1 << 20));
    fs::write(fx.p("one.txt"), b"1").unwrap();
    fs::write(fx.p("two.txt"), b"2").unwrap();
    fs::rename(fx.p("one.txt"), fx.p("three.txt")).unwrap();
    assert!(!fx.p("one.txt").exists());
    assert_eq!(fs::read(fx.p("three.txt")).unwrap(), b"1");

    fs::rename(fx.p("three.txt"), fx.p("THREE.txt")).unwrap(); // case-only
    let names: Vec<_> = fs::read_dir(&fx.root)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(names.contains(&"THREE.txt".to_string()), "{names:?}");
    assert!(!names.contains(&"three.txt".to_string()), "{names:?}");

    fs::rename(fx.p("THREE.txt"), fx.p("two.txt")).unwrap(); // replace
    assert_eq!(fs::read(fx.p("two.txt")).unwrap(), b"1");

    fs::create_dir(fx.p("d")).unwrap();
    fs::rename(fx.p("two.txt"), fx.p("d").join("moved.txt")).unwrap();
    fs::rename(fx.p("d"), fx.p("e")).unwrap();
    assert_eq!(fs::read(fx.p("e").join("moved.txt")).unwrap(), b"1");
    fs::create_dir(fx.p("f")).unwrap();
    assert!(
        fs::rename(fx.p("e"), fx.p("f")).is_err(),
        "replacing a directory is refused"
    );
}

#[test]
fn a_write_blocked_drive_refuses_a_delete_instead_of_reporting_success() {
    let mut fx = fx!(mount(1 << 20));
    let (file, dir) = (fx.p("kept.txt"), fx.p("kept-dir"));
    fs::write(&file, b"kept").unwrap();
    fs::create_dir(&dir).unwrap();
    fx.send("block");
    fx.wait_line("BLOCKED", 10);

    // ERROR_WRITE_PROTECT: what Explorer shows as a write-protected drive
    assert_eq!(fs::remove_file(&file).unwrap_err().raw_os_error(), Some(19));
    assert_eq!(fs::remove_dir(&dir).unwrap_err().raw_os_error(), Some(19));
    assert_eq!(fs::read(&file).unwrap(), b"kept");
    assert!(dir.is_dir());
    assert!(fx.finish().0);
}

#[test]
fn delete_files_and_directories() {
    let fx = fx!(mount(1 << 20));
    fs::create_dir_all(fx.p("dir").join("sub")).unwrap();
    fs::write(fx.p("dir").join("sub").join("x"), b"x").unwrap();
    assert!(
        fs::remove_dir(fx.p("dir")).is_err(),
        "non-empty dir must not be removed"
    );
    assert!(fs::remove_dir(fx.p("dir").join("sub")).is_err());
    fs::remove_file(fx.p("dir").join("sub").join("x")).unwrap();
    fs::remove_dir(fx.p("dir").join("sub")).unwrap();
    fs::remove_dir(fx.p("dir")).unwrap();
    assert!(!fx.p("dir").exists());

    fs::create_dir_all(fx.p("tree").join("a").join("b")).unwrap();
    fs::write(fx.p("tree").join("a").join("b").join("f"), b"f").unwrap();
    fs::remove_dir_all(fx.p("tree")).unwrap();
    assert!(!fx.p("tree").exists());

    fs::write(fx.p("busy"), b"data").unwrap();
    let h = fs::File::open(fx.p("busy")).unwrap();
    fs::remove_file(fx.p("busy")).unwrap();
    drop(h);
    assert!(!fx.p("busy").exists());
    assert!(fs::remove_file(fx.p("busy")).is_err());
}

#[test]
fn truncate_and_extend() {
    let fx = fx!(mount(1 << 20));
    let f = fx.p("t.bin");
    fs::write(&f, pattern(10_000)).unwrap();
    let h = OpenOptions::new().write(true).open(&f).unwrap();
    h.set_len(100).unwrap();
    assert_eq!(fs::metadata(&f).unwrap().len(), 100);
    h.set_len(5000).unwrap();
    drop(h);
    let d = fs::read(&f).unwrap();
    assert_eq!(d.len(), 5000);
    assert_eq!(&d[..100], &pattern(10_000)[..100]);
    assert!(d[100..].iter().all(|&b| b == 0), "extension is zero filled");
    fs::write(&f, b"").unwrap();
    assert_eq!(fs::metadata(&f).unwrap().len(), 0);
}

#[test]
fn invalid_and_reserved_names_are_rejected() {
    let fx = fx!(mount(1 << 20));
    for name in [
        "CON",
        "nul.txt",
        "COM1",
        "LPT9.log",
        "trailing.",
        "space ",
        "q?x",
        "a*b",
    ] {
        assert!(
            fs::write(fx.raw(name), b"x").is_err(),
            "{name} must be rejected"
        );
    }
    assert_eq!(
        fs::read_dir(&fx.root).unwrap().count(),
        0,
        "nothing was created"
    );
    fs::write(fx.p("normal.txt"), b"ok").unwrap();
    assert!(fs::write(fx.p(&"x".repeat(255)), b"1").is_ok());
    assert!(fs::write(fx.p(&"y".repeat(256)), b"1").is_err());
}

#[test]
fn large_file_across_parts() {
    let mut fx = fx!(mount(64 * 1024)); // tiny parts: 3 MiB is 48 parts
    let data = pattern(3 * 1024 * 1024 + 123);
    let f = fx.p("big.bin");
    {
        let mut h = fs::File::create(&f).unwrap();
        for c in data.chunks(100_000) {
            h.write_all(c).unwrap();
        }
    }
    assert_eq!(fs::read(&f).unwrap(), data);
    fx.send("uploads"); // every part goes to the (in-memory) remote
    let n: usize = fx
        .wait_line("UPLOADS", 20)
        .trim_start_matches("UPLOADS ")
        .parse()
        .unwrap();
    assert!(n > 0);
    let mut h = fs::File::open(&f).unwrap();
    h.seek(SeekFrom::Start(3 * 64 * 1024 - 7)).unwrap();
    let mut buf = vec![0u8; 20];
    h.read_exact(&mut buf).unwrap();
    assert_eq!(buf, data[3 * 64 * 1024 - 7..3 * 64 * 1024 + 13]);
    assert_eq!(fs::read(&f).unwrap(), data);
}

/// Windows' own copy (what Explorer uses) of a file far larger than the write queue: the data
/// streams out while it is copied in, the disk space stays near the queue size, and the copy
/// reads back intact. The source path is never known to the drive.
#[test]
fn copying_a_file_larger_than_the_write_queue_keeps_the_disk_use_bounded() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64};
    const QUEUE: u64 = 4 << 20;
    const SIZE: usize = 24 << 20;
    let mut fx = fx!(host_with(64 << 20, 10_000, Some(QUEUE)));
    let data = pattern(SIZE);
    let src_dir = tempfile::tempdir().unwrap();
    let src = src_dir.path().join("source.bin");
    fs::write(&src, &data).unwrap();

    let cache_dir = fx._state.path().join("vol").join("cache");
    let (stop, peak) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicU64::new(0)),
    );
    let watcher = {
        let (stop, peak, dir) = (stop.clone(), peak.clone(), cache_dir.clone());
        std::thread::spawn(move || {
            use telefs_core::cache::SparseFiles;
            while !stop.load(Ordering::Relaxed) {
                let used: u64 = fs::read_dir(&dir)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter_map(|e| fs::File::open(e.path()).ok())
                    .filter_map(|f| {
                        telefs_sparse::PlatformFiles
                            .allocated_size(&f)
                            .ok()
                            .flatten()
                    })
                    .sum();
                peak.fetch_max(used, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(10));
            }
        })
    };
    let dest = fx.p("copy.bin");
    fs::copy(&src, &dest).unwrap();
    assert_eq!(fs::metadata(&dest).unwrap().len(), SIZE as u64);
    stop.store(true, Ordering::Relaxed);
    watcher.join().unwrap();
    let peak = peak.load(Ordering::Relaxed);
    eprintln!("copy of {SIZE} bytes through the drive: cache directory peaked at {peak} bytes");
    assert!(
        peak < SIZE as u64 / 2,
        "the cache directory peaked at {peak} bytes for a {SIZE}-byte copy with a {QUEUE}-byte queue"
    );
    assert!(
        fs::read(&dest).unwrap() == data,
        "the copy differs from the source"
    );
    fx.send("uploads");
    let sent: usize = fx
        .wait_line("UPLOADS", 60)
        .trim_start_matches("UPLOADS ")
        .parse()
        .unwrap();
    assert!(sent > 0);
    assert!(
        fs::read(&dest).unwrap() == data,
        "and still does after the upload"
    );
}

#[test]
fn simultaneous_handles_and_threads() {
    let fx = fx!(mount(1 << 20));
    let f = fx.p("shared.bin");
    let mut w = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&f)
        .unwrap();
    let mut r = OpenOptions::new().read(true).open(&f).unwrap();
    w.write_all(b"abcdef").unwrap();
    w.flush().unwrap();
    let mut s = String::new();
    r.read_to_string(&mut s).unwrap();
    assert_eq!(s, "abcdef");

    let root = fx.root.clone();
    let hs: Vec<_> = (0..3)
        .map(|t| {
            let root = root.clone();
            std::thread::spawn(move || {
                for i in 0..4 {
                    let p = root.join(format!("t{t}_{i}.bin"));
                    let d = pattern(1000 + t * 100 + i);
                    fs::write(&p, &d).unwrap();
                    assert_eq!(fs::read(&p).unwrap(), d);
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    assert_eq!(fs::read_dir(&fx.root).unwrap().count(), 3 * 4 + 1);
}

#[test]
fn directory_listing_of_many_entries() {
    let fx = fx!(mount(1 << 20));
    fs::create_dir(fx.p("many")).unwrap();
    for i in 0..60 {
        fs::File::create(fx.p("many").join(format!("file_{i:04}.txt"))).unwrap();
    }
    let mut names: Vec<_> = fs::read_dir(fx.p("many"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names.len(), 60);
    assert_eq!(names[0], "file_0000.txt");
    assert_eq!(names[59], "file_0059.txt");
}

/// Explorer asks for files one at a time by name. Building the whole listing for each of those
/// makes deleting from a large folder slower the larger the folder is.
#[test]
fn a_lookup_by_name_does_not_list_the_whole_folder() {
    let mut fx = fx!(mount(1 << 20));
    fs::create_dir(fx.p("many")).unwrap();
    for i in 0..60 {
        fs::File::create(fx.p("many").join(format!("File_{i:04}.txt"))).unwrap();
    }
    fn built(fx: &mut Fx) -> u64 {
        fx.send("listings");
        let line = fx.wait_line("LISTINGS ", 10);
        line["LISTINGS ".len()..].parse().unwrap()
    }
    let before = built(&mut fx);
    for i in 0..20 {
        let asked = fx.p("many").join(format!("file_{i:04}.TXT"));
        assert_eq!(found_name(&asked), Some(format!("File_{i:04}.txt")));
    }
    assert_eq!(found_name(&fx.p("many").join("missing.txt")), None);
    assert_eq!(built(&mut fx), before);
    assert_eq!(fs::read_dir(fx.p("many")).unwrap().count(), 60);
    assert!(built(&mut fx) > before);
}

/// The name `FindFirstFileW` reports for exactly this path.
fn found_name(path: &std::path::Path) -> Option<String> {
    let path: Vec<u16> = path.to_str().unwrap().encode_utf16().chain([0]).collect();
    // SAFETY: NUL-terminated path, zeroed out-struct, the handle is closed right away.
    unsafe {
        let mut data: WIN32_FIND_DATAW = std::mem::zeroed();
        let handle = FindFirstFileW(path.as_ptr(), &mut data);
        if handle == INVALID_HANDLE_VALUE {
            return None;
        }
        FindClose(handle);
        let len = data.cFileName.iter().position(|&c| c == 0).unwrap();
        Some(String::from_utf16_lossy(&data.cFileName[..len]))
    }
}

#[test]
fn attributes_and_listing() {
    let fx = fx!(mount(1 << 20));
    fs::write(fx.p("f"), vec![1u8; 10_000]).unwrap();
    let out = Command::new("cmd")
        .args(["/c", &format!("dir /b {}\\*", fx.root.display())])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .any(|l| l.trim() == "f")
    );
    let m = fs::metadata(fx.p("f")).unwrap();
    assert!(m.is_file() && m.len() == 10_000);
    assert!(fs::metadata(&fx.root).unwrap().is_dir());
}

#[test]
fn basic_info_stores_and_reports_file_times() {
    let mut fx = fx!(mount(1 << 20));
    let path = fx.p("times.txt");
    fs::write(&path, b"timestamps").unwrap();
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    let created = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    let accessed = UNIX_EPOCH + Duration::from_secs(1_610_000_000);
    let modified = UNIX_EPOCH + Duration::from_secs(1_620_000_000);
    file.set_times(
        std::fs::FileTimes::new()
            .set_created(created)
            .set_accessed(accessed)
            .set_modified(modified),
    )
    .unwrap();

    let metadata = fs::metadata(&path).unwrap();
    assert_eq!(metadata.created().unwrap(), created);
    assert_eq!(metadata.accessed().unwrap(), accessed);
    assert_eq!(metadata.modified().unwrap(), modified);
    let listed = fs::read_dir(&fx.root)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .metadata()
        .unwrap();
    assert_eq!(listed.created().unwrap(), created);
    assert_eq!(listed.accessed().unwrap(), accessed);
    assert_eq!(listed.modified().unwrap(), modified);
    drop(file);
    assert!(fx.finish().0);
}

#[test]
fn set_basic_times_are_reported_by_file_info_and_directory_listing() {
    let fx = fx!(mount(1 << 20));
    let file_path = fx.p("times.txt");
    let dir_path = fx.p("times-dir");
    let file_times = [1_600_000_000_000, 1_650_000_000_000, 1_700_000_000_000];
    let dir_times = [1_610_000_000_000, 1_660_000_000_000, 1_710_000_000_000];

    fs::write(&file_path, b"times").unwrap();
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&file_path)
        .unwrap();
    set_times(&file, file_times);
    drop(file);

    fs::create_dir(&dir_path).unwrap();
    let dir = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(&dir_path)
        .unwrap();
    set_times(&dir, dir_times);
    drop(dir);

    let file_metadata = fs::metadata(&file_path).unwrap();
    assert!(!file_metadata.permissions().readonly());
    assert_times(&file_metadata, file_times);
    let dir_metadata = fs::metadata(&dir_path).unwrap();
    assert!(!dir_metadata.permissions().readonly());
    assert_times(&dir_metadata, dir_times);

    let entries: Vec<_> = fs::read_dir(&fx.root)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name(), entry.metadata().unwrap())
        })
        .collect();
    let file_info = entries
        .iter()
        .find(|(name, _)| name.to_string_lossy() == "times.txt")
        .unwrap();
    let dir_info = entries
        .iter()
        .find(|(name, _)| name.to_string_lossy() == "times-dir")
        .unwrap();
    assert_times(&file_info.1, file_times);
    assert_times(&dir_info.1, dir_times);
}

#[test]
#[allow(clippy::permissions_set_readonly_false)] // Windows clears FILE_ATTRIBUTE_READONLY here.
fn readonly_files_deny_mutations_until_the_attribute_is_cleared() {
    let mut fx = fx!(mount(1 << 20));
    let path = fx.p("readonly.txt");
    fs::write(&path, b"preserved").unwrap();
    let mut open_writer = OpenOptions::new().write(true).open(&path).unwrap();

    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&path, permissions).unwrap();

    assert!(fs::metadata(&path).unwrap().permissions().readonly());
    assert!(
        fs::read_dir(&fx.root)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .metadata()
            .unwrap()
            .permissions()
            .readonly()
    );

    let open_error = OpenOptions::new().write(true).open(&path).unwrap_err();
    assert_eq!(open_error.kind(), std::io::ErrorKind::PermissionDenied);
    assert_eq!(
        open_writer.write_all(b"bad").unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        open_writer.set_len(0).unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        fs::remove_file(&path).unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );

    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_readonly(false);
    fs::set_permissions(&path, permissions).unwrap();
    assert!(!fs::metadata(&path).unwrap().permissions().readonly());
    open_writer.write_all(b"changed").unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"changeded");
    open_writer.set_len(7).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"changed");
    drop(open_writer);
    let mut write_after_clear = OpenOptions::new().write(true).open(&path).unwrap();
    write_after_clear.write_all(b"ok").unwrap();
    write_after_clear.set_len(0).unwrap();
    drop(write_after_clear);
    fs::remove_file(&path).unwrap();
    assert!(fx.finish().0);
}

#[test]
fn open_directory_handle_survives_rename() {
    let fx = fx!(mount(1 << 20));
    let old = fx.p("before");
    let new = fx.p("after");
    fs::create_dir(&old).unwrap();
    fs::write(old.join("child.txt"), b"child").unwrap();
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(&old)
        .unwrap();

    fs::rename(&old, &new).unwrap();
    std::thread::sleep(Duration::from_millis(1_100)); // expire the driver's one-second FileInfo cache

    assert!(directory.metadata().unwrap().is_dir());
    assert!(
        directory_names(&directory)
            .iter()
            .any(|name| name == "child.txt")
    );
    assert_eq!(fs::read(new.join("child.txt")).unwrap(), b"child");
}

#[test]
fn cmd_client() {
    let fx = fx!(mount(1 << 20));
    let mp = fx.root.display().to_string();
    let c = Command::new("cmd")
        .args([
            "/c",
            &format!("echo from-cmd> {mp}\\c.txt && type {mp}\\c.txt && dir /b {mp}\\*"),
        ])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let t = String::from_utf8_lossy(&c.stdout).to_string();
    assert!(
        t.contains("from-cmd") && t.contains("c.txt"),
        "stdout={t} stderr={}",
        String::from_utf8_lossy(&c.stderr)
    );
    assert_eq!(
        fs::read_to_string(fx.p("c.txt")).unwrap().trim(),
        "from-cmd"
    );
}

const PS_EXE: &str = r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe";

/// Run a PowerShell script with a deadline. `None` = it did not finish (killed).
fn ps_run(script: &str, secs: u64) -> Option<std::process::Output> {
    let mut c = Command::new(PS_EXE)
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let end = Instant::now() + Duration::from_secs(secs);
    loop {
        if c.try_wait().ok()?.is_some() {
            return c.wait_with_output().ok();
        }
        if Instant::now() > end {
            let _ = c.kill();
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// PowerShell can be very slow to start on some machines. The host only lives 30 s, so the
/// PowerShell checks run only when it starts in a few seconds (probed BEFORE anything is mounted).
fn powershell_fast_enough() -> bool {
    static OK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OK.get_or_init(|| {
        let ok =
            ps_run("'ok'", 8).is_some_and(|o| String::from_utf8_lossy(&o.stdout).contains("ok"));
        if !ok {
            eprintln!("PowerShell starts too slowly here: PowerShell checks skipped");
        }
        ok
    })
}

#[test]
fn powershell_client() {
    if !powershell_fast_enough() {
        return;
    }
    let fx = fx!(mount(1 << 20));
    let mp = fx.root.display().to_string();
    let Some(ps) = ps_run(
        &format!(
            "Set-Content -LiteralPath '{mp}\\p.txt' -Value 'from-ps'; \
             Get-ChildItem -LiteralPath '{mp}' | ForEach-Object {{ $_.Name }}; \
             [IO.File]::ReadAllText('{mp}\\p.txt'); \
             Remove-Item -LiteralPath '{mp}\\p.txt'"
        ),
        20,
    ) else {
        eprintln!("PowerShell did not finish in 20 s: skipped");
        return;
    };
    let t = String::from_utf8_lossy(&ps.stdout).to_string();
    assert!(
        t.contains("from-ps") && t.contains("p.txt"),
        "stdout={t} stderr={}",
        String::from_utf8_lossy(&ps.stderr)
    );
    assert!(!fx.p("p.txt").exists());
}

#[test]
fn unmount_waits_for_open_handles() {
    let mut fx = fx!(host(1 << 20, 300));
    let h = fs::File::create(fx.p("held")).unwrap();
    // handle still open: the host waits out the 300 ms drain, reports it, and exits cleanly
    let (drained, left) = fx.finish();
    assert!(!drained);
    assert!(left >= 1);
    drop(h);
}

#[test]
fn directory_mount_point_is_removed_on_unmount() {
    let mut fx = fx!(mount(1 << 20));
    fs::write(fx.p("hello.txt"), b"in a directory mount").unwrap();
    assert_eq!(
        fs::read(fx.p("hello.txt")).unwrap(),
        b"in a directory mount"
    );
    let (drained, _) = fx.finish();
    assert!(drained);
    assert!(!fx.p("hello.txt").exists());
}

/// Regression: every open must get its own FileContext and exactly one Close. With the volume
/// flag UmFileContextIsUserContext2 unset, WinFsp treats the context as a shared file node, so
/// overlapping opens of one name crashed or hung (heap corruption at teardown in the spike).
#[test]
fn overlapping_opens_and_closes_of_the_same_file_and_directory() {
    let mut fx = fx!(mount(1 << 20));
    fs::create_dir(fx.p("d")).unwrap();
    fs::write(fx.p("d").join("shared.txt"), b"shared").unwrap();
    let (file, dir) = (fx.p("d").join("shared.txt"), fx.p("d"));
    let hs: Vec<_> = (0..3)
        .map(|t| {
            let (file, dir) = (file.clone(), dir.clone());
            std::thread::spawn(move || {
                for i in 0..8 {
                    let a = fs::File::open(&file).unwrap();
                    let b = fs::File::open(&file).unwrap();
                    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
                    let mut s = String::new();
                    (&b).read_to_string(&mut s).unwrap();
                    assert_eq!(s, "shared");
                    if (t + i) % 2 == 0 {
                        drop(a);
                        drop(b);
                    } else {
                        drop(b);
                        drop(a);
                    }
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    let (drained, left) = fx.finish();
    assert!(
        drained,
        "every open must have been closed exactly once (left {left})"
    );
}

/// Regression (review COR-02): concurrent appends from several handles must lose nothing.
#[test]
fn concurrent_appends_from_several_handles_lose_nothing() {
    let fx = fx!(mount(1 << 20));
    let f = fx.p("log.txt");
    fs::write(&f, b"").unwrap();
    const THREADS: usize = 4;
    const RECORDS: usize = 60;
    let hs: Vec<_> = (0..THREADS)
        .map(|t| {
            let f = f.clone();
            std::thread::spawn(move || {
                let mut h = OpenOptions::new().append(true).open(&f).unwrap();
                let mut rec = vec![b'A' + t as u8; 63];
                rec.push(b'\n');
                for _ in 0..RECORDS {
                    h.write_all(&rec).unwrap();
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    let data = fs::read(&f).unwrap();
    assert_eq!(data.len(), THREADS * RECORDS * 64, "appends were lost");
    let mut seen = [0usize; THREADS];
    for line in data.chunks(64) {
        assert_eq!(line[63], b'\n');
        assert!(line[..63].iter().all(|&b| b == line[0]), "torn record");
        seen[(line[0] - b'A') as usize] += 1;
    }
    assert_eq!(seen, [RECORDS; THREADS]);
}

/// Review COR-06 (documented limitation): SetSecurity is not implemented; trying to change
/// permissions must leave the file and the volume working.
#[test]
fn changing_permissions_does_not_break_the_volume() {
    let fx = fx!(mount(1 << 20));
    fs::write(fx.p("acl.txt"), b"x").unwrap();
    let out = Command::new("icacls")
        .arg(fx.p("acl.txt"))
        .args(["/grant", "Everyone:R"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    eprintln!("icacls exit status: {:?}", out.status);
    assert_eq!(fs::read(fx.p("acl.txt")).unwrap(), b"x");
}

/// Repeated start/stop of a host. Each cycle is a fresh process with its own 30 s watchdog.
#[test]
fn ten_host_cycles() {
    if !winfsp_available() {
        return;
    }
    for i in 0..10 {
        let mut fx = fx!(mount(1 << 20));
        let f = fx.p("cycle.txt");
        fs::write(&f, format!("cycle {i}")).unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), format!("cycle {i}"));
        let _ = fs::read_dir(&fx.root).unwrap().count();
        if i % 2 == 0 {
            let _ = Command::new("cmd")
                .args(["/c", &format!("dir {}", fx.root.display())])
                .stdin(Stdio::null())
                .output();
        }
        let (drained, left) = fx.finish();
        assert!(drained, "cycle {i}: {left} handles left");
        assert!(!f.exists(), "cycle {i}: mount point must be gone");
    }
}

/// Explorer copies with CopyFileEx: it sizes the destination up front, writes it, and when the
/// user cancels it deletes the partial copy. The partial file must not stay behind (it would be
/// uploaded at its full, mostly empty size).
#[test]
fn a_cancelled_copy_leaves_no_partial_file() {
    cancelled_copy(fx!(mount(1 << 20)));
}

fn a_large_pre_sized_copy_spills_open_parts(buffer: u64) {
    let upload_rate = (8u64 << 20).to_string();
    let mut fx = fx!(host_args(
        32 << 20,
        10_000,
        Some(buffer),
        true,
        &["--upload-rate", &upload_rate],
    ));
    let len = buffer + (64 << 20);
    let source = fx._state.path().join("large-source.iso");
    fs::File::create(&source).unwrap().set_len(len).unwrap();
    let target = fx.p("large-copy.iso");
    let (source_for_copy, target_for_copy) = (source.clone(), target.clone());
    let copy = std::thread::spawn(move || fs::copy(source_for_copy, target_for_copy));
    let deadline = Instant::now() + Duration::from_secs(60);
    let puts = loop {
        fx.send("puts");
        let count: u64 = fx
            .wait_line("PUTS", 5)
            .trim_start_matches("PUTS ")
            .parse()
            .unwrap();
        if count > 0 || copy.is_finished() {
            break count;
        }
        if Instant::now() >= deadline {
            fx.kill();
            let _ = copy.join();
            panic!("no part uploaded while the copy was open");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(puts > 0, "a full part must upload before close");
    assert!(
        !copy.is_finished(),
        "the remote write began only after the file had closed"
    );
    assert_eq!(copy.join().unwrap().unwrap(), len);
    assert_eq!(fs::metadata(&target).unwrap().len(), len);
    let mut tail = fs::File::open(&target).unwrap();
    tail.seek(SeekFrom::Start(len - 64 * 1024)).unwrap();
    let mut data = vec![0u8; 64 * 1024];
    tail.read_exact(&mut data).unwrap();
    assert!(data.iter().all(|&byte| byte == 0));
}

/// Explorer's mounted WRITE callbacks must spill completed parts as a pre-sized copy reaches RAM pressure.
#[test]
fn explorer_copy_spills_open_parts_with_one_gib_and_256_mib_buffers() {
    a_large_pre_sized_copy_spills_open_parts(1 << 30);
    a_large_pre_sized_copy_spills_open_parts(256 << 20);
}

/// Cancelling a copy larger than the RAM buffer over a slow network must not wait for a whole
/// part to upload, and must not send anything more afterwards.
#[test]
fn cancelling_a_copy_over_a_slow_upload_returns_soon_and_sends_nothing_more() {
    use std::sync::atomic::AtomicBool;
    use windows_sys::Win32::Storage::FileSystem::{
        CopyFileExW, LPPROGRESS_ROUTINE_CALLBACK_REASON,
    };
    static CANCEL: AtomicBool = AtomicBool::new(false);
    unsafe extern "system" fn cancel_when_asked(
        _total: i64,
        _transferred: i64,
        _stream_size: i64,
        _stream_transferred: i64,
        _stream: u32,
        _reason: LPPROGRESS_ROUTINE_CALLBACK_REASON,
        _src: windows_sys::Win32::Foundation::HANDLE,
        _dst: windows_sys::Win32::Foundation::HANDLE,
        _data: *const core::ffi::c_void,
    ) -> u32 {
        u32::from(CANCEL.load(Ordering::SeqCst))
    }
    // 128 MiB parts, a 256 MiB RAM buffer, uploads paced to 32 MiB/s.
    let mut fx = fx!(host_args(
        128 << 20,
        10_000,
        Some(256 << 20),
        true,
        &["--upload-rate", &(32u64 << 20).to_string()],
    ));
    let source = fx._state.path().join("big-source.bin");
    let file = fs::File::create(&source).unwrap();
    file.set_len(512 << 20).unwrap();
    drop(file);
    let wide = |p: &std::path::Path| {
        use std::os::windows::ffi::OsStrExt;
        p.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<u16>>()
    };
    let target = fx.p("copy.bin");
    let (src, dst) = (wide(&source), wide(&target));
    let copy = std::thread::spawn(move || {
        // SAFETY: both paths are NUL-terminated and outlive the call.
        let ok = unsafe {
            CopyFileExW(
                src.as_ptr(),
                dst.as_ptr(),
                Some(cancel_when_asked),
                std::ptr::null(),
                std::ptr::null_mut(),
                0,
            )
        };
        (ok, Instant::now())
    });
    // The RAM buffer fills and the first part starts uploading: the writer is now blocked.
    let puts = |fx: &mut Fx| -> u64 {
        fx.send("puts");
        fx.wait_line("PUTS", 10)
            .trim_start_matches("PUTS ")
            .parse()
            .unwrap()
    };
    let end = Instant::now() + Duration::from_secs(15);
    while puts(&mut fx) == 0 {
        assert!(Instant::now() < end, "the copy never reached the remote");
        std::thread::sleep(Duration::from_millis(50));
    }
    let asked = Instant::now();
    CANCEL.store(true, Ordering::SeqCst);
    let (ok, returned) = copy.join().unwrap();
    let latency = returned.duration_since(asked);
    eprintln!("cancel latency over a slow upload: {latency:?}");
    assert_eq!(ok, 0, "the copy must report the cancellation");
    assert!(
        latency < Duration::from_millis(2_500),
        "the cancel waited {latency:?} for a part to upload"
    );
    assert!(!target.exists(), "the cancelled copy left a partial file");
    let after_cancel = puts(&mut fx);
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(
        puts(&mut fx),
        after_cancel,
        "parts were sent after the cancel"
    );
}

/// The same with the RAM write buffer (the "save SSD" mode) smaller than the copy.
#[test]
fn a_cancelled_copy_leaves_no_partial_file_in_ram_mode() {
    cancelled_copy(fx!(host_full(1 << 20, 10_000, Some(8 << 20), true)));
}

fn cancelled_copy(fx: Fx) {
    use windows_sys::Win32::Storage::FileSystem::{
        CopyFileExW, LPPROGRESS_ROUTINE_CALLBACK_REASON,
    };
    unsafe extern "system" fn cancel_after_some(
        _total: i64,
        transferred: i64,
        _stream_size: i64,
        _stream_transferred: i64,
        _stream: u32,
        _reason: LPPROGRESS_ROUTINE_CALLBACK_REASON,
        _src: windows_sys::Win32::Foundation::HANDLE,
        _dst: windows_sys::Win32::Foundation::HANDLE,
        _data: *const core::ffi::c_void,
    ) -> u32 {
        const PROGRESS_CONTINUE: u32 = 0;
        const PROGRESS_CANCEL: u32 = 1;
        if transferred >= 4 << 20 {
            PROGRESS_CANCEL
        } else {
            PROGRESS_CONTINUE
        }
    }
    let source = fx._state.path().join("big-source.bin");
    let file = fs::File::create(&source).unwrap();
    file.set_len(64 << 20).unwrap();
    drop(file);
    let wide = |p: &std::path::Path| {
        use std::os::windows::ffi::OsStrExt;
        p.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<u16>>()
    };
    let target = fx.p("copy.bin");
    let (src, dst) = (wide(&source), wide(&target));
    // SAFETY: both paths are NUL-terminated and outlive the call; the routine ignores its data.
    let ok = unsafe {
        CopyFileExW(
            src.as_ptr(),
            dst.as_ptr(),
            Some(cancel_after_some),
            std::ptr::null(),
            std::ptr::null_mut(),
            0,
        )
    };
    assert_eq!(ok, 0, "the copy must report the cancellation");
    assert!(
        !target.exists(),
        "the cancelled copy left a {}-byte partial file",
        fs::metadata(&target).map_or(0, |m| m.len())
    );
}

/// "Cancel all" in the app while Windows copies into the drive: the copy ends as "the request
/// was aborted", never with another error such as an invalid handle, and leaves no file.
#[test]
fn cancel_all_in_the_app_ends_a_running_copy_cleanly() {
    let mut failures = Vec::new();
    // disk and RAM write buffer; early in the copy, and when every byte is already written
    for ram in [false, true] {
        for at in [4u64 << 20, 64 << 20] {
            let mut fx = fx!(host_full(1 << 20, 10_000, ram.then_some(8 << 20), ram));
            let (ok, error, left) = copy_cancelled_in_the_app(&mut fx, at);
            let aborted = ok || error == ERROR_REQUEST_ABORTED;
            if !aborted || left.is_some() {
                failures.push(format!(
                    "ram {ram}, at {at}: copy ok {ok}, Windows error {error}, left {left:?}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

const ERROR_REQUEST_ABORTED: u32 = 1235;

/// A drive in RAM mode that sends 4 MiB a second: a copy soon waits for room in the buffer.
fn slow_ram_drive() -> Option<Fx> {
    host_args(
        1 << 20,
        10_000,
        Some(8 << 20),
        true,
        &["--upload-rate", &(4u64 << 20).to_string()],
    )
}

fn cancel_all_once_sending(fx: &mut Fx) {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        fx.send("puts");
        if fx.wait_line("PUTS", 10) != "PUTS 0" {
            break;
        }
        assert!(Instant::now() < end, "the copy never reached the remote");
        std::thread::sleep(Duration::from_millis(50));
    }
    // by now the writer is waiting for the upload to free the buffer
    std::thread::sleep(Duration::from_millis(500));
    fx.send("cancel-all");
    let answer = fx.wait_line("CANCEL", 10);
    assert_ne!(answer, "CANCELLED 0", "nothing was cancelled");
}

fn files_under(path: &std::path::Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(path) else {
        return Vec::new();
    };
    entries
        .flatten()
        .flat_map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                files_under(&path)
            } else {
                vec![path]
            }
        })
        .collect()
}

/// The same while the copy waits for the upload, with Windows' two ways of copying: one file, and
/// Explorer's own engine over a folder.
#[test]
fn cancel_all_in_the_app_ends_a_copy_waiting_for_the_upload_cleanly() {
    let mut failures = Vec::new();

    let mut fx = fx!(slow_ram_drive());
    let source = fx._state.path().join("one.bin");
    fs::File::create(&source)
        .unwrap()
        .set_len(64 << 20)
        .unwrap();
    let target = fx.p("one.bin");
    let copy = std::thread::spawn({
        let (source, target) = (source.clone(), target.clone());
        move || fs::copy(source, target).map_err(|e| e.raw_os_error())
    });
    cancel_all_once_sending(&mut fx);
    let copied = copy.join().unwrap();
    if !matches!(copied, Ok(_) | Err(Some(1235))) || target.exists() {
        failures.push(format!(
            "one file: {copied:?}, left behind: {}",
            target.exists()
        ));
    }
    drop(fx);

    let mut fx = fx!(slow_ram_drive());
    let folder = fx._state.path().join("many");
    fs::create_dir(&folder).unwrap();
    for name in 0..6 {
        fs::File::create(folder.join(format!("{name}.bin")))
            .unwrap()
            .set_len(16 << 20)
            .unwrap();
    }
    let into = fx.root.clone();
    let copy = std::thread::spawn(move || shell_copy(&folder, &into));
    cancel_all_once_sending(&mut fx);
    let code = copy.join().unwrap();
    let left = files_under(&fx.p("many"));
    if !matches!(code, 0 | 1235) || !left.is_empty() {
        failures.push(format!("folder: shell error {code}, left behind: {left:?}"));
    }

    assert!(failures.is_empty(), "{failures:#?}");
}

/// Copies 64 MiB with CopyFileExW and presses "Cancel all" once `at` bytes went through. Returns
/// whether the copy reported success, its Windows error, and the size of a file left behind.
fn copy_cancelled_in_the_app(fx: &mut Fx, at: u64) -> (bool, u32, Option<u64>) {
    use std::sync::mpsc::Sender;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Storage::FileSystem::{
        CopyFileExW, LPPROGRESS_ROUTINE_CALLBACK_REASON,
    };
    struct Pause {
        at: u64,
        reached: Option<Sender<()>>,
        resume: Receiver<()>,
    }
    unsafe extern "system" fn pause_once(
        _total: i64,
        transferred: i64,
        _stream_size: i64,
        _stream_transferred: i64,
        _stream: u32,
        _reason: LPPROGRESS_ROUTINE_CALLBACK_REASON,
        _src: windows_sys::Win32::Foundation::HANDLE,
        _dst: windows_sys::Win32::Foundation::HANDLE,
        data: *const core::ffi::c_void,
    ) -> u32 {
        // SAFETY: `data` is the `Pause` of the CopyFileExW call below, used by its thread only.
        let pause = unsafe { &mut *data.cast_mut().cast::<Pause>() };
        if transferred as u64 >= pause.at
            && let Some(reached) = pause.reached.take()
        {
            let _ = reached.send(());
            let _ = pause.resume.recv_timeout(Duration::from_secs(10));
        }
        0 // PROGRESS_CONTINUE
    }
    let source = fx._state.path().join("app-cancel-source.bin");
    fs::File::create(&source)
        .unwrap()
        .set_len(64 << 20)
        .unwrap();
    let wide = |p: &std::path::Path| {
        use std::os::windows::ffi::OsStrExt;
        p.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<u16>>()
    };
    let target = fx.p("copy.bin");
    let (src, dst) = (wide(&source), wide(&target));
    let (reached_tx, reached) = channel();
    let (resume, resume_rx) = channel();
    let copy = std::thread::spawn(move || {
        let mut pause = Pause {
            at,
            reached: Some(reached_tx),
            resume: resume_rx,
        };
        // SAFETY: both paths are NUL-terminated and `pause` outlives the call.
        let ok = unsafe {
            CopyFileExW(
                src.as_ptr(),
                dst.as_ptr(),
                Some(pause_once),
                (&raw mut pause).cast_const().cast(),
                std::ptr::null_mut(),
                0,
            )
        };
        // SAFETY: reads the calling thread's last error.
        (ok != 0, unsafe { GetLastError() })
    });
    reached
        .recv_timeout(Duration::from_secs(20))
        .expect("the copy got under way");
    fx.send("cancel-all");
    assert_ne!(
        fx.wait_line("CANCEL", 10),
        "CANCELLED 0",
        "nothing was cancelled"
    );
    let _ = resume.send(());
    let (ok, error) = copy.join().unwrap();
    let left = fs::metadata(&target).ok().map(|m| m.len());
    (ok, error, left)
}

/// NTFS checks the read-only attribute when a file is opened, not on the handle that created it.
#[test]
fn a_file_created_read_only_takes_its_content_through_that_handle() {
    let mut fx = fx!(mount(1 << 20));
    let path = fx.p("sealed.txt");
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .attributes(1) // FILE_ATTRIBUTE_READONLY
        .open(&path)
        .unwrap();

    file.write_all(b"content").unwrap();
    file.set_len(4).unwrap();
    drop(file);

    assert_eq!(fs::read(&path).unwrap(), b"cont");
    assert!(fs::metadata(&path).unwrap().permissions().readonly());
    // Every later open is still refused.
    assert_eq!(
        OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert!(fx.finish().0);
}

/// The shell's own copy of a folder shaped like "3D Objects": a read-only folder, here also with
/// a desktop.ini and a read-only file. An "access denied" here is what makes Explorer ask for
/// administrator rights.
#[test]
fn the_shell_copies_a_read_only_folder_onto_the_drive() {
    let mut fx = fx!(mount(1 << 20));
    let source = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let folder = source.path().join("3D Objects");
    fs::create_dir_all(folder.join("models")).unwrap();
    fs::write(folder.join("models").join("part.bin"), pattern(1 << 16)).unwrap();
    fs::write(folder.join("sealed.txt"), b"sealed").unwrap();
    fs::write(folder.join("desktop.ini"), b"[.ShellClassInfo]\r\n").unwrap();
    for (name, flags) in [("sealed.txt", "+r"), ("desktop.ini", "+h +s"), ("", "+r")] {
        let status = Command::new("attrib")
            .args(flags.split(' '))
            .arg(folder.join(name).to_str().unwrap().trim_end_matches('\\'))
            .status()
            .unwrap();
        assert!(status.success());
    }

    let code = shell_copy(&folder, &fx.root);

    assert_eq!(code, 0, "SHFileOperationW failed with {code:#x}");
    let copied = fx.p("3D Objects");
    assert_eq!(fs::read(copied.join("sealed.txt")).unwrap(), b"sealed");
    assert_eq!(
        fs::read(copied.join("models").join("part.bin")).unwrap(),
        pattern(1 << 16)
    );
    assert!(fx.finish().0);
}

/// The folder as found on the PC that asked for permission: read-only itself, nothing else special.
#[test]
fn the_shell_copies_a_read_only_folder_of_ordinary_files() {
    let mut fx = fx!(mount(1 << 20));
    let source = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let folder = source.path().join("3D Objects");
    fs::create_dir_all(folder.join("nested")).unwrap();
    fs::write(folder.join("nested").join("part.bin"), pattern(1 << 16)).unwrap();
    fs::write(folder.join("tool.exe"), b"tool").unwrap();
    let status = Command::new("attrib")
        .arg("+r")
        .arg(&folder)
        .status()
        .unwrap();
    assert!(status.success());

    let code = shell_copy(&folder, &fx.root);

    assert_eq!(code, 0, "SHFileOperationW failed with {code:#x}");
    assert_eq!(
        fs::read(fx.p("3D Objects").join("tool.exe")).unwrap(),
        b"tool"
    );
    assert!(fx.finish().0);
}

fn shell_copy(from: &std::path::Path, into: &std::path::Path) -> i32 {
    // Both lists end with two NULs.
    let wide = |p: &std::path::Path| -> Vec<u16> {
        p.to_str().unwrap().encode_utf16().chain([0, 0]).collect()
    };
    let (from, into) = (wide(from), wide(into));
    // SAFETY: a zeroed SHFILEOPSTRUCTW is valid, and both lists outlive the call.
    unsafe {
        let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
        op.wFunc = FO_COPY;
        op.pFrom = from.as_ptr();
        op.pTo = into.as_ptr();
        // Silent, no confirmations, no error boxes.
        op.fFlags = 0x614;
        SHFileOperationW(&mut op)
    }
}

/// As on NTFS: a read-only file can be opened to be deleted, so Explorer can warn about the
/// attribute and clear it instead of asking for an administrator.
#[test]
fn a_folder_with_a_read_only_file_is_deleted_by_the_shell() {
    const DELETE: u32 = 0x0001_0000;
    let mut fx = fx!(mount(1 << 20));
    let folder = fx.p("repo");
    fs::create_dir(&folder).unwrap();
    let path = folder.join("pack.idx");
    fs::write(&path, b"index").unwrap();
    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&path, permissions).unwrap();

    OpenOptions::new()
        .access_mode(DELETE)
        .open(&path)
        .expect("a read-only file opens for delete");

    // ends with two NULs
    let from: Vec<u16> = folder
        .to_str()
        .unwrap()
        .encode_utf16()
        .chain([0, 0])
        .collect();
    // SAFETY: a zeroed SHFILEOPSTRUCTW is valid, and the list outlives the call.
    let code = unsafe {
        let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
        op.wFunc = FO_DELETE;
        op.pFrom = from.as_ptr();
        // Silent, no confirmations, no error boxes.
        op.fFlags = 0x614;
        SHFileOperationW(&mut op)
    };
    assert_eq!(code, 0, "SHFileOperationW failed with {code:#x}");
    assert!(!folder.exists());
    assert!(fx.finish().0);
}

#[test]
fn zz_probe_shell_codes() {
    let mut codes = Vec::new();
    for (write, create) in [
        ("C0000240", "C0000240"),
        ("C0000120", "C0000120"),
        ("C0000120", "C0000240"),
        ("C0000240", "C0000120"),
        ("C0000022", "C0000022"),
        ("C000007F", "C000007F"),
    ] {
        // SAFETY: temporary probe; the C runtime locks the environment on Windows.
        unsafe {
            std::env::set_var("PROBE_WRITE", write);
            std::env::set_var("PROBE_CREATE", create);
        }
        let mut fx = fx!(slow_ram_drive());
        let folder = fx._state.path().join("many");
        fs::create_dir(&folder).unwrap();
        for name in 0..6 {
            fs::File::create(folder.join(format!("{name}.bin")))
                .unwrap()
                .set_len(16 << 20)
                .unwrap();
        }
        let into = fx.root.clone();
        let copy = std::thread::spawn(move || shell_copy(&folder, &into));
        cancel_all_once_sending(&mut fx);
        let code = copy.join().unwrap();
        codes.push(format!(
            "write {write} create {create}: code {code}, left {}",
            files_under(&fx.p("many")).len()
        ));
    }
    panic!("SHELLCODES {codes:#?}");
}
