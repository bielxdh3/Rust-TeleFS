//! Windows integration tests: mount a core `Volume` over `MemoryStorage` on a free drive letter
//! and drive it through the real Windows I/O stack. They skip (pass) when WinFsp is absent.
#![cfg(windows)]

use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use telefs_core::queue::QueueConfig;
use telefs_core::storage::MemoryStorage;
use telefs_core::volume::{Volume, VolumeConfig};
use telefs_fs::{Mount, MountOptions, winfsp_available};

/// WinFsp picks "the first free letter" for `*:`; two tests racing for it can collide.
static MOUNT_LOCK: Mutex<()> = Mutex::new(());

struct Fx {
    _dir: tempfile::TempDir,
    vol: Volume<MemoryStorage>,
    mount: Mount<MemoryStorage>,
    root: PathBuf,
}

fn cfg(part_size: u64) -> VolumeConfig {
    VolumeConfig {
        cache_limit: 1 << 30,
        part_size,
        queue: QueueConfig {
            retry_base: Duration::ZERO,
            max_attempts: 4,
        },
        max_remote_concurrency: 4,
        ..Default::default()
    }
}

fn mount_with(part_size: u64, mount_point: &str) -> Option<Fx> {
    mount_opts(
        part_size,
        MountOptions {
            mount_point: mount_point.into(),
            ..Default::default()
        },
    )
}

fn mount_opts(part_size: u64, mut opts: MountOptions) -> Option<Fx> {
    if !winfsp_available() {
        eprintln!("WinFsp not installed: skipping");
        return None;
    }
    let dir = tempfile::tempdir().unwrap();
    let vol = Volume::open(
        &dir.path().join("vol"),
        Arc::new(MemoryStorage::new()),
        cfg(part_size),
    )
    .unwrap();
    opts.debug_log = std::env::var_os("TELEFS_DEBUG").is_some();
    let mount = {
        let _g = MOUNT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        Mount::start(vol.clone(), None, opts).expect("mount")
    };
    let mut root = PathBuf::from(mount.mount_point());
    root.push("");
    Some(Fx {
        _dir: dir,
        vol,
        mount,
        root,
    })
}

fn mount(part_size: u64) -> Option<Fx> {
    mount_with(part_size, "*:")
}

impl Fx {
    fn p(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }
    /// Path that bypasses Win32 name normalisation (reserved names, trailing dots).
    fn raw(&self, rel: &str) -> PathBuf {
        PathBuf::from(format!(r"\\?\{}{}", self.root.display(), rel))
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

    // replace: std::fs::rename uses MOVEFILE_REPLACE_EXISTING
    fs::rename(fx.p("THREE.txt"), fx.p("two.txt")).unwrap();
    assert_eq!(fs::read(fx.p("two.txt")).unwrap(), b"1");

    // into a subdirectory, and a directory rename
    fs::create_dir(fx.p("d")).unwrap();
    fs::rename(fx.p("two.txt"), fx.p("d").join("moved.txt")).unwrap();
    fs::rename(fx.p("d"), fx.p("e")).unwrap();
    assert_eq!(fs::read(fx.p("e").join("moved.txt")).unwrap(), b"1");
    // replacing a directory is refused
    fs::create_dir(fx.p("f")).unwrap();
    assert!(fs::rename(fx.p("e"), fx.p("f")).is_err());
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

    // delete while another handle is open: name vanishes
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
        let r = fs::write(fx.raw(name), b"x");
        assert!(r.is_err(), "{name} must be rejected");
    }
    assert_eq!(
        fs::read_dir(&fx.root).unwrap().count(),
        0,
        "nothing was created"
    );
    fs::write(fx.p("normal.txt"), b"ok").unwrap();
    // 255 UTF-16 units is the limit
    assert!(fs::write(fx.p(&"x".repeat(255)), b"1").is_ok());
    assert!(fs::write(fx.p(&"y".repeat(256)), b"1").is_err());
}

#[test]
fn large_file_across_parts() {
    let fx = fx!(mount(64 * 1024)); // tiny parts: a 5 MiB file is 80 parts
    let data = pattern(5 * 1024 * 1024 + 123);
    let f = fx.p("big.bin");
    {
        let mut h = fs::File::create(&f).unwrap();
        for c in data.chunks(100_000) {
            h.write_all(c).unwrap();
        }
    }
    assert_eq!(fs::read(&f).unwrap(), data);
    // upload every part, then the data must still read back identically from the remote side
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let reports = rt.block_on(fx.vol.run_uploads(2)).unwrap();
    assert!(!reports.is_empty());
    let mut h = fs::File::open(&f).unwrap();
    h.seek(SeekFrom::Start(3 * 64 * 1024 - 7)).unwrap();
    let mut buf = vec![0u8; 20];
    h.read_exact(&mut buf).unwrap();
    assert_eq!(buf, data[3 * 64 * 1024 - 7..3 * 64 * 1024 + 13]);
    assert_eq!(fs::read(&f).unwrap(), data);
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
    let hs: Vec<_> = (0..8)
        .map(|t| {
            let root = root.clone();
            std::thread::spawn(move || {
                for i in 0..20 {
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
    assert_eq!(fs::read_dir(&fx.root).unwrap().count(), 8 * 20 + 1);
}

#[test]
fn directory_listing_pagination() {
    let fx = fx!(mount(1 << 20));
    fs::create_dir(fx.p("many")).unwrap();
    for i in 0..400 {
        fs::write(fx.p("many").join(format!("file_{i:04}.txt")), b"x").unwrap();
    }
    let mut names: Vec<_> = fs::read_dir(fx.p("many"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names.len(), 400);
    assert_eq!(names[0], "file_0000.txt");
    assert_eq!(names[399], "file_0399.txt");
}

#[test]
fn volume_info_and_attributes() {
    let fx = fx!(mount(1 << 20));
    fs::write(fx.p("f"), vec![1u8; 10_000]).unwrap();
    let out = Command::new("cmd")
        .args(["/c", &format!("dir {}", fx.mount.mount_point())])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(text.contains("TeleFS"), "{text}");
    let m = fs::metadata(fx.p("f")).unwrap();
    assert!(m.is_file());
    assert!(fs::metadata(&fx.root).unwrap().is_dir());
    assert!(m.modified().unwrap().elapsed().unwrap() < Duration::from_secs(60));
}

#[test]
fn cmd_and_powershell_clients() {
    let fx = fx!(mount(1 << 20));
    let mp = fx.mount.mount_point().to_string();
    let c = Command::new("cmd")
        .args([
            "/c",
            &format!("echo from-cmd> {mp}\\c.txt && type {mp}\\c.txt && dir /b {mp}\\*"),
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let t = String::from_utf8_lossy(&c.stdout).to_string();
    assert!(
        t.contains("from-cmd") && t.contains("c.txt"),
        "stdout={t} stderr={} status={:?}",
        String::from_utf8_lossy(&c.stderr),
        c.status
    );

    if powershell_usable() {
        let ps = ps_run(
            &format!(
                "Set-Content -LiteralPath '{mp}\\p.txt' -Value 'from-ps'; \
             Get-ChildItem -LiteralPath '{mp}\\' | ForEach-Object {{ $_.Name }}; \
             [IO.File]::ReadAllText('{mp}\\p.txt'); \
             Remove-Item -LiteralPath '{mp}\\p.txt'"
            ),
            60,
        )
        .expect("PowerShell finished in time");
        let t = String::from_utf8_lossy(&ps.stdout).to_string();
        assert!(
            t.contains("from-ps") && t.contains("p.txt"),
            "stdout={t} stderr={}",
            String::from_utf8_lossy(&ps.stderr)
        );
        assert!(!fx.p("p.txt").exists());
    }
    assert_eq!(
        fs::read_to_string(fx.p("c.txt")).unwrap().trim(),
        "from-cmd"
    );
}

#[test]
fn unmount_waits_for_open_handles() {
    let mut fx = fx!(mount_opts(
        1 << 20,
        MountOptions {
            drain_timeout: Duration::from_millis(300),
            ..Default::default()
        }
    ));
    let h = fs::File::create(fx.p("held")).unwrap();
    assert!(fx.mount.open_handles() >= 1);
    // handle still open: unmount waits out the timeout, reports it, and does not crash
    let report = fx.mount.unmount();
    assert!(!report.drained);
    assert!(report.open_handles_left >= 1);
    drop(h);
}

#[test]
fn directory_mount_point() {
    // The mount point itself must not exist yet; its parent is a per-test temp dir.
    let base = tempfile::tempdir().unwrap();
    let dir = base.path().join("mnt");
    let Some(fx) = mount_with(1 << 20, dir.to_str().unwrap()) else {
        return;
    };
    fs::write(dir.join("hello.txt"), b"in a directory mount").unwrap();
    assert_eq!(
        fs::read(dir.join("hello.txt")).unwrap(),
        b"in a directory mount"
    );
    drop(fx);
    assert!(!dir.join("hello.txt").exists());
    let _ = fs::remove_dir(&dir);
}

#[test]
fn twenty_mount_unmount_cycles() {
    if !winfsp_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let vol = Volume::open(
        &dir.path().join("vol"),
        Arc::new(MemoryStorage::new()),
        cfg(1 << 20),
    )
    .unwrap();
    for i in 0..20 {
        let m = {
            let _g = MOUNT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            Mount::start(vol.clone(), None, MountOptions::default()).expect("mount")
        };
        let root = PathBuf::from(format!("{}\\", m.mount_point()));
        let f = root.join("cycle.txt");
        fs::write(&f, format!("cycle {i}")).unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), format!("cycle {i}"));
        let _ = fs::read_dir(&root).unwrap().count();
        if i % 2 == 0 {
            // the same client mix that crashed the spike
            let _ = Command::new("cmd")
                .args(["/c", &format!("dir {}", m.mount_point())])
                .stdin(std::process::Stdio::null())
                .output();
        }
        let mut m = m;
        let rep = m.unmount();
        assert!(rep.drained, "cycle {i}: {rep:?}");
        assert!(!f.exists(), "cycle {i}: mount point must be gone");
    }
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
    let hs: Vec<_> = (0..8)
        .map(|t| {
            let (file, dir) = (file.clone(), dir.clone());
            std::thread::spawn(move || {
                for i in 0..60 {
                    let a = fs::File::open(&file).unwrap(); // overlapping opens of one name
                    let b = fs::File::open(&file).unwrap();
                    let n = fs::read_dir(&dir).unwrap().count(); // overlapping directory opens
                    assert_eq!(n, 1);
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
    if powershell_usable() {
        let ps = ps_run(
            &format!(
                "1..20 | ForEach-Object {{ Get-ChildItem -LiteralPath '{d}' | Out-Null; [IO.File]::ReadAllText('{f}') | Out-Null }}",
                d = dir.display(), f = file.display()),
            90,
        )
        .expect("PowerShell finished in time");
        assert!(
            ps.status.success(),
            "ps status={:?} stdout={} stderr={}",
            ps.status,
            String::from_utf8_lossy(&ps.stdout),
            String::from_utf8_lossy(&ps.stderr)
        );
    }
    for h in hs {
        h.join().unwrap();
    }
    let rep = fx.mount.unmount();
    assert!(
        rep.drained,
        "every open must have been closed exactly once: {rep:?}"
    );
}

const PS_EXE: &str = r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe";

/// Run a PowerShell script with a deadline. `None` = it did not finish (killed).
fn ps_run(script: &str, secs: u64) -> Option<std::process::Output> {
    let mut c = Command::new(PS_EXE)
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .ok()?;
    let end = std::time::Instant::now() + Duration::from_secs(secs);
    loop {
        if c.try_wait().ok()?.is_some() {
            return c.wait_with_output().ok();
        }
        if std::time::Instant::now() > end {
            let _ = c.kill();
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Some sandboxes cannot start PowerShell at all (it hangs before running anything, with no
/// volume mounted). Probe once so PowerShell tests skip instead of failing for that reason.
fn powershell_usable() -> bool {
    static OK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OK.get_or_init(|| {
        let ok =
            ps_run("'ok'", 30).is_some_and(|o| String::from_utf8_lossy(&o.stdout).contains("ok"));
        if !ok {
            eprintln!("PowerShell cannot start here: PowerShell checks skipped");
        }
        ok
    })
}

/// Regression (review COR-01): CI runners have no `E:` drive. Tests must put anything they need
/// (including directory mount points) under a temp dir, never under a fixed drive letter.
#[test]
fn tests_do_not_hardcode_drive_letters() {
    let src = include_str!("mount.rs");
    for d in 'D'..='Z' {
        for pre in ["r\"", "\""] {
            let needle = format!("{pre}{d}:");
            assert!(!src.contains(&needle), "fixed drive path {needle} in tests");
        }
    }
}

/// Regression (review COR-02): `WriteToEndOfFile` on two handles used to read the size outside
/// any lock, so concurrent appends overwrote each other and lost data.
#[test]
fn concurrent_appends_from_several_handles_lose_nothing() {
    let fx = fx!(mount(1 << 20));
    let f = fx.p("log.txt");
    fs::write(&f, b"").unwrap();
    const THREADS: usize = 4;
    const RECORDS: usize = 150;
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
/// permissions must leave the file and the volume working. The fixed security descriptor is what WinFsp enforces.
#[test]
fn changing_permissions_does_not_break_the_volume() {
    let fx = fx!(mount(1 << 20));
    fs::write(fx.p("acl.txt"), b"x").unwrap();
    let out = Command::new("icacls")
        .arg(fx.p("acl.txt"))
        .args(["/grant", "Everyone:R"])
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    // Whether icacls reports failure depends on the caller (it fails here for a normal user and
    // succeeds on the elevated CI runner); the contract is only that nothing breaks.
    eprintln!("icacls exit status: {:?}", out.status);
    assert_eq!(fs::read(fx.p("acl.txt")).unwrap(), b"x");
}
