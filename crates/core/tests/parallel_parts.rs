//! Several parts of one file upload at once (a part at a time left the link idle between parts),
//! within the remote concurrency, and a delete aborts every one of them.

mod common;

use common::*;
use std::time::Duration;
use telefs_core::storage::Op;

/// A RAM-buffered volume that holds `parts` complete parts of 1024 bytes (blocks of 256).
fn config_for(parts: u64, concurrency: usize) -> telefs_core::volume::VolumeConfig {
    let mut cfg = config(1024, 1 << 20);
    cfg.staging_limit = Some(parts * 1024);
    cfg.memory_staging = true;
    cfg.max_remote_concurrency = concurrency;
    cfg.stall_timeout = Duration::from_secs(30);
    cfg
}

fn bytes(at: u64, len: usize) -> Vec<u8> {
    (at..at + len as u64).map(|p| (p % 251) as u8).collect()
}

/// Writes `total` bytes of `/copy` in 256-byte chunks.
fn spawn_writer(fx: &Fx, total: u64) -> tokio::task::JoinHandle<telefs_core::error::Result<()>> {
    let vol = fx.vol.clone();
    tokio::spawn(async move {
        let h = vol.create("/copy").unwrap();
        for i in 0..total / 256 {
            vol.write(h, i * 256, &bytes(i * 256, 256)).await?;
        }
        vol.close(h)
    })
}

/// Eight upload connections need eight parts in flight (8 x 16 chunks of 512 KiB).
#[test]
fn the_default_keeps_eight_parts_in_flight() {
    assert_eq!(
        telefs_core::volume::VolumeConfig::default().max_remote_concurrency,
        8
    );
}

#[tokio::test]
async fn parts_of_one_file_upload_in_parallel_up_to_the_concurrency() {
    let fx = Fx::with_config(config_for(8, 4));
    fx.storage.close_gate(Op::Put);
    let writer = spawn_writer(&fx, 16 * 1024);
    wait_until(|| fx.storage.max_in_flight(Op::Put) >= 4).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        fx.storage.max_in_flight(Op::Put),
        4,
        "more than the concurrency"
    );
    fx.storage.open_gate(Op::Put);
    writer.await.unwrap().unwrap();
    fx.upload_all().await;
    assert!(fx.storage.max_in_flight(Op::Put) <= 4);
}

#[tokio::test]
async fn a_lower_concurrency_is_respected() {
    let fx = Fx::with_config(config_for(8, 2));
    fx.storage.close_gate(Op::Put);
    let writer = spawn_writer(&fx, 16 * 1024);
    wait_until(|| fx.storage.max_in_flight(Op::Put) >= 2).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(fx.storage.max_in_flight(Op::Put), 2);
    fx.storage.open_gate(Op::Put);
    writer.await.unwrap().unwrap();
}

#[tokio::test]
async fn deleting_the_file_aborts_every_part_in_flight_and_sends_nothing_more() {
    let fx = Fx::with_config(config_for(8, 4));
    fx.storage.close_gate(Op::Put);
    let writer = spawn_writer(&fx, 16 * 1024);
    wait_until(|| fx.storage.max_in_flight(Op::Put) >= 4).await;
    let started = std::time::Instant::now();
    fx.vol.delete("/copy").unwrap();
    let done = tokio::time::timeout(Duration::from_secs(2), writer).await;
    assert!(
        done.is_ok(),
        "the blocked writer was not released by the delete"
    );
    assert!(started.elapsed() < Duration::from_secs(1));
    let puts = fx.storage.calls(Op::Put);
    fx.storage.open_gate(Op::Put);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        fx.storage.calls(Op::Put),
        puts,
        "parts were sent after the delete"
    );
    assert_eq!(
        fx.storage.part_count(),
        0,
        "a part of the deleted file was stored"
    );
}

#[tokio::test]
async fn parallel_parts_still_make_the_exact_file() {
    let fx = Fx::with_config(config_for(8, 4));
    let total = 12 * 1024u64;
    spawn_writer(&fx, total).await.unwrap().unwrap();
    fx.upload_all().await;
    let h = fx.vol.open_file("/copy").unwrap();
    let got = fx.vol.read(h, 0, total as usize + 10).await.unwrap();
    assert_eq!(got, bytes(0, total as usize));
}

#[tokio::test]
async fn reads_of_other_files_are_not_starved_by_parts_in_flight() {
    let mut cfg = config_for(8, 4);
    cfg.read_cache = false;
    let fx = Fx::with_config(cfg);
    let old = bytes(7, 3000);
    fx.put_file("/old", &old).await;
    fx.upload_all().await;
    let gets = fx.storage.calls(Op::Get);
    fx.storage.close_gate(Op::Put);
    let writer = spawn_writer(&fx, 16 * 1024);
    wait_until(|| fx.storage.max_in_flight(Op::Put) >= 4).await;
    // every part upload is stuck on the network: a read must still get through at once
    let h = fx.vol.open_file("/old").unwrap();
    let read = tokio::time::timeout(Duration::from_secs(2), fx.vol.read(h, 0, 3000)).await;
    fx.storage.open_gate(Op::Put);
    assert_eq!(
        read.expect("the read waited for the part uploads").unwrap(),
        old
    );
    assert!(
        fx.storage.calls(Op::Get) > gets,
        "the read did not go to the remote"
    );
    writer.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_finished_part_makes_room_for_the_next_one_without_waiting_for_the_others() {
    let fx = Fx::with_config(config_for(8, 4));
    fx.storage.hold_each(Op::Put);
    let writer = spawn_writer(&fx, 16 * 1024);
    wait_until(|| fx.storage.calls(Op::Put) >= 4).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(fx.storage.calls(Op::Put), 4);
    // one part done, three still on the network: the next complete part goes out at once
    fx.storage.let_through(Op::Put, 1);
    let next = tokio::time::timeout(
        Duration::from_secs(2),
        wait_until(|| fx.storage.calls(Op::Put) >= 5),
    )
    .await;
    fx.storage.let_through(Op::Put, 1000);
    assert!(
        next.is_ok(),
        "the link idled until every part of the batch was done"
    );
    writer.await.unwrap().unwrap();
    fx.upload_all().await;
    let h = fx.vol.open_file("/copy").unwrap();
    assert_eq!(
        fx.vol.read(h, 0, 16 * 1024).await.unwrap(),
        bytes(0, 16 * 1024)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ready_parts_fill_newly_available_slots_without_artificial_spacing() {
    // Once the initial part duration is known, each completed batch should release its slots to
    // the next ready parts immediately instead of pacing starts against an average duration.
    let fx = Fx::with_config(config_for(8, 4));
    fx.storage.set_latency(Duration::from_millis(400));
    let writer = spawn_writer(&fx, 32 * 1024);
    let began = std::time::Instant::now();
    let mut starts = Vec::new();
    let mut seen = 0;
    while !writer.is_finished() {
        let now = fx.storage.calls(Op::Put);
        for _ in seen..now {
            starts.push(began.elapsed());
        }
        seen = now;
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    writer.await.unwrap().unwrap();
    // the first parts start together: nothing was measured yet
    let later: Vec<Duration> = starts
        .into_iter()
        .filter(|t| *t > Duration::from_millis(1000))
        .collect();
    assert!(
        later.len() >= 8,
        "too few parts after the first round: {later:?}"
    );
    // The sampling above may lag under load, so use a generous bound around each four-part batch.
    let batches = later
        .windows(4)
        .filter(|window| window[3] - window[0] < Duration::from_millis(100))
        .count();
    assert!(
        batches >= 2,
        "ready parts were artificially spaced instead of filling slots: {later:?}"
    );
    fx.storage.set_latency(Duration::ZERO);
    fx.upload_all().await;
    let h = fx.vol.open_file("/copy").unwrap();
    assert_eq!(
        fx.vol.read(h, 0, 32 * 1024).await.unwrap(),
        bytes(0, 32 * 1024)
    );
}

#[tokio::test]
async fn stopping_part_uploads_ends_the_parts_a_writer_left_on_the_network() {
    let fx = Fx::with_config(config_for(8, 4));
    fx.storage.hold_each(Op::Put);
    let writer = spawn_writer(&fx, 16 * 1024);
    wait_until(|| fx.storage.calls(Op::Put) >= 4).await;
    // one part done: the writer goes on while three parts stay on the network without it
    fx.storage.let_through(Op::Put, 1);
    wait_until(|| fx.storage.calls(Op::Put) >= 5).await;
    writer.abort(); // the drive is unmounted: no writer any more
    let _ = writer.await;
    let stored = fx.storage.part_count();
    let started = std::time::Instant::now();
    tokio::time::timeout(
        Duration::from_secs(2),
        fx.vol.stop_part_uploads(Duration::from_millis(100)),
    )
    .await
    .expect("stopping the parts in flight hung");
    assert!(started.elapsed() < Duration::from_secs(1));
    let puts = fx.storage.calls(Op::Put);
    fx.storage.let_through(Op::Put, 1000);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        fx.storage.calls(Op::Put),
        puts,
        "a part started after the stop"
    );
    assert_eq!(
        fx.storage.part_count(),
        stored,
        "a stopped part still reached the remote"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_queue_uploader_joins_the_parts_a_finished_copy_left_on_the_network() {
    let fx = Fx::with_config(config_for(8, 4));
    fx.storage.hold_each(Op::Put);
    let writer = spawn_writer(&fx, 9 * 1024);
    wait_until(|| fx.storage.calls(Op::Put) >= 4).await;
    fx.storage.let_through(Op::Put, 1);
    writer.await.unwrap().unwrap(); // the copy is done; three of its parts are still sending
    let puts = fx.storage.calls(Op::Put);
    let vol = fx.vol.clone();
    let uploader = tokio::spawn(async move { vol.run_uploads(1).await });
    let joined = tokio::time::timeout(
        Duration::from_secs(2),
        wait_until(|| fx.storage.calls(Op::Put) > puts),
    )
    .await;
    fx.storage.let_through(Op::Put, 1000);
    assert!(
        joined.is_ok(),
        "the uploader waited idle for the copy's parts to finish"
    );
    let reports = uploader.await.unwrap().unwrap();
    assert!(
        reports
            .iter()
            .all(|r| r.outcome == telefs_core::volume::UploadOutcome::Confirmed),
        "{reports:?}"
    );
    let h = fx.vol.open_file("/copy").unwrap();
    assert_eq!(
        fx.vol.read(h, 0, 9 * 1024).await.unwrap(),
        bytes(0, 9 * 1024)
    );
}
