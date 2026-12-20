mod common;

use common::{Fx, config};
use std::time::Duration;
use telefs_core::cache::RamBudget;
use telefs_core::storage::{Fault, Op};
use telefs_core::volume::{UploadFileProgress, UploadFileState, UploadOutcome};

const MIB: u64 = 1 << 20;

fn progress(fx: &Fx, node: u64) -> UploadFileProgress {
    fx.vol
        .upload_progress(0)
        .unwrap()
        .0
        .into_iter()
        .find(|file| file.node == node)
        .unwrap()
}

#[tokio::test]
async fn multipart_copy_duration_survives_later_writes_retry_and_ram_release() {
    let budget = RamBudget::new(4 * MIB);
    let mut cfg = config(MIB, 8 * MIB);
    cfg.block_size = MIB;
    cfg.memory_staging = true;
    cfg.staging_limit = Some(4 * MIB);
    cfg.ram_budget = Some(budget.clone());
    let fx = Fx::with_config(cfg);

    let handle = fx.vol.create("/multi-part.iso").unwrap();
    fx.vol
        .write(handle, 0, &vec![0x11; MIB as usize])
        .await
        .unwrap();
    let first = fx.vol.upload_progress(0).unwrap().0;
    assert_eq!(first.len(), 1);
    let node = first[0].node;
    let first_byte_at = first[0].started_at_ms.unwrap();

    for (offset, byte) in [(MIB, 0x22), (2 * MIB, 0x33)] {
        tokio::time::sleep(Duration::from_millis(15)).await;
        fx.vol
            .write(handle, offset, &vec![byte; MIB as usize])
            .await
            .unwrap();
        assert_eq!(
            progress(&fx, node).started_at_ms,
            Some(first_byte_at),
            "later parts of one copy must keep the first part's start time"
        );
    }
    fx.vol.close(handle).unwrap();
    assert_eq!(budget.used(), 3 * MIB);

    fx.storage.fail_next(Op::Put, 3, Fault::Transient);
    let retry = fx.vol.process_next().await.unwrap().unwrap();
    assert_eq!(retry.outcome, UploadOutcome::Retry);
    let retried = progress(&fx, node);
    assert_eq!(retried.started_at_ms, Some(first_byte_at));
    assert_eq!(retried.finished_at_ms, None);
    assert_eq!(budget.used(), 3 * MIB, "retry must retain dirty RAM");

    let confirmed = fx.vol.process_next().await.unwrap().unwrap();
    assert_eq!(confirmed.outcome, UploadOutcome::Confirmed);
    let finished = progress(&fx, node);
    assert_eq!(finished.state, UploadFileState::Confirmed);
    assert_eq!(finished.started_at_ms, Some(first_byte_at));
    assert!(finished.finished_at_ms.unwrap() - first_byte_at >= 20);
    assert_eq!(
        budget.used(),
        0,
        "remote confirmation releases the staged RAM"
    );
}
