//! Direct upload as Windows sees it: a program is told "copied" only once the remote has the file.

use super::{Fx, host_args, pattern};
use std::fs::{self, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};
use windows_sys::Win32::Storage::FileSystem::{CopyFileExW, MOVEFILE_COPY_ALLOWED, MoveFileExW};
use windows_sys::Win32::System::IO::CancelSynchronousIo;

/// Several parts of the 1 MiB the host cuts files into.
const SIZE: usize = (3 << 20) + 123;

fn direct_host(extra: &[&str]) -> Option<Fx> {
    let mut args = vec!["--direct", "1", "--watchdog-secs", "120"];
    args.extend_from_slice(extra);
    host_args(1 << 20, 10_000, None, false, &args)
}

/// A file outside the drive, in a folder that lives as long as the first value.
fn source(size: usize) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let path = dir.path().join("source.bin");
    fs::write(&path, pattern(size)).unwrap();
    (dir, path)
}

/// Runs `work` on its own thread.
fn start<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    rx
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// `CopyFileExW`, as `std::fs::copy` calls it.
fn copy(from: &Path, to: PathBuf) -> Receiver<io::Result<u64>> {
    let from = from.to_owned();
    start(move || fs::copy(from, to))
}

fn running<T>(rx: &Receiver<T>) -> bool {
    matches!(rx.try_recv(), Err(TryRecvError::Empty))
}

fn done<T>(rx: &Receiver<T>) -> T {
    rx.recv_timeout(Duration::from_secs(30))
        .expect("the program never returned")
}

fn puts(fx: &mut Fx) -> u64 {
    fx.send("puts");
    fx.wait_line("PUTS ", 10)["PUTS ".len()..].parse().unwrap()
}

/// Waits for the copy to reach the remote, then a little longer: what has not returned by then is
/// being held.
fn settle(fx: &mut Fx) {
    let end = Instant::now() + Duration::from_secs(10);
    while puts(fx) == 0 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_secs(2));
}

#[test]
fn a_direct_copy_is_done_only_once_the_remote_has_the_file() {
    let Some(mut fx) = direct_host(&[]) else {
        return;
    };
    let (_dir, from) = source(SIZE);
    fx.ask("gate", "GATED");
    let copied = copy(&from, fx.p("big.bin"));
    settle(&mut fx);
    assert!(
        running(&copied),
        "reported copied with nothing confirmed by the remote"
    );
    fx.ask("ungate", "OPEN");
    done(&copied).unwrap();
    assert!(puts(&mut fx) >= 4, "every part was sent before the answer");
    assert_eq!(fs::read(fx.p("big.bin")).unwrap(), pattern(SIZE));
    assert!(fx.finish().0);
}

#[test]
fn a_direct_copy_the_remote_refuses_fails_and_leaves_no_file() {
    let Some(mut fx) = direct_host(&[]) else {
        return;
    };
    let (_dir, from) = source(SIZE);
    fx.ask("fail", "FAILING");
    done(&copy(&from, fx.p("big.bin"))).expect_err("a refused copy was reported done");
    assert!(!fx.p("big.bin").exists(), "the failed copy is in the drive");
    assert!(fx.finish().0, "a handle stayed open");
}

#[test]
fn a_direct_move_keeps_its_source_when_the_upload_fails() {
    let Some(mut fx) = direct_host(&[]) else {
        return;
    };
    let (_dir, from) = source(SIZE);
    fx.ask("fail", "FAILING");
    let (src, dst) = (wide(&from), wide(&fx.p("big.bin")));
    // SAFETY: both paths are NUL-terminated and outlive the call.
    let moved = unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), MOVEFILE_COPY_ALLOWED) };
    assert_eq!(moved, 0, "a refused move was reported done");
    assert_eq!(fs::read(&from).unwrap(), pattern(SIZE), "the source");
    assert!(!fx.p("big.bin").exists(), "the failed move is in the drive");
    assert!(fx.finish().0);
}

#[test]
fn cancelling_a_direct_copy_in_the_app_ends_it_with_no_file_and_no_handle() {
    let Some(mut fx) = direct_host(&[]) else {
        return;
    };
    let (_dir, from) = source(SIZE);
    fx.ask("gate", "GATED");
    let copied = copy(&from, fx.p("big.bin"));
    settle(&mut fx);
    assert!(running(&copied), "the copy was not held");
    fx.ask("remove /big.bin", "REMOVED true");
    done(&copied).expect_err("a cancelled copy was reported done");
    assert!(!fx.p("big.bin").exists());
    assert!(fx.finish().0, "a handle stayed open");
}

#[test]
fn cancelling_a_direct_copy_from_windows_leaves_no_file_and_no_handle() {
    let Some(mut fx) = direct_host(&[]) else {
        return;
    };
    let (_dir, from) = source(SIZE);
    let (src, dst) = (wide(&from), wide(&fx.p("big.bin")));
    let cancel = Arc::new(AtomicI32::new(0));
    let flag = cancel.clone();
    fx.ask("gate", "GATED");
    let copied = start(move || {
        // SAFETY: both paths are NUL-terminated and the flag outlives the call.
        let ok = unsafe {
            CopyFileExW(
                src.as_ptr(),
                dst.as_ptr(),
                None,
                std::ptr::null(),
                flag.as_ptr(),
                0,
            )
        };
        if ok != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    });
    settle(&mut fx);
    assert!(running(&copied), "the copy was not held");
    cancel.store(1, Ordering::SeqCst);
    // Windows tells the drive only once the held write is answered
    fx.ask("ungate", "OPEN");
    let error = done(&copied).expect_err("a cancelled copy was reported done");
    assert_eq!(error.raw_os_error(), Some(1235), "{error}");
    assert!(!fx.p("big.bin").exists());
    assert!(fx.finish().0, "a handle stayed open");
}

#[test]
fn a_direct_copy_closed_half_way_leaves_no_file() {
    let Some(mut fx) = direct_host(&[]) else {
        return;
    };
    let path = fx.p("half.bin");
    let written = start({
        let path = path.clone();
        move || -> io::Result<()> {
            let mut file = fs::File::create(path)?;
            file.set_len(SIZE as u64)?;
            file.write_all(&pattern(1 << 20))
        }
    });
    done(&written).unwrap();
    // the drive hears of the close after the program does
    let end = Instant::now() + Duration::from_secs(10);
    while path.exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!path.exists(), "half a copy is in the drive");
    assert!(fx.finish().0, "a handle stayed open");
}

#[test]
fn small_files_and_edits_are_not_held_by_direct_upload() {
    let Some(mut fx) = direct_host(&[]) else {
        return;
    };
    let (_dir, from) = source(SIZE);
    done(&copy(&from, fx.p("big.bin"))).unwrap();
    fx.ask("gate", "GATED");

    let (_small_dir, small) = source(500 << 10);
    done(&copy(&small, fx.p("small.bin"))).unwrap();

    let big = fx.p("big.bin");
    done(&start(move || -> io::Result<()> {
        let mut file = OpenOptions::new().write(true).open(big)?;
        file.seek(SeekFrom::Start(7))?;
        file.write_all(b"edited")
    }))
    .unwrap();
    fx.ask("ungate", "OPEN");
    assert!(fx.finish().0);
}

#[test]
fn more_held_copies_than_dispatcher_threads_leave_the_drive_usable() {
    let Some(mut fx) = direct_host(&[]) else {
        return;
    };
    fs::write(fx.p("other.txt"), b"other").unwrap();
    let (_dir, from) = source((2 << 20) + 5);
    fx.ask("gate", "GATED");
    let copies: Vec<_> = (0..10)
        .map(|n| copy(&from, fx.p(&format!("held-{n}.bin"))))
        .collect();
    settle(&mut fx);
    assert!(copies.iter().all(running), "the copies were not held");
    assert_drive_answers(&fx);
    fx.ask("ungate", "OPEN");
    for copied in &copies {
        done(copied).unwrap();
    }
    assert!(fx.finish().0);
}

/// Listing, reading and writing a small file go on.
fn assert_drive_answers(fx: &Fx) {
    let (root, other, new) = (fx.root.clone(), fx.p("other.txt"), fx.p("new.txt"));
    let answered = start(move || {
        assert!(fs::read_dir(root).unwrap().count() > 0);
        assert_eq!(fs::read(other).unwrap(), b"other");
        fs::write(new, b"new").unwrap();
    });
    answered
        .recv_timeout(Duration::from_secs(5))
        .expect("listing, reading or writing waited for the held copies");
}

#[test]
fn unmounting_ends_held_copies_and_exits() {
    let Some(mut fx) = direct_host(&[]) else {
        return;
    };
    let (_dir, from) = source(SIZE);
    fx.ask("gate", "GATED");
    let copies = [copy(&from, fx.p("one.bin")), copy(&from, fx.p("two.bin"))];
    settle(&mut fx);
    assert!(copies.iter().all(running), "the copies were not held");
    assert!(fx.finish().0, "the held copies kept their handles");
    for copied in &copies {
        done(copied).expect_err("an interrupted copy was reported done");
    }
}

// The held answers themselves, with the probe putting off ordinary writes.

fn deferring_host(drain_ms: u64, count: usize) -> Option<Fx> {
    let mut fx = host_args(
        1 << 20,
        drain_ms,
        None,
        false,
        &["--probe", "1", "--watchdog-secs", "150"],
    )?;
    fx.ask(&format!("rule write 1 {count} defer"), "RULE");
    Some(fx)
}

fn wait_held(fx: &mut Fx, count: usize) {
    let end = Instant::now() + Duration::from_secs(20);
    while fx.ask("held", "HELD ") != format!("HELD {count}") {
        assert!(Instant::now() < end, "{count} writes were never held");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Longer than the host's `IrpTimeout` (60 s), and with the writer trying to cancel: WinFsp gives a
/// request it has handed over no limit and no cancel routine, so the late answer completes it.
#[test]
fn a_write_answered_long_after_and_after_a_cancel_completes_once() {
    let Some(mut fx) = deferring_host(10_000, 1) else {
        return;
    };
    let path = fx.p("late.bin");
    let (tx, written) = channel();
    let writer = std::thread::spawn({
        let path = path.clone();
        move || {
            let mut file = fs::File::create(path).unwrap();
            let _ = tx.send(file.write_all(b"held"));
        }
    });
    wait_held(&mut fx, 1);
    // it returns only with the write, as the request cannot be cancelled: its own thread
    let thread = writer.as_raw_handle() as usize;
    // SAFETY: the writer is joined after this thread.
    let canceller = std::thread::spawn(move || unsafe { CancelSynchronousIo(thread as _) });
    std::thread::sleep(Duration::from_secs(75));
    if let Ok(ended) = written.try_recv() {
        panic!("the write ended with no answer: {ended:?}");
    }
    fx.ask("release 0", "RELEASED");
    done(&written).unwrap();
    canceller.join().unwrap();
    writer.join().unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"held");
    assert!(fx.finish().0);
}

#[test]
fn an_answer_for_a_killed_program_is_taken_and_the_drive_goes_on() {
    let Some(mut fx) = deferring_host(10_000, 1) else {
        return;
    };
    let (_dir, from) = source(500 << 10);
    let mut child = Command::new("robocopy")
        .arg(from.parent().unwrap())
        .arg(&fx.root)
        .args(["source.bin", "/R:0", "/W:0"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    wait_held(&mut fx, 1);
    child.kill().unwrap();
    fx.ask("release 0", "RELEASED");
    let end = Instant::now() + Duration::from_secs(20);
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the killed program never ended");
        std::thread::sleep(Duration::from_millis(50));
    }
    fs::write(fx.p("after.txt"), b"after").unwrap();
    assert!(fx.finish().0);
}

#[test]
fn more_deferred_writes_than_dispatcher_threads_leave_listing_and_reading() {
    let Some(mut fx) = deferring_host(10_000, 20) else {
        return;
    };
    let (_dir, from) = source(200 << 10);
    let copies: Vec<_> = (0..20)
        .map(|n| copy(&from, fx.p(&format!("held-{n}.bin"))))
        .collect();
    wait_held(&mut fx, 20);
    let (root, first) = (fx.root.clone(), fx.p("held-0.bin"));
    let listed = start(move || (fs::read_dir(root).unwrap().count(), first));
    let (count, _) = listed
        .recv_timeout(Duration::from_secs(5))
        .expect("listing waited for the held writes");
    assert_eq!(count, 20);
    fx.ask("release 0", "RELEASED");
    for copied in &copies {
        done(copied).unwrap();
    }
    assert!(fx.finish().0);
}

#[test]
fn unmounting_with_answers_pending_cancels_them_and_exits_cleanly() {
    let Some(mut fx) = deferring_host(500, 2) else {
        return;
    };
    let (_dir, from) = source(200 << 10);
    let copies = [copy(&from, fx.p("one.bin")), copy(&from, fx.p("two.bin"))];
    wait_held(&mut fx, 2);
    // panics unless the host still says BYE
    let (drained, _) = fx.finish();
    assert!(!drained, "the programs were still waiting");
    for copied in &copies {
        done(copied).expect_err("a write that was never answered succeeded");
    }
}
