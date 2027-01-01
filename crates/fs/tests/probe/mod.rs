//! How Windows' copy and move programs drive this file system, measured on a mounted drive. The
//! host logs every callback and can hold or fail one; these print what happened.

use super::{Fx, host_args, pattern, powershell_fast_enough, ps_run};
use std::ffi::c_void;
use std::fs;
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};
use windows_sys::Win32::Storage::FileSystem::{CopyFileExW, MOVEFILE_COPY_ALLOWED, MoveFileExW};
use windows_sys::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::IO::CancelSynchronousIo;
use windows_sys::Win32::UI::Shell::SHCreateItemFromParsingName;
use windows_sys::core::GUID;

const BIG: usize = (5 << 20) + 123;
const SMALL: usize = 200 << 10;
const NOT_READY: &str = "c00000a3";

/// `FOF_SILENT | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOFX_EARLYFAILURE`.
const SILENT: u32 = 0x0004 | 0x0010 | 0x0400 | 0x0010_0000;
/// Only `FOF_NOCONFIRMATION`: the shell shows its progress and error windows.
const WITH_UI: u32 = 0x0010;

fn probe_host(extra: &[&str]) -> Option<Fx> {
    let mut args = vec!["--probe", "1", "--watchdog-secs", "900"];
    args.extend_from_slice(extra);
    host_args(64 << 20, 10_000, None, false, &args)
}

impl Fx {
    fn rule(&mut self, rule: &str) {
        self.ask(&format!("rule {rule}"), "RULE");
    }

    fn release(&mut self, status: &str) {
        self.ask(&format!("release {status}"), "RELEASED");
    }

    fn held(&mut self) -> usize {
        self.ask("held", "HELD ")["HELD ".len()..].parse().unwrap()
    }

    /// True once `n` calls are held, false after 20 s.
    fn wait_held(&mut self, n: usize) -> bool {
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end {
            if self.held() >= n {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    fn log(&mut self) -> Vec<String> {
        // the close of the last handle follows the program's return
        std::thread::sleep(Duration::from_millis(400));
        self.send("log");
        let mut lines = Vec::new();
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(30))
                .expect("a log line");
            if line == "LOGEND" {
                return lines;
            }
            if let Some(line) = line.strip_prefix("LOG ") {
                lines.push(line.to_owned());
            }
        }
    }
}

/// Written straight to stderr, which the test harness does not capture.
fn report(title: &str, lines: &[String]) {
    let mut out = format!("PROBE== {title}\n");
    for line in lines {
        out.push_str("PROBE| ");
        out.push_str(line);
        out.push('\n');
    }
    let _ = std::io::stderr().write_all(out.as_bytes());
}

/// A source file outside the drive.
struct Source {
    dir: tempfile::TempDir,
}

impl Source {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap(),
        }
    }

    fn file(&self, name: &str, size: usize) -> PathBuf {
        let path = self.dir.path().join(name);
        fs::write(&path, pattern(size)).unwrap();
        path
    }
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Program {
    CopyFileEx,
    Robocopy,
    Cmd,
    PowerShell,
    Shell,
}

const PROGRAMS: [Program; 5] = [
    Program::CopyFileEx,
    Program::Robocopy,
    Program::Cmd,
    Program::PowerShell,
    Program::Shell,
];

fn last_error() -> String {
    let error = std::io::Error::last_os_error();
    format!("error {} ({error})", error.raw_os_error().unwrap_or(0))
}

fn one_line(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let joined: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    joined.join(" / ").chars().take(300).collect()
}

fn command(mut command: Command) -> String {
    match command.stdin(Stdio::null()).output() {
        Ok(out) => format!(
            "exit {} out=[{}] err=[{}]",
            out.status.code().unwrap_or(-1),
            one_line(&out.stdout),
            one_line(&out.stderr)
        ),
        Err(error) => format!("did not start: {error}"),
    }
}

fn robocopy(moving: bool, source: &Path, into: &Path) -> Command {
    let mut c = Command::new("robocopy");
    c.arg(source.parent().unwrap())
        .arg(into)
        .arg(source.file_name().unwrap())
        .args(["/R:0", "/W:0", "/NJH", "/NJS", "/NDL", "/NP"]);
    if moving {
        c.arg("/MOV");
    }
    c
}

/// Copies (or moves) `source` into the folder `into`; what the program reports.
fn run_program(program: Program, moving: bool, source: &Path, into: &Path) -> String {
    report(
        &format!("start {program:?} moving={moving} {}", source.display()),
        &[],
    );
    let target = into.join(source.file_name().unwrap());
    match program {
        Program::CopyFileEx => {
            let (from, to) = (wide(source), wide(&target));
            // SAFETY: both paths are NUL-terminated and outlive the call.
            let ok = unsafe {
                if moving {
                    MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_COPY_ALLOWED)
                } else {
                    CopyFileExW(
                        from.as_ptr(),
                        to.as_ptr(),
                        None,
                        std::ptr::null(),
                        std::ptr::null_mut(),
                        0,
                    )
                }
            };
            if ok != 0 { "ok".into() } else { last_error() }
        }
        Program::Robocopy => command(robocopy(moving, source, into)),
        Program::Cmd => {
            let mut c = Command::new("cmd");
            c.args(["/c", if moving { "move" } else { "copy" }, "/y"])
                .arg(source)
                .arg(&target);
            command(c)
        }
        Program::PowerShell => {
            let verb = if moving { "Move-Item" } else { "Copy-Item" };
            let script = format!(
                "try {{ {verb} -LiteralPath '{}' -Destination '{}' -ErrorAction Stop; 'ok' }} \
                 catch {{ 'error: ' + $_.Exception.Message; exit 1 }}",
                source.display(),
                target.display()
            );
            match ps_run(&script, 120) {
                Some(out) => format!(
                    "exit {} out=[{}]",
                    out.status.code().unwrap_or(-1),
                    one_line(&out.stdout)
                ),
                None => "did not finish in 120 s".into(),
            }
        }
        Program::Shell => shell_op(source, into, moving, SILENT).1.recv().unwrap(),
    }
}

/// Runs a program on its own thread; its report arrives on the channel.
fn start(program: Program, moving: bool, source: &Path, into: &Path) -> Receiver<String> {
    let (source, into) = (source.to_owned(), into.to_owned());
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let began = Instant::now();
        let said = run_program(program, moving, &source, &into);
        let _ = tx.send(format!("{said} after {:?}", began.elapsed()));
    });
    rx
}

fn answer(rx: &Receiver<String>, secs: u64) -> String {
    rx.recv_timeout(Duration::from_secs(secs))
        .unwrap_or_else(|_| format!("still running after {secs} s"))
}

/// Slot `index` of a COM object's vtable, as the function type `F`.
unsafe fn method<F: Copy>(object: *mut c_void, index: usize) -> F {
    // SAFETY: the caller passes a COM object, an index inside its vtable and the slot's type.
    unsafe {
        let slot = (*object.cast::<*const *const c_void>()).add(index);
        std::mem::transmute_copy::<*const c_void, F>(&*slot)
    }
}

type Release = unsafe extern "system" fn(*mut c_void) -> u32;
type SetFlags = unsafe extern "system" fn(*mut c_void, u32) -> i32;
type Transfer = unsafe extern "system" fn(
    *mut c_void,
    *mut c_void,
    *mut c_void,
    *const u16,
    *mut c_void,
) -> i32;
type Perform = unsafe extern "system" fn(*mut c_void) -> i32;
type Aborted = unsafe extern "system" fn(*mut c_void, *mut i32) -> i32;

const SHELL_CHILD: &str = "TELEFS_SHELL_CHILD";

/// The shell's own copy engine (`IFileOperation`), which Explorer uses, in a process of its own: a
/// crash or a hang in it must not stop the measurements. Its process id (its windows are its own)
/// and what it says.
fn shell_op(source: &Path, into: &Path, moving: bool, flags: u32) -> (u32, Receiver<String>) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "probe::shell_child", "--nocapture"])
        .env(
            SHELL_CHILD,
            format!("{}|{}|{moving}|{flags}", source.display(), into.display()),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let end = Instant::now() + Duration::from_secs(120);
        while child.try_wait().ok().flatten().is_none() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        let said = child.wait_with_output().map_or_else(
            |error| format!("no shell process: {error}"),
            |out| {
                let text = String::from_utf8_lossy(&out.stdout);
                match text.split_once("SHELL ") {
                    Some((_, said)) => said.lines().next().unwrap_or_default().to_owned(),
                    None => format!("the shell process ended with {}", out.status),
                }
            },
        );
        let _ = tx.send(said);
    });
    (pid, rx)
}

/// The process [`shell_op`] starts; nothing to do in an ordinary test run.
#[test]
fn shell_child() {
    let Ok(spec) = std::env::var(SHELL_CHILD) else {
        return;
    };
    let words: Vec<&str> = spec.split('|').collect();
    let (source, into) = (wide(Path::new(words[0])), wide(Path::new(words[1])));
    let moving = words[2] == "true";
    let flags = words[3].parse().unwrap();
    // SAFETY: COM is set up and torn down on this thread, around the calls that use it.
    let said = unsafe {
        CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as _);
        let said = file_operation(&source, &into, moving, flags);
        CoUninitialize();
        said
    };
    println!("SHELL {said}");
}

/// One copy or move; `source` and `into` are NUL-terminated.
fn file_operation(source: &[u16], into: &[u16], moving: bool, flags: u32) -> String {
    let class = GUID::from_u128(0x3ad05575_8857_4850_9277_11b85bdb8e09);
    let operation_id = GUID::from_u128(0x947aab5f_0a5c_4c13_b4d6_4bf7836fc9f8);
    let item_id = GUID::from_u128(0x43826d1e_e718_42ee_bc55_a1e261c37bfe);
    // SAFETY: every object is checked before use and released once; the paths are
    // NUL-terminated and outlive the calls; the slots match their types.
    unsafe {
        let mut op = std::ptr::null_mut::<c_void>();
        let mut from = std::ptr::null_mut::<c_void>();
        let mut to = std::ptr::null_mut::<c_void>();
        let hr = CoCreateInstance(
            &class,
            std::ptr::null_mut(),
            CLSCTX_ALL,
            &operation_id,
            &mut op,
        );
        if hr < 0 {
            return format!("no IFileOperation: {hr:#010x}");
        }
        for (path, item) in [(source, &mut from), (into, &mut to)] {
            let hr =
                SHCreateItemFromParsingName(path.as_ptr(), std::ptr::null_mut(), &item_id, item);
            if hr < 0 {
                return format!("cannot parse a path: {hr:#010x}");
            }
        }
        let set_flags: SetFlags = method(op, 5);
        let transfer: Transfer = method(op, if moving { 14 } else { 16 });
        let perform: Perform = method(op, 21);
        let aborted: Aborted = method(op, 22);
        set_flags(op, flags);
        let queued = transfer(op, from, to, std::ptr::null(), std::ptr::null_mut());
        if queued < 0 {
            return format!("not queued: {queued:#010x}");
        }
        let hr = perform(op);
        let mut any = 0;
        aborted(op, &mut any);
        for object in [from, to, op] {
            let release: Release = method(object, 2);
            release(object);
        }
        format!("PerformOperations={hr:#010x} aborted={}", any != 0)
    }
}

/// What a process's windows show (UI Automation), pressing "Cancel" in the first that has one.
fn windows_of(pid: u32) -> Vec<String> {
    let script = format!(
        "Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes\n\
         $a = [System.Windows.Automation.AutomationElement]\n\
         $mine = New-Object System.Windows.Automation.PropertyCondition($a::ProcessIdProperty, {})\n\
         $all = [System.Windows.Automation.Condition]::TrueCondition\n\
         $children = [System.Windows.Automation.TreeScope]::Children\n\
         $below = [System.Windows.Automation.TreeScope]::Descendants\n\
         foreach ($w in $a::RootElement.FindAll($children, $mine)) {{\n\
           'WINDOW ' + $w.Current.ClassName + ' [' + $w.Current.Name + ']'\n\
           $items = $w.FindAll($below, $all)\n\
           foreach ($i in $items) {{ if ($i.Current.Name) {{ '  ' + $i.Current.ControlType.ProgrammaticName + ' [' + $i.Current.Name + ']' }} }}\n\
           foreach ($i in $items) {{ if ($i.Current.Name -in 'Cancel','Cancel tile') {{\n\
             try {{ $i.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke(); '  pressed Cancel' }} catch {{ '  cannot press: ' + $_ }}\n\
             break }} }}\n\
         }}",
        pid
    );
    match ps_run(&script, 60) {
        Some(out) => {
            let mut lines: Vec<String> = String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::to_owned)
                .collect();
            if !out.stderr.is_empty() {
                lines.push(format!("stderr: {}", one_line(&out.stderr)));
            }
            lines
        }
        None => vec!["UI Automation did not finish".into()],
    }
}

fn state(target: &Path, source: &Path) -> String {
    format!(
        "destination: {}; source: {}",
        fs::metadata(target).map_or("absent".into(), |m| format!("{} bytes", m.len())),
        if source.exists() { "kept" } else { "gone" }
    )
}

#[test]
fn measure_order_of_calls() {
    let Some(mut fx) = probe_host(&[]) else {
        return;
    };
    let source = Source::new();
    let mut cases = Vec::new();
    for program in PROGRAMS {
        for moving in [false, true] {
            for size in [SMALL, BIG] {
                cases.push((program, moving, size));
            }
        }
    }
    cases.push((Program::CopyFileEx, false, 64 << 20));
    cases.push((Program::Shell, false, 64 << 20));
    for (n, (program, moving, size)) in cases.into_iter().enumerate() {
        let from = source.file(&format!("order-{n}.bin"), size);
        let said = answer(&start(program, moving, &from, &fx.root), 150);
        let mut lines = fx.log();
        lines.push(format!("program: {said}"));
        lines.push(state(&fx.p(&format!("order-{n}.bin")), &from));
        let verb = if moving { "move" } else { "copy" };
        report(&format!("order {program:?} {verb} {size}"), &lines);
    }
}

#[test]
fn measure_errors_each_program_sees() {
    let Some(mut fx) = probe_host(&[]) else {
        return;
    };
    let source = Source::new();
    let cases = [
        (
            "the last write fails",
            format!("write {BIG} 1 fail {NOT_READY}"),
        ),
        (
            "the first write fails",
            format!("write 1 1 fail {NOT_READY}"),
        ),
        ("set size fails", "setsize 0 99 fail c000007f".to_owned()),
        (
            "set times/attributes fails",
            format!("basicinfo 0 99 fail {NOT_READY}"),
        ),
        ("flush fails", format!("flush 0 99 fail {NOT_READY}")),
    ];
    let mut summary = Vec::new();
    for (c, (case, rule)) in cases.iter().enumerate() {
        for program in PROGRAMS {
            for moving in [false, true] {
                let name = format!("err-{c}-{program:?}-{moving}.bin");
                let from = source.file(&name, BIG);
                fx.rule(rule);
                let said = answer(&start(program, moving, &from, &fx.root), 60);
                fx.ask("clear", "CLEARED");
                let mut lines = fx.log();
                lines.push(format!("program: {said}"));
                let left = state(&fx.p(&name), &from);
                lines.push(left.clone());
                let verb = if moving { "move" } else { "copy" };
                report(&format!("{case}: {program:?} {verb}"), &lines);
                summary.push(format!("{case} | {program:?} {verb} | {said} | {left}"));
            }
        }
    }
    report("SUMMARY of errors", &summary);
}

#[test]
fn measure_a_held_last_write() {
    let Some(mut fx) = probe_host(&[]) else {
        return;
    };
    let source = Source::new();
    fs::write(fx.p("other.txt"), b"other").unwrap();
    let from = source.file("held.bin", BIG);
    let _ = fx.log();
    fx.rule(&format!("write {BIG} 1 park"));
    let copy = start(Program::CopyFileEx, false, &from, &fx.root);
    let mut lines = vec![format!("held: {}", fx.wait_held(1))];

    let (root, held, other, new) = (
        fx.root.clone(),
        fx.p("held.bin"),
        fx.p("other.txt"),
        fx.p("new.txt"),
    );
    type Job = Box<dyn FnOnce() -> String + Send>;
    let stat = held.clone();
    let jobs: [(&str, Job); 5] = [
        (
            "list the folder",
            Box::new(move || format!("{:?}", fs::read_dir(&root).map(Iterator::count))),
        ),
        (
            "read another file",
            Box::new(move || format!("{:?}", fs::read(&other).map(|d| d.len()))),
        ),
        (
            "write another file",
            Box::new(move || format!("{:?}", fs::write(&new, b"new"))),
        ),
        (
            "stat the held file",
            Box::new(move || format!("{:?}", fs::metadata(&stat).map(|m| m.len()))),
        ),
        (
            "open and read the held file",
            Box::new(move || {
                use std::io::Read;
                let mut first = [0u8; 16];
                let read = fs::File::open(&held).and_then(|mut f| f.read(&mut first));
                format!("{read:?}")
            }),
        ),
    ];
    let mut waiting = Vec::new();
    for (what, job) in jobs {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let began = Instant::now();
            let said = job();
            let _ = tx.send(format!("{said} after {:?}", began.elapsed()));
        });
        let said = answer(&rx, 5);
        if said.starts_with("still running") {
            waiting.push((what, rx));
        }
        lines.push(format!("while held, {what}: {said}"));
    }
    lines.push(format!("copy while held: {}", answer(&copy, 1)));
    fx.release("0");
    lines.push(format!("copy after release: {}", answer(&copy, 30)));
    for (what, rx) in waiting {
        lines.push(format!("after release, {what}: {}", answer(&rx, 30)));
    }
    lines.extend(fx.log());
    report("one write held", &lines);
}

#[test]
fn measure_how_long_a_write_can_be_held() {
    let long = std::thread::spawn(|| held_for("WinFsp's default IrpTimeout (300 s)", "0", 330));
    held_for("IrpTimeout 60 s", "60000", 75);
    long.join().unwrap();
}

/// Holds two copies' last writes, one on its thread and one answered later, then releases.
fn held_for(title: &str, irp_timeout_ms: &str, secs: u64) {
    let Some(mut fx) = probe_host(&["--irp-timeout-ms", irp_timeout_ms]) else {
        return;
    };
    let source = Source::new();
    let (parked, deferred) = (
        source.file("parked.bin", BIG),
        source.file("deferred.bin", BIG),
    );
    fx.rule(&format!("write {BIG} 1 park"));
    let first = start(Program::CopyFileEx, false, &parked, &fx.root);
    let mut lines = vec![format!("parked: {}", fx.wait_held(1))];
    fx.rule(&format!("write {BIG} 1 defer"));
    let second = start(Program::CopyFileEx, false, &deferred, &fx.root);
    lines.push(format!("deferred: {}", fx.wait_held(2)));
    std::thread::sleep(Duration::from_secs(secs));
    lines.push(format!("parked copy at {secs} s: {}", answer(&first, 1)));
    lines.push(format!("deferred copy at {secs} s: {}", answer(&second, 1)));
    fx.release("0");
    lines.push(format!("parked copy: {}", answer(&first, 30)));
    lines.push(format!("deferred copy: {}", answer(&second, 30)));
    lines.push(state(&fx.p("parked.bin"), &parked));
    lines.push(state(&fx.p("deferred.bin"), &deferred));
    lines.extend(fx.log());
    report(&format!("held {secs} s with {title}"), &lines);
}

#[test]
fn measure_held_writes_and_dispatcher_threads() {
    held_copies("park", 8);
    held_copies("defer", 20);
}

/// Holds `count` copies' writes on a drive with 8 dispatcher threads and lists it meanwhile.
fn held_copies(how: &str, count: usize) {
    let Some(mut fx) = probe_host(&[]) else {
        return;
    };
    let source = Source::new();
    fx.rule(&format!("write 1 {count} {how}"));
    let mut copies = Vec::new();
    let mut lines = Vec::new();
    let list = |root: PathBuf| {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let began = Instant::now();
            let said = format!("{:?}", fs::read_dir(&root).map(Iterator::count));
            let _ = tx.send(format!("{said} after {:?}", began.elapsed()));
        });
        rx
    };
    for n in 0..count {
        let from = source.file(&format!("t{n}.bin"), SMALL);
        copies.push(start(Program::CopyFileEx, false, &from, &fx.root));
        let held = fx.wait_held(n + 1);
        if n + 2 >= count || !held {
            let listing = list(fx.root.clone());
            let said = answer(&listing, 5);
            lines.push(format!("{} held ({held}): list: {said}", n + 1));
            if said.starts_with("still running") {
                lines.push(format!("the same listing later: {}", answer(&listing, 90)));
            }
        }
        if !held {
            break;
        }
    }
    fx.release("0");
    for (n, copy) in copies.iter().enumerate() {
        lines.push(format!("copy {n}: {}", answer(copy, 30)));
    }
    report(&format!("writes held with `{how}`, 8 threads"), &lines);
}

#[test]
fn measure_a_cancel_while_a_write_is_held() {
    cancel_copyfileex("last write held, then succeeds", &format!("{BIG}"), "0");
    cancel_copyfileex(
        "last write held, then STATUS_CANCELLED",
        &format!("{BIG}"),
        "c0000120",
    );
    cancel_copyfileex("first write held, then succeeds", "1", "0");
    kill_robocopy();
}

fn cancel_copyfileex(title: &str, min_end: &str, status: &str) {
    let Some(mut fx) = probe_host(&[]) else {
        return;
    };
    let source = Source::new();
    let from = source.file("cancel.bin", BIG);
    fx.rule(&format!("write {min_end} 1 park"));
    let cancel = Arc::new(AtomicI32::new(0));
    let (tx, rx) = channel();
    let (src, dst) = (wide(&from), wide(&fx.p("cancel.bin")));
    let flag = cancel.clone();
    let copy = std::thread::spawn(move || {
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
        let said = if ok != 0 { "ok".into() } else { last_error() };
        let _ = tx.send(said);
    });
    let mut lines = vec![format!("held: {}", fx.wait_held(1))];
    cancel.store(1, Ordering::SeqCst);
    // SAFETY: the thread handle is valid until the handle is dropped.
    let aborted = unsafe { CancelSynchronousIo(copy.as_raw_handle()) };
    lines.push(format!("CancelSynchronousIo: {aborted}"));
    lines.push(format!("3 s after the cancel: {}", answer(&rx, 3)));
    lines.push(format!("the drive holds {} call(s)", fx.held()));
    fx.release(status);
    lines.push(format!("after release: {}", answer(&rx, 30)));
    lines.push(state(&fx.p("cancel.bin"), &from));
    lines.extend(fx.log());
    report(&format!("CopyFileEx cancelled: {title}"), &lines);
}

fn kill_robocopy() {
    let Some(mut fx) = probe_host(&[]) else {
        return;
    };
    let source = Source::new();
    let from = source.file("killed.bin", BIG);
    fx.rule(&format!("write {BIG} 1 park"));
    let mut child = robocopy(false, &from, &fx.root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut lines = vec![format!("held: {}", fx.wait_held(1))];
    lines.push(format!("kill: {:?}", child.kill()));
    std::thread::sleep(Duration::from_secs(5));
    lines.push(format!("5 s later: {:?}", child.try_wait()));
    lines.extend(fx.log());
    fx.release("0");
    std::thread::sleep(Duration::from_secs(2));
    lines.push(format!("after release: {:?}", child.try_wait()));
    lines.push(state(&fx.p("killed.bin"), &from));
    lines.extend(fx.log());
    report("robocopy killed while its last write is held", &lines);
}

#[test]
fn measure_what_explorer_shows() {
    if !powershell_fast_enough() {
        return;
    }
    // the statuses a held write could be failed with
    for status in [
        "c00000a3", "c00000b5", "c0000120", "c0000240", "c000020c", "c000009c", "c00000c4",
        "c0000185", "c000007f",
    ] {
        let Some(mut fx) = probe_host(&[]) else {
            return;
        };
        let source = Source::new();
        let from = source.file("plain.bin", BIG);
        fx.rule(&format!("write {BIG} 1 fail {status}"));
        let plain = answer(&start(Program::CopyFileEx, false, &from, &fx.root), 30);
        let from = source.file("shown.bin", BIG);
        fx.rule(&format!("write {BIG} 1 fail {status}"));
        let (pid, rx) = shell_op(&from, &fx.root, false, WITH_UI);
        std::thread::sleep(Duration::from_secs(4));
        let mut lines = vec![format!("CopyFileEx: {plain}")];
        lines.extend(windows_of(pid));
        lines.push(format!("shell: {}", answer(&rx, 15)));
        lines.push(state(&fx.p("shown.bin"), &from));
        report(&format!("status {status} on the last write"), &lines);
    }
    cancel_in_the_window("last write held", &format!("{BIG}"));
    cancel_in_the_window("first write held", "1");
}

/// Presses "Cancel" in the shell's progress window while a write is held.
fn cancel_in_the_window(title: &str, min_end: &str) {
    let Some(mut fx) = probe_host(&[]) else {
        return;
    };
    let source = Source::new();
    let from = source.file("window.bin", BIG);
    fx.rule(&format!("write {min_end} 1 park"));
    let (pid, rx) = shell_op(&from, &fx.root, false, WITH_UI);
    let mut lines = vec![format!("held: {}", fx.wait_held(1))];
    std::thread::sleep(Duration::from_secs(6));
    lines.extend(windows_of(pid));
    lines.push(format!("5 s after: {}", answer(&rx, 5)));
    lines.extend(windows_of(pid));
    lines.push(format!("the drive holds {} call(s)", fx.held()));
    lines.extend(fx.log());
    fx.release("0");
    lines.push(format!("after release: {}", answer(&rx, 30)));
    lines.push(state(&fx.p("window.bin"), &from));
    lines.extend(fx.log());
    report(&format!("Cancel in the shell window: {title}"), &lines);
}
