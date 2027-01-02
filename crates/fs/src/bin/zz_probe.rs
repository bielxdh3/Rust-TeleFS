//! TEMPORARY intake probe: `zz_probe host <mount> <state>` serves a volume with a slow remote and
//! a running uploader; `zz_probe client <host-exe>` drives it the way Explorer does.
#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    probe::main();
}

#[cfg(windows)]
mod probe {
    use std::io::{BufRead, BufReader, Write};
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use telefs_core::storage::{MemoryStorage, Op};
    use telefs_core::volume::{Volume, VolumeConfig};
    use telefs_fs::{Mount, MountOptions};
    use windows_sys::Win32::UI::Shell::{FO_COPY, SHFILEOPSTRUCTW, SHFileOperationW};

    const FILES: usize = 4000;
    const SIZE: usize = 20 * 1024;

    fn say(line: String) {
        println!("{line}");
        let _ = std::io::stdout().flush();
    }

    pub fn main() {
        let args: Vec<String> = std::env::args().collect();
        match args[1].as_str() {
            "host" => host(&args[2], Path::new(&args[3])),
            _ => client(&args[2]),
        }
    }

    fn host(mount_point: &str, state: &Path) {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .unwrap();
        let storage = Arc::new(MemoryStorage::new());
        storage.set_latency(Duration::from_millis(300));
        let cfg = VolumeConfig {
            memory_staging: true,
            staging_limit: Some(1 << 30),
            sparse: Some(telefs_sparse::platform()),
            max_remote_concurrency: 8,
            ..Default::default()
        };
        let vol = Volume::open(&state.join("vol"), storage.clone(), cfg).unwrap();
        let opts = MountOptions {
            mount_point: mount_point.to_owned(),
            drain_timeout: Duration::from_secs(1),
            ..Default::default()
        };
        let mut mount = Mount::start(vol.clone(), Some(rt.handle().clone()), opts).unwrap();
        let uploader = vol.clone();
        rt.spawn(async move {
            loop {
                if let Err(e) = uploader.run_uploads(8).await {
                    eprintln!("uploads: {e}");
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        });
        // what a screen asks every second
        let polled = vol.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let start = Instant::now();
                let _ = polled.stats();
                let _ = polled.upload_progress_window(0, None, 0, 0, 200); //NEW
                //OLD let _ = polled.upload_progress(0);
                let took = start.elapsed();
                if took > Duration::from_millis(500) {
                    eprintln!("slow poll: {} ms", took.as_millis());
                }
            }
        });
        say("READY".into());
        for line in std::io::stdin().lock().lines() {
            match line.unwrap_or_default().trim() {
                "stall" => storage.close_gate(Op::Put),
                "resume" => storage.open_gate(Op::Put),
                "stats" => {
                    let s = vol.stats().unwrap();
                    say(format!(
                        "queued={} uploading={} ram_mb={} puts={} durable={} fsync={}",
                        s.queue.queued,
                        s.queue.uploading,
                        vol.memory_staging_stats().0 >> 20,
                        storage.calls(Op::Put),
                        vol.sync_counters().durable_commits,
                        vol.sync_counters().file_fsyncs
                    ));
                    continue;
                }
                _ => break,
            }
            say("OK".into());
        }
        let _ = mount.unmount();
        std::process::exit(0);
    }

    fn shell_copy(from: &Path, into: &Path) -> i32 {
        // `from\*` copies the files themselves into `into`; both lists end with two NULs
        let wide = |s: String| -> Vec<u16> { s.encode_utf16().chain([0, 0]).collect() };
        let from = wide(format!("{}\\*", from.display()));
        let into = wide(into.display().to_string());
        // SAFETY: a zeroed SHFILEOPSTRUCTW is valid, and both lists outlive the call.
        unsafe {
            let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
            op.wFunc = FO_COPY;
            op.pFrom = from.as_ptr();
            op.pTo = into.as_ptr();
            // silent, yes to all, no error UI, no folder question
            op.fFlags = 0x0004 | 0x0010 | 0x0400 | 0x0200;
            SHFileOperationW(&mut op)
        }
    }

    fn client(host_exe: &str) {
        let base = std::env::current_dir().unwrap().join("probe-run");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("state")).unwrap();
        let mnt = base.join("mnt");
        let mut child = Command::new(host_exe)
            .args([
                "host",
                mnt.to_str().unwrap(),
                base.join("state").to_str().unwrap(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut to = child.stdin.take().unwrap();
        let mut from = BufReader::new(child.stdout.take().unwrap()).lines();
        assert_eq!(from.next().unwrap().unwrap(), "READY");
        let mut ask = move |what: &str| -> String {
            writeln!(to, "{what}").unwrap();
            to.flush().unwrap();
            from.next().unwrap().unwrap()
        };

        let src = base.join("src");
        let extra = base.join("extra");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&extra).unwrap();
        let data = |i: usize| -> Vec<u8> {
            let mut d = vec![(i % 251) as u8; SIZE];
            d[..8].copy_from_slice(&(i as u64).to_le_bytes());
            d
        };
        for i in 0..FILES {
            std::fs::write(src.join(format!("file-{i:06}.bin")), data(i)).unwrap();
        }
        for i in 0..500 {
            std::fs::write(extra.join(format!("more-{i:06}.bin")), data(FILES + i)).unwrap();
        }

        // 0. a fresh drive: how fast does the buffer fill, and what does it cost in disk flushes
        let first = mnt.join("first");
        std::fs::create_dir(&first).unwrap();
        say(format!("PROBE before: {}", ask("stats")));
        let t = Instant::now();
        let code = shell_copy(&src, &first);
        say(format!(
            "PROBE first shell copy: code={code} {} us/file; {}",
            t.elapsed().as_micros() / FILES as u128,
            ask("stats")
        ));

        // 1. plain creates, to see how the cost per file grows with the folder and the queue
        let dir = mnt.join("raw");
        std::fs::create_dir(&dir).unwrap();
        let (mut create, mut write, mut close) = (Duration::ZERO, Duration::ZERO, Duration::ZERO);
        for i in 0..2000 {
            let t = Instant::now();
            let mut f = std::fs::File::create(dir.join(format!("r-{i:06}.bin"))).unwrap();
            create += t.elapsed();
            let t = Instant::now();
            f.write_all(&data(100_000 + i)).unwrap();
            write += t.elapsed();
            let t = Instant::now();
            drop(f);
            close += t.elapsed();
            if i % 1000 == 999 {
                say(format!(
                    "PROBE raw {}: create={}us write={}us close={}us {}",
                    i + 1,
                    create.as_micros() / 1000,
                    write.as_micros() / 1000,
                    close.as_micros() / 1000,
                    ask("stats")
                ));
                (create, write, close) = Default::default();
            }
        }

        let a = mnt.join("a");
        std::fs::create_dir(&a).unwrap();
        let mut copy =
            |label: &str, from: &Path, count: usize, ask: &mut dyn FnMut(&str) -> String| {
                let t = Instant::now();
                let code = shell_copy(from, &a);
                let took = t.elapsed();
                say(format!(
                    "PROBE {label}: code={code} {} ms, {} us/file, {:.2} MB/s; {}",
                    took.as_millis(),
                    took.as_micros() / count as u128,
                    (count * SIZE) as f64 / 1e6 / took.as_secs_f64(),
                    ask("stats")
                ));
            };
        copy("shell copy new", &src, FILES, &mut ask);

        let scan = |label: &str, prefix: &str| {
            let t = Instant::now();
            for i in 0..FILES {
                let _ = std::fs::metadata(a.join(format!("{prefix}-{i:06}.bin")));
            }
            say(format!(
                "PROBE {label}: {} us/name",
                t.elapsed().as_micros() / FILES as u128
            ));
        };
        scan("lookup present names", "file");
        scan("lookup absent names", "nope");
        for _ in 0..3 {
            let t = Instant::now();
            let n = std::fs::read_dir(&a).unwrap().count();
            say(format!(
                "PROBE list folder: {n} entries in {} ms",
                t.elapsed().as_millis()
            ));
        }

        copy("shell copy over existing", &src, FILES, &mut ask);

        assert_eq!(ask("stall"), "OK");
        say("PROBE remote stalled (as during a publish wait)".into());
        copy("shell copy new while stalled", &extra, 500, &mut ask);
        copy(
            "shell copy over existing while stalled",
            &src,
            FILES,
            &mut ask,
        );
        assert_eq!(ask("resume"), "OK");
        let _ = writeln!(std::io::stdout(), "PROBE done");
        drop(ask);
        let _ = child.wait();
    }
}
