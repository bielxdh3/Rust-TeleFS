//! A failed upload says why, and can be tried again.

mod common;

use common::Fx;
use telefs_core::storage::{Fault, Op};
use telefs_core::volume::{UploadFileProgress, UploadFileState};

fn progress(fx: &Fx) -> UploadFileProgress {
    fx.vol.upload_progress(0).unwrap().0.remove(0)
}

async fn failed_fx() -> Fx {
    let fx = Fx::new(1 << 10, 1 << 20);
    fx.put_file("/a.bin", &[7; 100]).await;
    fx.storage.fail_next(Op::Put, 1, Fault::Permanent);
    fx.vol.process_next().await.unwrap();
    assert_eq!(progress(&fx).state, UploadFileState::Failed);
    fx
}

#[tokio::test]
async fn a_failed_upload_carries_its_reason() {
    let fx = failed_fx().await;
    assert_eq!(
        progress(&fx).error.as_deref(),
        Some("permanent storage error: injected")
    );
}

#[tokio::test]
async fn a_failed_upload_can_be_tried_again() {
    let fx = failed_fx().await;
    let file = progress(&fx);
    assert!(
        fx.vol
            .set_upload_paused(&file.path, file.node, file.publication_id, false)
            .unwrap()
    );
    fx.upload_all().await;
    let file = progress(&fx);
    assert_eq!(file.state, UploadFileState::Confirmed);
    assert_eq!(file.error, None);
}
