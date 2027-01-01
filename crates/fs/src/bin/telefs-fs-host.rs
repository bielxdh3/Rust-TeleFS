//! Serves an in-memory volume at a DIRECTORY mount point for integration tests.
//!
//! `--direct 1` turns direct upload on. `gate` and `ungate` hold and release the remote's uploads,
//! `fail` makes every later upload fail, `remove <path>` deletes a file as the app's cancel does.
//!
//! With `--probe 1` every callback is logged, and rules can hold or fail it:
//! `rule <op> <min_end> <count> fail <hex status>|park|defer` (`count` matches of `op` whose write
//! ends at or after `min_end`), `release <hex status>`, `held` (answers `HELD <n>`), `clear`,
//! `mark <text>`, `log` (answers `LOG <line>`s, then `LOGEND`).
//!
//! Usage: `telefs-fs-host --mount <dir> --state <dir> [--part-size N] [--drain-ms N] [--staging N]`
//! (`--staging` caps the write queue, so files larger than it stream out while they are copied in.)
//! Stdout: `READY`, `UPLOADS <n>`, `LISTINGS <n>`, `BLOCKED`, `BYE drained=<bool> left=<n>`. Stdin: `uploads`, `listings`, `block`, `quit`
//! (EOF counts as `quit`). The process always exits within `host::WATCHDOG`.
//! This process never touches its own mount point.

#[cfg(not(windows))]
fn main() {
    eprintln!("telefs-fs-host is Windows-only");
}

#[cfg(windows)]
fn main() {
    host::run();
}

#[cfg(windows)]
mod host {
    use std::io::{BufRead, Write};
    use std::path::PathBuf;
    use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
    use std::time::{Duration, Instant};
    use telefs_core::queue::QueueConfig;
    use telefs_core::storage::{Fault, MemoryStorage, Op};
    use telefs_core::volume::{Volume, VolumeConfig};
    use telefs_fs::host::{self, Command, Watchdog};
    use telefs_fs::pending::Pending;
    use telefs_fs::probe::{Call, Probe, Reply};
    use telefs_fs::{Mount, MountOptions};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};

    struct Args {
        mount: String,
        state: PathBuf,
        part_size: u64,
        drain: Duration,
        staging: Option<u64>,
        memory_staging: bool,
        /// Pace uploads to this many bytes per second (a slow network); 0 = unlimited.
        upload_rate: u64,
        /// Turn the recycle bin on; while this file exists its folder is not in the drive.
        hide_trash: Option<PathBuf>,
        probe: bool,
        direct: bool,
        /// Hard limit on this host's lifetime.
        watchdog: Duration,
        /// `VolumeParams.IrpTimeout`; 0 keeps WinFsp's default.
        irp_timeout_ms: u32,
        threads: u32,
    }

    fn parse_args() -> Result<Args, String> {
        let (mut mount, mut state, mut part_size, mut drain_ms, mut staging) =
            (None, None, 1u64 << 20, 10_000u64, None);
        let mut memory_staging = false;
        let mut upload_rate = 0u64;
        let mut hide_trash = None;
        let mut probe = false;
        let mut direct = false;
        let mut watchdog = host::WATCHDOG;
        // Minimum the driver accepts: a dead server is given up on after a minute.
        let mut irp_timeout_ms = 60_000u32;
        let mut threads = MountOptions::default().threads;
        let mut it = std::env::args().skip(1);
        while let Some(k) = it.next() {
            let v = it.next().ok_or(format!("missing value for {k}"))?;
            match k.as_str() {
                "--mount" => mount = Some(v),
                "--state" => state = Some(PathBuf::from(v)),
                "--part-size" => part_size = v.parse().map_err(|_| "bad --part-size")?,
                "--drain-ms" => drain_ms = v.parse().map_err(|_| "bad --drain-ms")?,
                "--staging" => staging = Some(v.parse().map_err(|_| "bad --staging")?),
                "--memory-staging" => memory_staging = v == "1",
                "--upload-rate" => upload_rate = v.parse().map_err(|_| "bad --upload-rate")?,
                "--hide-trash" => hide_trash = Some(PathBuf::from(v)),
                "--probe" => probe = v == "1",
                "--direct" => direct = v == "1",
                "--watchdog-secs" => {
                    watchdog = Duration::from_secs(v.parse().map_err(|_| "bad --watchdog-secs")?);
                }
                "--irp-timeout-ms" => {
                    irp_timeout_ms = v.parse().map_err(|_| "bad --irp-timeout-ms")?;
                }
                "--threads" => threads = v.parse().map_err(|_| "bad --threads")?,
                _ => return Err(format!("unknown argument {k}")),
            }
        }
        Ok(Args {
            mount: mount.ok_or("--mount is required")?,
            state: state.ok_or("--state is required")?,
            part_size,
            drain: Duration::from_millis(drain_ms),
            staging,
            memory_staging,
            upload_rate,
            hide_trash,
            probe,
            direct,
            watchdog,
            irp_timeout_ms,
            threads,
        })
    }

    #[derive(Clone, Copy)]
    enum Action {
        Fail(i32),
        /// Hold the callback on its dispatcher thread until `release`.
        Park,
        /// Answer the write later, on `release`, with its thread free.
        Defer,
    }

    struct Rule {
        op: String,
        min_end: u64,
        left: u32,
        action: Action,
    }

    #[derive(Default)]
    struct Held {
        rules: Vec<Rule>,
        log: Vec<String>,
        parked: usize,
        /// Bumped by every release, which also says the status the parked calls answer.
        round: u64,
        status: i32,
        deferred: Vec<Pending>,
    }

    struct ProbeState {
        held: Mutex<Held>,
        released: Condvar,
        started: Instant,
    }

    impl ProbeState {
        fn lock(&self) -> MutexGuard<'_, Held> {
            self.held.lock().unwrap_or_else(PoisonError::into_inner)
        }

        fn line(&self, held: &mut Held, text: &str) {
            let ms = self.started.elapsed().as_millis();
            held.log.push(format!("{ms:>7}ms {text}"));
        }

        fn call(self: &Arc<Self>, call: &Call<'_>) -> Reply {
            let mut held = self.lock();
            let text = format!("h={:04x} {} {}", call.ctx & 0xffff, call.op, call.detail);
            self.line(&mut held, &text);
            let Some(rule) = held
                .rules
                .iter_mut()
                .find(|r| r.left > 0 && r.op == call.op && call.end >= r.min_end)
            else {
                return Reply::Serve;
            };
            rule.left -= 1;
            let action = rule.action;
            match action {
                Action::Fail(status) => {
                    self.line(&mut held, &format!("  -> failed with {status:#010x}"));
                    Reply::Fail(status)
                }
                Action::Park => {
                    self.line(&mut held, "  -> parked");
                    held.parked += 1;
                    let round = held.round;
                    while held.round == round {
                        held = self
                            .released
                            .wait(held)
                            .unwrap_or_else(PoisonError::into_inner);
                    }
                    held.parked -= 1;
                    let status = held.status;
                    self.line(&mut held, &format!("  -> released with {status:#010x}"));
                    if status == 0 {
                        Reply::Serve
                    } else {
                        Reply::Fail(status)
                    }
                }
                Action::Defer => {
                    self.line(&mut held, "  -> answer deferred");
                    let state = Arc::clone(self);
                    Reply::Defer(Box::new(move |deferred| {
                        state.lock().deferred.push(deferred);
                    }))
                }
            }
        }

        fn release(&self, status: i32) {
            let mut held = self.lock();
            held.round += 1;
            held.status = status;
            let deferred = std::mem::take(&mut held.deferred);
            let text = format!("release {status:#010x} (deferred: {})", deferred.len());
            self.line(&mut held, &text);
            drop(held);
            for one in deferred {
                one.send(status);
            }
            self.released.notify_all();
        }

        fn unpark(&self) {
            let mut held = self.lock();
            held.rules.clear();
            held.round += 1;
            held.status = 0;
            self.released.notify_all();
        }

        fn command(&self, words: &[String]) {
            let words: Vec<&str> = words.iter().map(String::as_str).collect();
            let status = |hex: &str| u32::from_str_radix(hex, 16).ok().map(|s| s as i32);
            match words.as_slice() {
                ["rule", op, min_end, count, action @ ..] => {
                    let action = match action {
                        ["fail", hex] => status(hex).map(Action::Fail),
                        ["park"] => Some(Action::Park),
                        ["defer"] => Some(Action::Defer),
                        _ => None,
                    };
                    match (min_end.parse(), count.parse(), action) {
                        (Ok(min_end), Ok(left), Some(action)) => {
                            self.lock().rules.push(Rule {
                                op: (*op).to_owned(),
                                min_end,
                                left,
                                action,
                            });
                            say("RULE");
                        }
                        _ => eprintln!("bad rule {words:?}"),
                    }
                }
                ["release", hex] => {
                    self.release(status(hex).unwrap_or(0));
                    say("RELEASED");
                }
                ["held"] => {
                    let held = self.lock();
                    say(&format!("HELD {}", held.parked + held.deferred.len()));
                }
                ["clear"] => {
                    self.lock().rules.clear();
                    say("CLEARED");
                }
                ["mark", rest @ ..] => {
                    let mut held = self.lock();
                    let text = format!("---- {}", rest.join(" "));
                    self.line(&mut held, &text);
                    say("MARKED");
                }
                ["log"] => {
                    for line in std::mem::take(&mut self.lock().log) {
                        say(&format!("LOG {line}"));
                    }
                    say("LOGEND");
                }
                _ => eprintln!("bad probe command {words:?}"),
            }
        }
    }

    /// Last resort: `exit()` can block behind the same stuck I/O, TerminateProcess cannot.
    fn hard_exit(code: u32) -> ! {
        // SAFETY: terminates the current process; nothing runs afterwards.
        unsafe { TerminateProcess(GetCurrentProcess(), code) };
        std::process::abort()
    }

    fn say(line: &str) {
        let mut o = std::io::stdout().lock();
        let _ = writeln!(o, "{line}");
        let _ = o.flush();
    }

    pub fn run() {
        let args = parse_args().unwrap_or_else(|e| {
            eprintln!("{e}");
            std::process::exit(2)
        });
        let wd = Watchdog::new(args.watchdog);
        if host::is_drive_letter_mount(&args.mount) {
            eprintln!("refusing to mount on a drive letter: use a directory");
            std::process::exit(2);
        }
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("runtime");
        let cfg = VolumeConfig {
            cache_limit: 1 << 30,
            staging_limit: args.staging,
            memory_staging: args.memory_staging,
            sparse: Some(telefs_sparse::platform()),
            part_size: args.part_size,
            queue: QueueConfig {
                retry_base: Duration::ZERO,
                max_attempts: 4,
            },
            max_remote_concurrency: 4,
            ..Default::default()
        };
        let storage = Arc::new(MemoryStorage::new());
        storage.set_throughput(args.upload_rate);
        let vol = Volume::open(&args.state.join("vol"), storage.clone(), cfg).expect("open volume");
        if let Some(marker) = args.hide_trash {
            vol.default_trash_days(30).expect("recycle bin");
            vol.set_trash_hidden_file(marker);
        }
        vol.set_direct_upload(args.direct);
        let probe = args.probe.then(|| {
            Arc::new(ProbeState {
                held: Mutex::default(),
                released: Condvar::new(),
                started: Instant::now(),
            })
        });
        let opts = MountOptions {
            mount_point: args.mount.clone(),
            drain_timeout: args.drain,
            irp_timeout_ms: (args.irp_timeout_ms > 0).then_some(args.irp_timeout_ms),
            threads: args.threads,
            probe: probe
                .clone()
                .map(|state| Probe(Arc::new(move |call: &Call<'_>| state.call(call)))),
            ..Default::default()
        };
        let mount = match Mount::start(vol.clone(), Some(rt.handle().clone()), opts) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("mount failed: {e}");
                std::process::exit(3);
            }
        };
        say("READY");

        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if tx.send(host::parse_command(&line)).is_err() {
                    return;
                }
            }
            let _ = tx.send(Command::Quit); // EOF
        });
        loop {
            match rx.recv_timeout(wd.remaining()) {
                Ok(Command::Uploads) => {
                    match rt.block_on(host::bounded_uploads(wd.remaining(), vol.run_uploads(2))) {
                        host::UploadsReply::Done(n) => say(&format!("UPLOADS {n}")),
                        host::UploadsReply::Failed(message) => {
                            say(&format!("UPLOADS_FAILED {message}"));
                        }
                        host::UploadsReply::OutOfBudget => {
                            eprintln!("uploads ran past the watchdog: unmounting");
                            break;
                        }
                    }
                }
                Ok(Command::Puts) => say(&format!("PUTS {}", storage.calls(Op::Put))),
                Ok(Command::Block) => {
                    vol.set_write_blocked(true);
                    say("BLOCKED");
                }
                Ok(Command::Listings) => say(&format!("LISTINGS {}", mount.listings_built())),
                Ok(Command::Control(words)) => {
                    match words
                        .iter()
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .as_slice()
                    {
                        ["gate"] => {
                            storage.close_gate(Op::Put);
                            say("GATED");
                        }
                        ["ungate"] => {
                            storage.open_gate(Op::Put);
                            say("OPEN");
                        }
                        ["fail"] => {
                            storage.fail_always(Op::Put, Fault::Permanent);
                            say("FAILING");
                        }
                        ["remove", path] => {
                            say(&format!("REMOVED {}", vol.delete(path).is_ok()));
                        }
                        _ => match &probe {
                            Some(probe) => probe.command(&words),
                            None => eprintln!("no probe: {words:?}"),
                        },
                    }
                }
                Ok(Command::Quit) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Ok(Command::Unknown(c)) => eprintln!("unknown command {c:?}"),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    eprintln!("watchdog expired: unmounting");
                    break;
                }
            }
        }
        // Parked calls would keep the dispatcher from stopping. Deferred answers stay pending:
        // the unmount has to cope with them.
        if let Some(probe) = &probe {
            probe.unpark();
        }
        // Unmount on a helper thread so a stuck StopDispatcher cannot keep this process alive.
        let (dtx, drx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut mount = mount;
            let _ = dtx.send(mount.unmount());
        });
        match drx.recv_timeout(host::UNMOUNT_DEADLINE) {
            Ok(rep) => {
                say(&host::format_bye(rep.drained, rep.open_handles_left));
                hard_exit(0);
            }
            Err(_) => {
                eprintln!("unmount did not finish: terminating");
                hard_exit(4);
            }
        }
    }
}
