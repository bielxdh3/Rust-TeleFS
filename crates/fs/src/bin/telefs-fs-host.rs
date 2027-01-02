//! Serves an in-memory volume at a DIRECTORY mount point for integration tests.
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
    use std::sync::Arc;
    use std::sync::mpsc;
    use std::time::Duration;
    use telefs_core::queue::QueueConfig;
    use telefs_core::storage::MemoryStorage;
    use telefs_core::volume::{Volume, VolumeConfig};
    use telefs_fs::host::{self, Command, Watchdog};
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
    }

    fn parse_args() -> Result<Args, String> {
        let (mut mount, mut state, mut part_size, mut drain_ms, mut staging) =
            (None, None, 1u64 << 20, 10_000u64, None);
        let mut memory_staging = false;
        let mut upload_rate = 0u64;
        let mut hide_trash = None;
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
        })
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
        let wd = Watchdog::new(host::WATCHDOG);
        let args = parse_args().unwrap_or_else(|e| {
            eprintln!("{e}");
            std::process::exit(2)
        });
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
        let opts = MountOptions {
            mount_point: args.mount.clone(),
            drain_timeout: args.drain,
            // Minimum the driver accepts: a dead server is given up on after a minute.
            irp_timeout_ms: Some(60_000),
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
                Ok(Command::Puts) => {
                    say(&format!(
                        "PUTS {}",
                        storage.calls(telefs_core::storage::Op::Put)
                    ));
                }
                Ok(Command::Block) => {
                    vol.set_write_blocked(true);
                    say("BLOCKED");
                }
                Ok(Command::Listings) => say(&format!("LISTINGS {}", mount.listings_built())),
                Ok(Command::Quit) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Ok(Command::Unknown(c)) => eprintln!("unknown command {c:?}"),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    eprintln!("watchdog expired: unmounting");
                    break;
                }
            }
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
