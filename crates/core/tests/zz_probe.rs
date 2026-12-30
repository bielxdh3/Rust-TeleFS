//! Throwaway probe: how fast the drive accepts small files while uploads run. Always fails, to
//! print its numbers.

mod common;

use common::*;
use std::time::{Duration, Instant};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn probe_small_file_accept_rate() {
    for uploading in [false, true] {
        let mut cfg = config(32 << 20, 1 << 30);
        cfg.memory_staging = true;
        cfg.block_size = 256 << 10;
        let fx = Fx::with_config(cfg);
        fx.vol.set_bundle_limit(1 << 20);
        fx.vol.mkdir("/d").unwrap();
        let worker = fx.vol.clone();
        let uploads = tokio::spawn(async move {
            if uploading {
                loop {
                    worker.run_uploads(4).await.unwrap();
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        });
        let mut spent = [Duration::ZERO; 3];
        for i in 0..20_000u32 {
            let mut data = vec![7u8; 3000 + (i % 5000) as usize];
            data[..4].copy_from_slice(&i.to_le_bytes());
            let at = Instant::now();
            let h = fx.vol.create(&format!("/d/f{i}")).unwrap();
            spent[0] += at.elapsed();
            let at = Instant::now();
            fx.vol.write(h, 0, &data).await.unwrap();
            spent[1] += at.elapsed();
            let at = Instant::now();
            fx.vol.close(h).unwrap();
            spent[2] += at.elapsed();
            if (i + 1) % 2000 == 0 {
                let at = Instant::now();
                let listed = fx.vol.upload_progress(i64::MAX).unwrap().0.len();
                let progress = at.elapsed();
                let at = Instant::now();
                fx.vol.stats().unwrap();
                println!(
                    "PROBE uploading={uploading} files={} create/write/close us per file={:?} \
                     progress={progress:?} ({listed}) stats={:?}",
                    i + 1,
                    spent.map(|d| d.as_micros() / 2000),
                    at.elapsed()
                );
                spent = [Duration::ZERO; 3];
            }
        }
        uploads.abort();
        // what Explorer does for each file it deletes
        let commits = fx.vol.catalog_commits();
        let mut spent = [Duration::ZERO; 2];
        for i in 0..20_000u32 {
            let path = format!("/d/f{i}");
            let at = Instant::now();
            fx.vol.stat(&path).unwrap();
            spent[0] += at.elapsed();
            let at = Instant::now();
            fx.vol.delete(&path).unwrap();
            spent[1] += at.elapsed();
            if (i + 1) % 2000 == 0 {
                println!(
                    "PROBE delete uploading={uploading} files={} stat/delete us per file={:?} \
                     commits={}",
                    i + 1,
                    spent.map(|d| d.as_micros() / 2000),
                    fx.vol.catalog_commits() - commits
                );
                spent = [Duration::ZERO; 2];
            }
        }
    }
    panic!("probe: read the PROBE lines");
}
