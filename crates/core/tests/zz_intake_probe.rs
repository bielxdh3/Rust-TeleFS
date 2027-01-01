//! Temporary measurement (removed before the branch is done): the cost of taking in small files
//! on a drive that already holds tens of thousands. Runs on this tree and on v1.0.1; the lines
//! marked NEW are deleted for the latter.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use telefs_core::storage::MemoryStorage;
use telefs_core::volume::{Volume, VolumeConfig};

type Vol = Volume<MemoryStorage>;

const PUBLISHED: usize = 12_000;
const PENDING: usize = 8_000;
const BATCH: usize = 2_000;

fn content(seed: usize) -> Vec<u8> {
    let len = 4096 + (seed % 97) * 100;
    (seed as u64 + 1).to_le_bytes().repeat(len / 8)
}

#[derive(Default)]
struct Times(Vec<(&'static str, Duration, Duration)>);

impl Times {
    fn add<R>(&mut self, name: &'static str, f: impl FnOnce() -> R) -> R {
        let at = Instant::now();
        let out = f();
        self.note(name, at.elapsed());
        out
    }

    fn note(&mut self, name: &'static str, took: Duration) {
        match self.0.iter_mut().find(|e| e.0 == name) {
            Some(e) => {
                e.1 += took;
                e.2 = e.2.max(took);
            }
            None => self.0.push((name, took, took)),
        }
    }

    fn print(&self, phase: &str, files: usize, wall: Duration) {
        let mut line = format!(
            "PROBE {phase}: {files} files in {} ms, {} us/file;",
            wall.as_millis(),
            wall.as_micros() / files as u128
        );
        for (name, sum, max) in &self.0 {
            line += &format!(
                " {name}={}us(max {}ms)",
                sum.as_micros() / files as u128,
                max.as_millis()
            );
        }
        eprintln!("{line}");
    }
}

/// What the mounted drive does for one file Explorer writes.
async fn put(vol: &Vol, path: &str, data: &[u8], t: &mut Times) {
    let exists = t.add("stat", || vol.stat(path).is_ok());
    let h = if exists {
        let h = t.add("open", || vol.open_file(path)).unwrap();
        let at = Instant::now();
        vol.truncate(h, 0).await.unwrap();
        t.note("truncate", at.elapsed());
        h
    } else {
        t.add("create", || vol.create(path)).unwrap()
    };
    let at = Instant::now();
    vol.write(h, 0, data).await.unwrap();
    t.note("write", at.elapsed());
    // data only in RAM: the flush reports that, as it does on the mounted drive
    let _ = t.add("flush", || vol.flush(h));
    t.add("close", || vol.close(h)).unwrap();
}

async fn copy(vol: &Vol, phase: &str, dir: &str, seed: usize) {
    let mut t = Times::default();
    let started = Instant::now();
    for i in 0..BATCH {
        put(
            vol,
            &format!("{dir}/f{i:05}.bin"),
            &content(seed + i),
            &mut t,
        )
        .await;
    }
    t.print(phase, BATCH, started.elapsed());
}

fn scan(vol: &Vol, phase: &str, dir: &str) {
    let mut t = Times::default();
    let started = Instant::now();
    for i in 0..BATCH {
        t.add("stat", || vol.stat(&format!("{dir}/f{i:05}.bin")))
            .unwrap();
    }
    t.print(phase, BATCH, started.elapsed());
}

fn poll_costs(vol: &Vol, phase: &str) {
    let mut t = Times::default();
    let started = Instant::now();
    t.add("stats", || vol.stats()).unwrap();
    t.add("progress_full", || vol.upload_progress(0)).unwrap();
    t.add("window", || vol.upload_progress_window(0, None, 0, 0, 200)) //NEW
        .unwrap(); //NEW
    t.print(phase, 1, started.elapsed());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn intake_probe() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = VolumeConfig {
        memory_staging: true,
        staging_limit: Some(1 << 30),
        stall_timeout: Duration::from_secs(120),
        ..VolumeConfig::default()
    };
    let storage = Arc::new(MemoryStorage::new());
    let vol = Volume::open(&dir.path().join("vol"), storage, cfg).unwrap();
    for d in ["/old", "/queue", "/new", "/again"] {
        vol.mkdir(d).unwrap();
    }

    let mut t = Times::default();
    let started = Instant::now();
    for i in 0..PUBLISHED {
        put(&vol, &format!("/old/f{i:05}.bin"), &content(i), &mut t).await;
    }
    t.print("fill-published-intake", PUBLISHED, started.elapsed());
    let started = Instant::now();
    vol.run_uploads(8).await.unwrap();
    Times::default().print("fill-published-upload", PUBLISHED, started.elapsed());

    copy(&vol, "empty-queue new files", "/new", 1_000_000).await;

    let mut t = Times::default();
    let started = Instant::now();
    for i in 0..PENDING {
        let path = format!("/queue/f{i:05}.bin");
        put(&vol, &path, &content(2_000_000 + i), &mut t).await;
    }
    t.print("queue-building", PENDING, started.elapsed());

    copy(&vol, "10k-queued new files", "/queue", 3_000_000).await;
    scan(&vol, "conflict scan, pending folder", "/new");
    scan(&vol, "conflict scan, published folder", "/old");
    copy(&vol, "10k-queued overwrite pending", "/new", 1_000_000).await;
    poll_costs(&vol, "one UI poll, 10k queued");

    // the owner's case: the same files copied again while the queue drains and the screen polls
    let stop = Arc::new(AtomicBool::new(false));
    let uploader = {
        let (vol, stop) = (vol.clone(), stop.clone());
        tokio::spawn(async move {
            while !stop.load(Ordering::SeqCst) {
                vol.run_uploads(8).await.unwrap();
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
    };
    copy(&vol, "uploading: copies of published files", "/again", 0).await;
    copy(&vol, "uploading: overwrite published", "/old", 0).await;
    scan(&vol, "uploading: conflict scan", "/old");

    let poller = {
        let (vol, stop) = (vol.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                poll_costs(&vol, "poll while uploading");
                std::thread::sleep(Duration::from_secs(1));
            }
        })
    };
    copy(&vol, "uploading+polling: new files", "/again", 4_000_000).await;
    eprintln!("PROBE stats at end: {:?}", vol.stats().unwrap().queue);
    stop.store(true, Ordering::SeqCst);
    poller.join().unwrap();
    uploader.abort();
}
