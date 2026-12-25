//! Cancelling one write or truncate (a closed descriptor, a cancelled app job) ends that operation
//! only: the file stays whole, a half applied write is never published on its own, and nothing
//! stays reserved in the staging budget.

mod common;

use common::*;
use telefs_core::error::ErrorKind;
use telefs_core::storage::Op;
use telefs_core::volume::Handle;
use tokio_util::sync::CancellationToken;

/// A 4 KiB RAM buffer with 2 KiB parts.
fn ram() -> Fx {
    let mut cfg = config(2048, 1 << 20);
    cfg.staging_limit = Some(4096);
    cfg.memory_staging = true;
    Fx::with_config(cfg)
}

/// Write `data` at `offset` while the remote takes no part, and cancel once the file has grown to
/// `accepted` bytes, so the writer is left waiting for room with part of its data applied.
async fn cancel_partial_write(fx: &Fx, h: Handle, offset: u64, data: &[u8], accepted: u64) {
    let token = CancellationToken::new();
    let (res, ()) = tokio::join!(fx.vol.write_cancellable(h, offset, data, &token), async {
        wait_until(|| fx.vol.fstat(h).unwrap().size == accepted).await;
        token.cancel();
    });
    assert_eq!(res.unwrap_err().kind(), ErrorKind::Cancelled);
}

#[tokio::test]
async fn an_already_cancelled_write_or_truncate_changes_nothing() {
    let fx = Fx::new(1024, 1 << 20);
    let h = fx.put_file("/f", &pattern(600)).await;
    let token = CancellationToken::new();
    token.cancel();
    let write = fx.vol.write_cancellable(h, 0, &[9; 100], &token).await;
    assert_eq!(write.unwrap_err().kind(), ErrorKind::Cancelled);
    let truncate = fx.vol.truncate_cancellable(h, 1, &token).await;
    assert_eq!(truncate.unwrap_err().kind(), ErrorKind::Cancelled);
    assert_eq!(fx.vol.read(h, 0, 1000).await.unwrap(), pattern(600));

    // one operation was cancelled, not the volume
    let token = CancellationToken::new();
    fx.vol
        .write_cancellable(h, 600, &[9; 100], &token)
        .await
        .unwrap();
    fx.vol.truncate_cancellable(h, 650, &token).await.unwrap();
    assert_eq!(fx.vol.fstat(h).unwrap().size, 650);
    assert!(fx.vol.unverified().unwrap().is_empty());
}

#[tokio::test]
async fn cancelling_a_write_or_truncate_waiting_for_the_remote_keeps_the_file() {
    let mut fx = Fx::new(1024, 1 << 20);
    fx.put_file("/f", &pattern(2000)).await;
    fx.upload_all().await;
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/f").unwrap();
    fx.storage.close_gate(Op::Get);

    for truncate in [false, true] {
        let token = CancellationToken::new();
        let gets = fx.storage.calls(Op::Get);
        let operation = async {
            if truncate {
                fx.vol.truncate_cancellable(h, 100, &token).await
            } else {
                fx.vol.write_cancellable(h, 10, &[9; 10], &token).await
            }
        };
        let (res, ()) = tokio::join!(operation, async {
            wait_until(|| fx.storage.calls(Op::Get) > gets).await;
            token.cancel();
        });
        assert_eq!(res.unwrap_err().kind(), ErrorKind::Cancelled);
    }

    fx.storage.open_gate(Op::Get);
    assert_eq!(fx.vol.read(h, 0, 4000).await.unwrap(), pattern(2000));
    assert!(fx.vol.unverified().unwrap().is_empty());
}

#[tokio::test]
async fn a_partly_applied_cancelled_write_is_held_back_and_frees_its_buffer() {
    let fx = ram();
    let h = fx.vol.create("/f").unwrap();
    fx.storage.close_gate(Op::Put);
    let data = pattern(8192);
    cancel_partial_write(&fx, h, 0, &data, 4096).await;
    fx.vol.close(h).unwrap();
    fx.storage.open_gate(Op::Put);

    assert!(fx.vol.run_uploads(2).await.unwrap().is_empty());
    assert_eq!(fx.vol.stat("/f").unwrap().version, 0, "nothing published");
    assert_eq!(fx.vol.unverified().unwrap().len(), 1);
    // the accepted bytes are still there for the user to keep or discard
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(fx.vol.read(h, 0, 8192).await.unwrap(), data[..4096]);
    fx.vol.close(h).unwrap();
    fx.vol.resolve_unverified("/f", false).unwrap();
    wait_until(|| fx.vol.memory_staging_stats().0 == 0).await;

    // the whole buffer is usable again
    let h = fx.vol.create("/next").unwrap();
    fx.vol.write(h, 0, &data).await.unwrap();
}

#[tokio::test]
async fn kept_data_of_a_cancelled_write_is_uploaded() {
    let fx = ram();
    let h = fx.vol.create("/f").unwrap();
    fx.storage.close_gate(Op::Put);
    let data = pattern(8192);
    cancel_partial_write(&fx, h, 0, &data, 4096).await;
    fx.vol.close(h).unwrap();
    fx.storage.open_gate(Op::Put);

    fx.vol.resolve_unverified("/f", true).unwrap();
    fx.upload_all().await;
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(fx.vol.read(h, 0, 8192).await.unwrap(), data[..4096]);
}

#[tokio::test]
async fn an_upload_already_running_does_not_publish_a_cancelled_write() {
    let fx = ram();
    let h = fx.vol.create("/f").unwrap();
    fx.vol.write(h, 0, &pattern(2048)).await.unwrap();
    fx.vol.close(h).unwrap();
    fx.storage.close_gate(Op::Put);
    let vol = fx.vol.clone();
    let upload = tokio::spawn(async move { vol.run_uploads(1).await });
    wait_until(|| fx.storage.calls(Op::Put) > 0).await;

    let h = fx.vol.open_file("/f").unwrap();
    cancel_partial_write(&fx, h, 2048, &pattern(8192), 4096).await;
    fx.vol.close(h).unwrap();
    fx.storage.open_gate(Op::Put);
    upload.await.unwrap().unwrap();
    fx.vol.run_uploads(1).await.unwrap();

    assert_eq!(fx.vol.stat("/f").unwrap().version, 0, "nothing published");
    assert_eq!(fx.vol.unverified().unwrap().len(), 1);
}

#[tokio::test]
async fn closing_the_handle_while_a_write_waits_still_holds_the_partial_data() {
    let fx = ram();
    let h = fx.vol.create("/f").unwrap();
    fx.storage.close_gate(Op::Put);
    let data = pattern(8192);
    let token = CancellationToken::new();
    let (res, ()) = tokio::join!(fx.vol.write_cancellable(h, 0, &data, &token), async {
        wait_until(|| fx.vol.fstat(h).unwrap().size == 4096).await;
        fx.vol.close(h).unwrap();
        token.cancel();
    });
    assert_eq!(res.unwrap_err().kind(), ErrorKind::Cancelled);
    fx.storage.open_gate(Op::Put);

    assert!(fx.vol.run_uploads(2).await.unwrap().is_empty());
    assert_eq!(fx.vol.stat("/f").unwrap().version, 0, "nothing published");
    assert_eq!(fx.vol.unverified().unwrap().len(), 1);
}

#[tokio::test]
async fn a_later_write_does_not_release_a_held_file_to_the_upload_already_running() {
    let fx = ram();
    let h = fx.vol.create("/f").unwrap();
    fx.vol.write(h, 0, &pattern(2048)).await.unwrap();
    fx.vol.close(h).unwrap();
    fx.storage.close_gate(Op::Put);
    let vol = fx.vol.clone();
    let upload = tokio::spawn(async move { vol.run_uploads(1).await });
    wait_until(|| fx.storage.calls(Op::Put) > 0).await;

    let h = fx.vol.open_file("/f").unwrap();
    cancel_partial_write(&fx, h, 2048, &pattern(8192), 4096).await;
    fx.vol.write(h, 0, &[9; 10]).await.unwrap();
    fx.vol.close(h).unwrap();
    fx.storage.open_gate(Op::Put);
    upload.await.unwrap().unwrap();
    fx.vol.run_uploads(1).await.unwrap();

    assert_eq!(fx.vol.stat("/f").unwrap().version, 0, "nothing published");
    assert_eq!(fx.vol.unverified().unwrap().len(), 1);
}

#[tokio::test]
async fn a_closed_cancellable_truncate_is_not_held_after_a_restart() {
    let mut fx = Fx::new(1024, 1 << 20);
    let h = fx.put_file("/f", &pattern(600)).await;
    let token = CancellationToken::new();
    fx.vol.truncate_cancellable(h, 100, &token).await.unwrap();
    fx.vol.close(h).unwrap();
    fx.reopen();
    assert!(fx.vol.unverified().unwrap().is_empty());
}
