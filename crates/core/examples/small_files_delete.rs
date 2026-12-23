//! Delete, list and stat with a large upload queue: idle, while uploading, and while the app
//! also asks for progress once a second.
//! `cargo run -p telefs-core --example small_files_delete -- [files]`

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use telefs_core::storage::MemoryStorage;
use telefs_core::volume::{Volume, VolumeConfig};

const SAMPLE: usize = 1000;

/// The file count asked for on the command line.
fn file_count(arg: Option<String>) -> Result<usize, String> {
    let files = arg
        .and_then(|a| a.parse().ok())
        .unwrap_or(9000 + 3 * SAMPLE);
    // each of the three phases deletes its own sample
    if files < 3 * SAMPLE {
        return Err(format!(
            "at least {} files are needed, got {files}",
            3 * SAMPLE
        ));
    }
    Ok(files)
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() {
    let files = match file_count(std::env::args().nth(1)) {
        Ok(files) => files,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    let dir = tempfile::tempdir().expect("temporary volume directory");
    let config = VolumeConfig {
        cache_limit: 10 << 30,
        staging_limit: Some(1 << 30),
        memory_staging: true,
        ..VolumeConfig::default()
    };
    let vol = Volume::open(dir.path(), Arc::new(MemoryStorage::new()), config).expect("open");
    let path = |i: usize| format!("/d{}/f{i:06}", i % 3);
    for d in 0..3 {
        vol.mkdir(&format!("/d{d}")).expect("mkdir");
    }
    for i in 0..files {
        let h = vol.create(&path(i)).expect("create");
        vol.write(h, 0, &[0x5a; 4096]).await.expect("write");
        vol.close(h).expect("close");
    }
    let stop = Arc::new(AtomicBool::new(false));
    let mut next = 0;
    let mut background = Vec::new();
    for label in ["idle", "while uploading", "uploading and polled"] {
        match label {
            "while uploading" => {
                for _ in 0..2 {
                    let (vol, stop) = (vol.clone(), stop.clone());
                    background.push(tokio::spawn(async move {
                        while !stop.load(Ordering::Relaxed) {
                            vol.process_next().await.expect("upload");
                        }
                    }));
                }
            }
            "uploading and polled" => {
                let (vol, stop) = (vol.clone(), stop.clone());
                background.push(tokio::task::spawn_blocking(move || {
                    while !stop.load(Ordering::Relaxed) {
                        vol.upload_progress(0).expect("progress");
                        std::thread::sleep(Duration::from_secs(1));
                    }
                }));
            }
            _ => {}
        }
        let at = Instant::now();
        let listed = vol.list("/d0").expect("list").len();
        let list = at.elapsed();
        // from the far end of the queue, which the uploader reaches last
        let ids: Vec<usize> = (files - next - SAMPLE..files - next).collect();
        next += SAMPLE;
        let at = Instant::now();
        for &i in &ids {
            vol.stat(&path(i)).expect("stat");
        }
        let stat = at.elapsed();
        let at = Instant::now();
        for &i in &ids {
            vol.delete(&path(i)).expect("delete");
        }
        let delete = at.elapsed();
        println!(
            "{label:22} list of {listed}: {:6.1} ms | stat {:6.3} ms/file | delete {:6.3} ms/file",
            list.as_secs_f64() * 1e3,
            stat.as_secs_f64() * 1e3 / SAMPLE as f64,
            delete.as_secs_f64() * 1e3 / SAMPLE as f64,
        );
    }
    stop.store(true, Ordering::Relaxed);
    for task in background {
        task.await.expect("background task");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_count_too_small_for_the_three_samples_is_refused() {
        let message = file_count(Some("2999".into())).unwrap_err();
        assert!(message.contains("3000"), "{message}");
        assert_eq!(file_count(Some("3000".into())), Ok(3000));
        assert_eq!(file_count(None), Ok(12000));
    }
}
