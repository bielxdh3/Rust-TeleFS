//! Where the time goes for many tiny files: replays the calls the Windows adapter makes for
//! each copied file, then uploads them to an in-memory remote.
//! `cargo run -p telefs-core --example small_files -- [files] [ram|disk]`

use std::sync::Arc;
use std::time::{Duration, Instant};
use telefs_core::storage::MemoryStorage;
use telefs_core::volume::{Volume, VolumeConfig};

const FILE_BYTES: usize = 4 << 10;
const STEPS: [&str; 6] = ["stat", "create", "set_size", "write", "flush", "close"];

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let files: usize = args.next().and_then(|a| a.parse().ok()).unwrap_or(4000);
    let ram = args.next().is_none_or(|a| a != "disk");
    let mut dir = tempfile::tempdir().expect("temporary volume directory");
    // KEEP=1 leaves the catalog behind for query analysis.
    if std::env::var_os("KEEP").is_some() {
        dir.disable_cleanup(true);
        println!("volume: {}", dir.path().display());
    }
    let config = VolumeConfig {
        cache_limit: 10 << 30,
        staging_limit: Some(1 << 30),
        memory_staging: ram,
        ..VolumeConfig::default()
    };
    let vol = Volume::open(dir.path(), Arc::new(MemoryStorage::new()), config).expect("open");
    let data = vec![0x5a; FILE_BYTES];
    // POLL=1 asks for upload progress once a second, as the open app does.
    if std::env::var_os("POLL").is_some() {
        let vol = vol.clone();
        std::thread::spawn(move || {
            loop {
                let at = Instant::now();
                let files = vol.upload_progress(0).expect("progress").0.len();
                eprintln!(
                    "poll: {files} files in {:.0} ms",
                    at.elapsed().as_secs_f64() * 1e3
                );
                std::thread::sleep(Duration::from_secs(1));
            }
        });
    }
    let batch = (files / 4).max(1);
    println!(
        "mode={} file={FILE_BYTES} B",
        if ram { "ram" } else { "disk" }
    );
    println!("files  {}  total  (ms per file)", STEPS.join("  "));
    let mut spent = [Duration::ZERO; 6];
    for i in 0..files {
        let path = format!("/f{i:06}");
        let mut at = Instant::now();
        let mut lap = |step: usize| {
            spent[step] += at.elapsed();
            at = Instant::now();
        };
        let _ = vol.stat(&path);
        lap(0);
        let h = vol.create(&path).expect("create");
        vol.fstat(h).expect("fstat");
        lap(1);
        vol.truncate(h, FILE_BYTES as u64).await.expect("set size");
        lap(2);
        vol.write(h, 0, &data).await.expect("write");
        lap(3);
        let _ = vol.flush(h); // reports "only in RAM" in RAM mode
        lap(4);
        vol.close(h).expect("close");
        lap(5);
        if (i + 1) % batch == 0 {
            report(&format!("{:>6}", i + 1), &spent, batch);
            spent = [Duration::ZERO; 6];
        }
    }
    let timed = |label: &str, started: Instant| {
        println!("{label}: {:.1} ms", started.elapsed().as_secs_f64() * 1e3);
    };
    let at = Instant::now();
    vol.stats().expect("stats");
    timed("stats() with every job queued", at);
    let at = Instant::now();
    vol.upload_progress(0).expect("progress");
    timed("upload_progress() with every job queued", at);
    for _ in 0..4 {
        let at = Instant::now();
        for _ in 0..batch.min(250) {
            vol.process_next().await.expect("upload");
        }
        println!(
            "upload {} files: {:.2} ms per file",
            batch.min(250),
            at.elapsed().as_secs_f64() * 1e3 / batch.min(250) as f64
        );
    }
}

fn report(label: &str, spent: &[Duration; 6], n: usize) {
    let ms = |d: Duration| d.as_secs_f64() * 1e3 / n as f64;
    let cells: Vec<String> = spent.iter().map(|d| format!("{:7.3}", ms(*d))).collect();
    println!(
        "{label} {}  {:7.3}",
        cells.join(" "),
        ms(spent.iter().sum())
    );
}
