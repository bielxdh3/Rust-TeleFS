//! Mount hygiene rules, enforced on the sources without mounting anything (runs on every OS).
//!
//! - Tests never mount on a drive letter.
//! - Only `telefs-fs-host` (a separate process with a watchdog) serves a volume; tests are pure
//!   clients. A process that serves a volume and also does I/O on it deadlocks uninterruptibly
//!   when its dispatcher stops.

use std::fs;
use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn tests_never_use_drive_letters_to_mount() {
    let mut files = Vec::new();
    rust_files(&manifest().join("tests"), &mut files);
    for f in files
        .iter()
        .filter(|f| f.file_name().is_some_and(|n| n != "hygiene.rs"))
    {
        let src = fs::read_to_string(f).unwrap();
        assert!(
            !src.contains(&format!("\"{}:\"", '*')),
            "{f:?} mounts on '*:'"
        );
        for d in 'A'..='Z' {
            for pat in [
                format!("\"{d}:\""),
                format!("\"{d}:\\\\"),
                format!("r\"{d}:\\"),
            ] {
                // C:\Windows\... executables are fine; a bare drive or any other drive is not
                if d == 'C' && !pat.ends_with(":\"") {
                    continue;
                }
                assert!(!src.contains(&pat), "{f:?} uses a fixed drive path {pat}");
            }
        }
    }
}

#[test]
fn only_the_host_binary_mounts() {
    let mut files = Vec::new();
    rust_files(&manifest().join("tests"), &mut files);
    for f in files
        .iter()
        .filter(|f| f.file_name().is_some_and(|n| n != "hygiene.rs"))
    {
        let src = fs::read_to_string(f).unwrap();
        assert!(
            !src.contains("Mount::start"),
            "{f:?} must not serve a volume in the test process"
        );
        assert!(
            !src.contains("MountOptions"),
            "{f:?} must not build mount options"
        );
    }
    let mut src_files = Vec::new();
    rust_files(&manifest().join("src"), &mut src_files);
    for f in src_files {
        let name = f.file_name().unwrap().to_string_lossy().to_string();
        let src = fs::read_to_string(&f).unwrap();
        if src.contains("Mount::start") {
            assert!(
                name == "telefs-fs-host.rs" || name == "mount.rs",
                "{f:?} starts a mount; only the host binary may"
            );
        }
    }
}

#[test]
fn the_host_refuses_drive_letters_and_has_a_watchdog() {
    let host = fs::read_to_string(manifest().join("src/bin/telefs-fs-host.rs")).unwrap();
    assert!(host.contains("is_drive_letter_mount"));
    assert!(host.contains("Watchdog"));
    assert!(host.contains("irp_timeout_ms"));
    assert!(host.contains("TerminateProcess"));
    // The host must never do file I/O through its mount point: it only touches its state dir.
    assert!(
        !host.contains("std::fs::"),
        "the host must not use std::fs at all"
    );
}
