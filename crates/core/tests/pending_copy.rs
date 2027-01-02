//! Files copied again while the originals are still waiting to be uploaded: the same bytes go to
//! the remote once, whether or not small files are grouped.

mod common;

use common::*;
use std::time::Duration;
use telefs_core::storage::Op;

const MIB: u64 = 1 << 20;

/// All of one length, so that only the content tells them apart.
fn content(i: u32) -> Vec<u8> {
    let mut data = vec![7; 3000];
    data[..4].copy_from_slice(&i.to_le_bytes());
    data
}

/// `count` files in `/a` and a copy of each in `/b`, none uploaded yet.
async fn originals_and_copies(count: u32, group: bool) -> Fx {
    let fx = Fx::new(32 * MIB, 1 << 30);
    if group {
        fx.vol.set_bundle_limit(MIB);
    }
    for dir in ["/a", "/b"] {
        fx.vol.mkdir(dir).unwrap();
        for i in 0..count {
            let h = fx.put_file(&format!("{dir}/f{i}"), &content(i)).await;
            fx.vol.close(h).unwrap();
        }
    }
    // slow enough for several files to be on their way at once
    fx.storage.set_latency(Duration::from_millis(30));
    fx
}

async fn upload_until_idle(fx: &Fx) {
    wait_until_uploaded(fx, 0).await;
}

/// A copy that waits for its original is due again a moment later.
async fn wait_until_uploaded(fx: &Fx, left: u64) {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        fx.vol.run_uploads(8).await.unwrap();
        let q = fx.vol.stats().unwrap().queue;
        if q.queued + q.uploading <= left {
            assert_eq!(q.failed, 0, "{q:?}");
            return;
        }
        assert!(std::time::Instant::now() < deadline, "still queued: {q:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn assert_reads(fx: &Fx, dir: &str, count: u32) {
    fx.vol.clear_read_cache().unwrap();
    for i in 0..count {
        let h = fx.vol.open_file(&format!("{dir}/f{i}")).unwrap();
        assert_eq!(
            fx.vol.read(h, 0, 3000).await.unwrap(),
            content(i),
            "{dir}/f{i}"
        );
        fx.vol.close(h).unwrap();
    }
}

async fn sent_once(count: u32, group: bool) {
    let fx = originals_and_copies(count, group).await;
    upload_until_idle(&fx).await;
    assert_eq!(fx.storage.stored_bytes(), u64::from(count) * 3000);
    assert_reads(&fx, "/a", count).await;
    assert_reads(&fx, "/b", count).await;
}

#[tokio::test]
async fn a_copy_of_a_file_on_its_way_is_not_sent_again() {
    sent_once(4, false).await;
}

#[tokio::test]
async fn copies_of_many_waiting_files_are_not_sent_again() {
    sent_once(200, false).await;
}

#[tokio::test]
async fn copies_grouped_with_their_waiting_originals_are_not_sent_again() {
    sent_once(40, true).await;
}

/// The original goes away before it is uploaded: the copy has its own bytes.
#[tokio::test]
async fn a_copy_keeps_its_data_when_the_waiting_original_is_deleted() {
    for group in [false, true] {
        let fx = originals_and_copies(4, group).await;
        for i in 0..4 {
            fx.vol.delete(&format!("/a/f{i}")).unwrap();
        }
        upload_until_idle(&fx).await;
        assert_reads(&fx, "/b", 4).await;
    }
}

/// Uploads held by a wait on the remote must not hold up a copy over the same files.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_being_sent_can_be_copied_over_without_waiting_for_the_upload() {
    for group in [false, true] {
        let fx = originals_and_copies(12, group).await;
        fx.storage.close_gate(Op::Put);
        let vol = fx.vol.clone();
        let uploads = tokio::spawn(async move { vol.run_uploads(8).await });
        wait_until(|| fx.vol.stats().unwrap().queue.uploading > 0).await;
        let over = async {
            for i in 0..12 {
                let h = fx.vol.open_file(&format!("/a/f{i}")).unwrap();
                fx.vol.truncate(h, 0).await.unwrap();
                fx.vol.write(h, 0, &content(100 + i)).await.unwrap();
                let _ = fx.vol.flush(h);
                fx.vol.close(h).unwrap();
                fx.vol.delete(&format!("/b/f{i}")).unwrap();
            }
        };
        tokio::time::timeout(Duration::from_secs(10), over)
            .await
            .unwrap_or_else(|_| panic!("grouping {group}: the copy waited for the upload"));
        fx.storage.open_gate(Op::Put);
        uploads.await.unwrap().unwrap();
    }
}
