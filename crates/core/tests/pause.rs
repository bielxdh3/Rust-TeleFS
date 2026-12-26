//! Pause and large parts: a part over 32 MiB that is already on the wire is finished, so a pause
//! never makes more than 32 MiB be sent again, and no new part starts.

mod common;

use common::{Fx, config, wait_until};
use std::time::Duration;
use telefs_core::storage::Op;
use telefs_core::volume::{UploadFileProgress, UploadFileState};

const MIB: u64 = 1 << 20;

fn fx(part: u64, memory_staging: bool) -> Fx {
    let mut cfg = config(part, 1 << 30);
    cfg.block_size = MIB;
    cfg.max_remote_concurrency = 1;
    cfg.memory_staging = memory_staging;
    if memory_staging {
        cfg.staging_limit = Some(2 * part);
    }
    Fx::with_config(cfg)
}

fn progress(fx: &Fx) -> UploadFileProgress {
    fx.vol.upload_progress(0).unwrap().0.remove(0)
}

fn set_paused(fx: &Fx, paused: bool) {
    let file = progress(fx);
    assert!(
        fx.vol
            .set_upload_paused(&file.path, file.node, file.publication_id, paused)
            .unwrap()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_part_over_32_mib_is_finished_and_no_other_starts() {
    let fx = fx(40 * MIB, false);
    fx.put_file("/large.bin", &vec![7; (100 * MIB) as usize])
        .await;
    fx.storage.close_gate(Op::Put);
    let volume = fx.vol.clone();
    let upload = tokio::spawn(async move { volume.process_next().await });
    wait_until(|| fx.storage.calls(Op::Put) == 1).await;

    set_paused(&fx, true);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!upload.is_finished(), "the part on the wire was cancelled");
    assert_eq!(progress(&fx).state, UploadFileState::Pausing);

    fx.storage.open_gate(Op::Put);
    upload.await.unwrap().unwrap();
    assert_eq!(fx.storage.calls(Op::Put), 1, "no new part starts");
    let file = progress(&fx);
    assert_eq!(
        (file.state, file.confirmed_parts),
        (UploadFileState::Paused, 1)
    );
    assert!(fx.vol.run_uploads(2).await.unwrap().is_empty());

    set_paused(&fx, false);
    fx.upload_all().await;
    assert_eq!(
        fx.storage.calls(Op::Put),
        3,
        "the confirmed part is not resent"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_part_of_32_mib_is_still_cancelled_at_once() {
    let fx = fx(32 * MIB, false);
    fx.put_file("/small-part.bin", &vec![7; (64 * MIB) as usize])
        .await;
    fx.storage.close_gate(Op::Put);
    let volume = fx.vol.clone();
    let upload = tokio::spawn(async move { volume.process_next().await });
    wait_until(|| fx.storage.calls(Op::Put) == 1).await;

    set_paused(&fx, true);
    // the gate is still closed: only a cancelled part lets the upload end
    tokio::time::timeout(Duration::from_secs(10), upload)
        .await
        .expect("cancelled")
        .unwrap()
        .unwrap();
    let file = progress(&fx);
    assert_eq!(
        (file.state, file.confirmed_parts),
        (UploadFileState::Paused, 0)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_copy_that_is_still_writing_starts_no_part_while_paused_and_waits() {
    let fx = fx(40 * MIB, true);
    let handle = fx.vol.create("/copy.bin").unwrap();
    fx.storage.close_gate(Op::Put);
    let volume = fx.vol.clone();
    let writer = tokio::spawn(async move {
        let block = vec![9; MIB as usize];
        for i in 0..200 {
            volume.write(handle, i * MIB, &block).await?;
        }
        Ok::<_, telefs_core::error::CoreError>(())
    });
    wait_until(|| fx.storage.calls(Op::Put) == 1).await;

    set_paused(&fx, true);
    fx.storage.open_gate(Op::Put);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(fx.storage.calls(Op::Put), 1, "no new part starts");
    assert!(!writer.is_finished(), "the copy waits for the resume");
    assert_eq!(progress(&fx).state, UploadFileState::Paused);

    set_paused(&fx, false);
    tokio::time::timeout(Duration::from_secs(120), writer)
        .await
        .expect("the copy goes on")
        .unwrap()
        .unwrap();
    fx.vol.close(handle).unwrap();
    fx.upload_all().await;
}

#[tokio::test]
async fn stats_say_how_many_pending_files_are_paused() {
    let fx = fx(32 * MIB, false);
    fx.put_file("/held.bin", &[7; 10]).await;
    assert_eq!(fx.vol.stats().unwrap().queue.paused, 0);
    set_paused(&fx, true);
    assert_eq!(fx.vol.stats().unwrap().queue.paused, 1);
}
