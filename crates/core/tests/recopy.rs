//! Grouped small files that are uploaded, deleted from the drive and copied in again. Their
//! messages stay on the remote for the grace period, so the new files reference them.

mod common;

use common::*;
use std::time::Duration;
use telefs_core::storage::{Op, RemoteRef, RemoteStorage};
use telefs_core::volume::UploadOutcome;

const MIB: u64 = 1 << 20;
const MANY: u32 = 300;

fn content(i: u32) -> Vec<u8> {
    let mut data = vec![7; 200];
    data[..4].copy_from_slice(&i.to_le_bytes());
    data
}

async fn put(fx: &Fx, dir: &str, i: u32) {
    let h = fx.put_file(&format!("{dir}/f{i}"), &content(i)).await;
    fx.vol.close(h).unwrap();
}

/// `count` small files in `/d`, uploaded as shared documents.
async fn uploaded(count: u32) -> Fx {
    uploaded_by(count, 2).await
}

/// [`uploaded`] by `workers` uploaders: one of them puts everything in one document.
async fn uploaded_by(count: u32, workers: usize) -> Fx {
    let fx = Fx::new(32 * MIB, 1 << 30);
    fx.vol.set_bundle_limit(MIB);
    fx.vol.mkdir("/d").unwrap();
    for i in 0..count {
        put(&fx, "/d", i).await;
    }
    fx.vol.run_uploads(workers).await.unwrap();
    fx
}

fn delete_all(fx: &Fx, dir: &str, count: u32) {
    for i in 0..count {
        fx.vol.delete(&format!("{dir}/f{i}")).unwrap();
    }
}

async fn assert_all_read(fx: &Fx, dir: &str, count: u32) {
    fx.vol.clear_read_cache().unwrap();
    for i in 0..count {
        let h = fx.vol.open_file(&format!("{dir}/f{i}")).unwrap();
        assert_eq!(fx.vol.read(h, 0, 200).await.unwrap(), content(i), "f{i}");
        fx.vol.close(h).unwrap();
    }
}

/// Copy the same files in again and upload them: nothing is sent, the documents are asked
/// about together, and the files survive the collection of the deleted ones.
async fn copy_again(fx: &Fx) {
    let (puts, asked) = (fx.storage.calls(Op::Put), fx.storage.check_requests());
    for i in 0..MANY {
        put(fx, "/d", i).await;
    }
    let reports = fx.vol.run_uploads(2).await.unwrap();

    assert_eq!(reports.len(), MANY as usize);
    assert!(
        reports
            .iter()
            .all(|r| r.outcome == UploadOutcome::Confirmed),
        "{reports:?}"
    );
    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
    assert_eq!(fx.storage.calls(Op::Put), puts, "nothing is sent again");
    let asked = fx.storage.check_requests() - asked;
    assert!(asked <= 3, "{asked} requests to check {MANY} copies");
    fx.vol.purge_tombstones().unwrap();
    while fx.vol.process_deletions(100).await.unwrap() > 0 {}
    assert_all_read(fx, "/d", MANY).await;
}

#[tokio::test]
async fn files_deleted_for_good_are_copied_in_again_without_sending() {
    let fx = uploaded(MANY).await;
    delete_all(&fx, "/d", MANY);
    copy_again(&fx).await;
}

#[tokio::test]
async fn files_in_the_recycle_bin_are_copied_in_again_without_sending() {
    let fx = uploaded(MANY).await;
    fx.vol.mkdir("/$RECYCLE.BIN").unwrap();
    for i in 0..MANY {
        fx.vol
            .rename(&format!("/d/f{i}"), &format!("/$RECYCLE.BIN/f{i}"), false)
            .unwrap();
    }
    copy_again(&fx).await;
    delete_all(&fx, "/$RECYCLE.BIN", MANY);
    fx.vol.purge_tombstones().unwrap();
    while fx.vol.process_deletions(100).await.unwrap() > 0 {}
    assert_all_read(&fx, "/d", MANY).await;
}

/// Once the deleted files are collected their messages are gone: the copy sends the bytes.
#[tokio::test]
async fn files_collected_from_the_remote_are_sent_again() {
    let fx = uploaded(20).await;
    delete_all(&fx, "/d", 20);
    fx.vol.purge_tombstones().unwrap();
    while fx.vol.process_deletions(100).await.unwrap() > 0 {}
    let puts = fx.storage.calls(Op::Put);
    for i in 0..20 {
        put(&fx, "/d", i).await;
    }
    fx.upload_all().await;
    assert!(fx.storage.calls(Op::Put) > puts);
    assert_all_read(&fx, "/d", 20).await;
}

/// Explorer writes one file after another: copies arriving that way must not ask the remote
/// once each.
#[tokio::test(start_paused = true)]
async fn copies_arriving_one_at_a_time_are_not_checked_one_at_a_time() {
    let fx = uploaded(40).await;
    delete_all(&fx, "/d", 40);
    let (puts, asked) = (fx.storage.calls(Op::Put), fx.storage.check_requests());
    let vol = fx.vol.clone();
    let uploading = tokio::spawn(async move {
        loop {
            vol.run_uploads(2).await.unwrap();
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    for i in 0..40 {
        put(&fx, "/d", i).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    tokio::time::sleep(Duration::from_secs(5)).await;
    uploading.abort();

    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
    assert_eq!(fx.storage.calls(Op::Put), puts, "nothing is sent again");
    let asked = fx.storage.check_requests() - asked;
    // six seconds of copying: at most about one request a second
    assert!(asked <= 8, "{asked} requests to check 40 copies");
}

/// Copies `count` deleted files in again and uploads them, with the question about them held
/// back by the remote, as during a flood wait. Returns once the question is asked.
async fn copies_waiting_for_their_check(
    count: u32,
) -> (Fx, tokio::task::JoinHandle<telefs_core::error::Result<()>>) {
    let fx = uploaded(count).await;
    delete_all(&fx, "/d", count);
    for i in 0..count {
        put(&fx, "/d", i).await;
    }
    let asked = fx.storage.check_requests();
    fx.storage.close_check_gate();
    let vol = fx.vol.clone();
    let uploading = tokio::spawn(async move { vol.run_uploads(2).await.map(drop) });
    while fx.storage.check_requests() == asked {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    (fx, uploading)
}

#[tokio::test]
async fn a_waiting_copy_check_does_not_hold_other_files_back() {
    let (fx, uploading) = copies_waiting_for_their_check(3).await;
    let puts = fx.storage.calls(Op::Put);
    for i in 100..103 {
        put(&fx, "/d", i).await;
    }
    let sent = tokio::time::timeout(Duration::from_secs(30), async {
        while fx.storage.calls(Op::Put) == puts {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(
        sent.is_ok(),
        "new files are sent while the check waits: {:?}, checks {}, pass ended {}",
        fx.vol.stats().unwrap().queue,
        fx.storage.check_requests(),
        uploading.is_finished()
    );
    fx.storage.open_check_gate();
    uploading.await.unwrap().unwrap();
    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
    assert_all_read(&fx, "/d", 3).await;
}

/// Deleting the files takes them off the upload list at once, even while their check waits.
#[tokio::test]
async fn files_deleted_while_their_check_waits_leave_nothing_pending() {
    let (fx, uploading) = copies_waiting_for_their_check(3).await;
    delete_all(&fx, "/d", 3);
    assert!(fx.vol.upload_progress(i64::MAX).unwrap().0.is_empty());
    fx.storage.open_check_gate();
    uploading.await.unwrap().unwrap();
    assert!(fx.vol.upload_progress(i64::MAX).unwrap().0.is_empty());
    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
}

/// With grouping off each file has its own message, and the copies are still asked about
/// together. A file that only has the size of a published one is sent on its own.
#[tokio::test]
async fn copies_are_checked_together_with_grouping_off() {
    let fx = Fx::new(32 * MIB, 1 << 30);
    fx.vol.mkdir("/d").unwrap();
    for i in 0..MANY {
        put(&fx, "/d", i).await;
    }
    fx.vol.run_uploads(2).await.unwrap();
    delete_all(&fx, "/d", MANY);
    copy_again(&fx).await;

    let puts = fx.storage.calls(Op::Put);
    for i in MANY..MANY + 3 {
        put(&fx, "/d", i).await;
    }
    fx.upload_all().await;
    assert_eq!(
        fx.storage.calls(Op::Put),
        puts + 3,
        "one message per new file"
    );
    assert_all_read(&fx, "/d", MANY + 3).await;
}

/// The remote answered about a document a moment ago: copies of the same files do not ask again.
#[tokio::test]
async fn a_document_confirmed_a_moment_ago_is_not_asked_about_again() {
    let fx = uploaded_by(40, 1).await;
    let asked = fx.storage.check_requests();
    for round in 0..3 {
        delete_all(&fx, "/d", 40);
        for i in 0..40 {
            put(&fx, "/d", i).await;
        }
        fx.vol.run_uploads(2).await.unwrap();
        assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
        let asked = fx.storage.check_requests() - asked;
        assert_eq!(asked, 1, "requests after round {round}");
    }
    assert_all_read(&fx, "/d", 40).await;
}

/// A question the remote holds back, as during a flood wait, is the only one on the way.
#[tokio::test]
async fn copy_checks_are_never_asked_side_by_side() {
    let fx = uploaded_by(6, 1).await;
    delete_all(&fx, "/d", 6);
    for i in 0..3 {
        put(&fx, "/d", i).await;
    }
    let asked = fx.storage.check_requests();
    fx.storage.close_check_gate();
    let vol = fx.vol.clone();
    let first = tokio::spawn(async move { vol.run_uploads(1).await.map(drop) });
    while fx.storage.check_requests() == asked {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    for i in 3..6 {
        put(&fx, "/d", i).await;
    }
    let vol = fx.vol.clone();
    let second = tokio::spawn(async move { vol.run_uploads(1).await.map(drop) });
    // longer than the spacing between two questions
    tokio::time::sleep(Duration::from_secs(3)).await;
    let while_held = fx.storage.check_requests() - asked;
    fx.storage.open_check_gate();
    first.await.unwrap().unwrap();
    second.await.unwrap().unwrap();
    assert_eq!(while_held, 1, "requests while the first one waited");
    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
    assert_all_read(&fx, "/d", 6).await;
}

/// Regression (review 6562700305): a confirmation was trusted for minutes, so a copy made after
/// its message was removed elsewhere pointed at nothing and its own bytes were dropped.
#[tokio::test]
async fn a_message_removed_elsewhere_is_noticed_a_minute_later() {
    let fx = uploaded_by(6, 1).await;
    delete_all(&fx, "/d", 6);
    for i in 0..6 {
        put(&fx, "/d", i).await;
    }
    fx.vol.run_uploads(1).await.unwrap();
    delete_all(&fx, "/d", 6);

    let db = rusqlite::Connection::open(fx.dir.path().join("vol").join("catalog.db")).unwrap();
    let remote: String = db
        .query_row("SELECT remote_ref FROM parts LIMIT 1", [], |r| r.get(0))
        .unwrap();
    fx.storage.delete(&RemoteRef(remote)).await.unwrap();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(60)).await;
    tokio::time::resume();

    for i in 0..6 {
        put(&fx, "/d", i).await;
    }
    fx.upload_all().await;
    assert_all_read(&fx, "/d", 6).await;
}

/// Files of one document each: a lone file goes up on its own.
async fn uploaded_apart(count: u32) -> Fx {
    let fx = Fx::new(32 * MIB, 1 << 30);
    fx.vol.set_bundle_limit(MIB);
    fx.vol.mkdir("/d").unwrap();
    for i in 0..count {
        put(&fx, "/d", i).await;
        fx.upload_all().await;
    }
    fx
}

/// Copies that arrive while a question is held back share the next one.
#[tokio::test]
async fn copies_gathered_during_a_held_check_share_the_next_request() {
    let fx = uploaded_apart(5).await;
    delete_all(&fx, "/d", 5);
    put(&fx, "/d", 0).await;
    let asked = fx.storage.check_requests();
    fx.storage.close_check_gate();
    let vol = fx.vol.clone();
    let uploading = tokio::spawn(async move { vol.run_uploads(8).await.map(drop) });
    while fx.storage.check_requests() == asked {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    for i in 1..5 {
        put(&fx, "/d", i).await;
        // long enough for a worker to take it by itself
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    fx.storage.open_check_gate();
    uploading.await.unwrap().unwrap();

    let asked = fx.storage.check_requests() - asked;
    assert_eq!(asked, 2, "requests for 5 copies");
    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
    assert_all_read(&fx, "/d", 5).await;
}

/// Waits for a part to be sent while the check gate stays closed.
async fn sent_after(fx: &Fx, puts: u64) -> bool {
    tokio::time::timeout(Duration::from_secs(30), async {
        while fx.storage.calls(Op::Put) == puts {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .is_ok()
}

/// Every upload job waiting for a check must not leave new files queued with nothing in flight.
#[tokio::test]
async fn copy_checks_waiting_in_every_job_do_not_stop_new_files() {
    let fx = uploaded(6).await;
    delete_all(&fx, "/d", 6);
    for i in 0..3 {
        put(&fx, "/d", i).await;
    }
    let asked = fx.storage.check_requests();
    fx.storage.close_check_gate();
    let vol = fx.vol.clone();
    let uploading = tokio::spawn(async move { vol.run_uploads(2).await.map(drop) });
    while fx.storage.check_requests() == asked {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    for i in 3..6 {
        put(&fx, "/d", i).await;
    }
    // the second job takes these and waits too
    tokio::time::sleep(Duration::from_millis(500)).await;
    let puts = fx.storage.calls(Op::Put);
    for i in 100..103 {
        put(&fx, "/d", i).await;
    }
    let sent = sent_after(&fx, puts).await;
    fx.storage.open_check_gate();
    uploading.await.unwrap().unwrap();

    assert!(sent, "new files are sent while every job waits for a check");
    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
    assert_all_read(&fx, "/d", 6).await;
}

/// New files gathered together with copies are sent without waiting for the copies' check.
#[tokio::test]
async fn new_files_gathered_with_copies_do_not_wait_for_their_check() {
    let fx = uploaded_by(3, 1).await;
    delete_all(&fx, "/d", 3);
    for i in [0, 1, 2, 100, 101, 102] {
        put(&fx, "/d", i).await;
    }
    let puts = fx.storage.calls(Op::Put);
    fx.storage.close_check_gate();
    let vol = fx.vol.clone();
    let uploading = tokio::spawn(async move { vol.run_uploads(1).await.map(drop) });
    let sent = sent_after(&fx, puts).await;
    fx.storage.open_check_gate();
    uploading.await.unwrap().unwrap();

    assert!(sent, "the new files are sent while the check waits");
    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
    assert_all_read(&fx, "/d", 3).await;
}

/// A copy too large to share a document is confirmed like the small ones: not once each.
#[tokio::test]
async fn large_copies_do_not_ask_about_a_confirmed_message_again() {
    let fx = Fx::new(32 * MIB, 1 << 30);
    fx.vol.set_bundle_limit(MIB);
    let data = vec![5; MIB as usize + 1];
    let h = fx.put_file("/big", &data).await;
    fx.vol.close(h).unwrap();
    fx.upload_all().await;
    let (puts, asked) = (fx.storage.calls(Op::Put), fx.storage.check_requests());

    for i in 0..4 {
        let h = fx.put_file(&format!("/copy{i}"), &data).await;
        fx.vol.close(h).unwrap();
        fx.upload_all().await;
    }

    assert_eq!(fx.storage.calls(Op::Put), puts, "nothing is sent again");
    assert_eq!(fx.storage.check_requests() - asked, 1);
}

/// One new file gathered with copies is not held behind their check either.
#[tokio::test]
async fn a_lone_new_file_gathered_with_copies_does_not_wait_for_their_check() {
    let fx = uploaded_by(3, 1).await;
    delete_all(&fx, "/d", 3);
    for i in [0, 1, 2, 100] {
        put(&fx, "/d", i).await;
    }
    let puts = fx.storage.calls(Op::Put);
    fx.storage.close_check_gate();
    let vol = fx.vol.clone();
    let uploading = tokio::spawn(async move { vol.run_uploads(1).await.map(drop) });
    let sent = sent_after(&fx, puts).await;
    fx.storage.open_check_gate();
    uploading.await.unwrap().unwrap();

    assert!(sent, "the new file is sent while the check waits");
    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
    assert_all_read(&fx, "/d", 3).await;
}

/// A file of its own content, too large to be grouped or to share the chunk window.
fn large(i: u32) -> Vec<u8> {
    let mut data = vec![3; 8 << 10];
    data[..4].copy_from_slice(&i.to_le_bytes());
    data
}

async fn put_data(fx: &Fx, path: &str, data: &[u8]) {
    let h = fx.put_file(path, data).await;
    fx.vol.close(h).unwrap();
}

/// `count` large files already uploaded. The production chunk window of 8 requests per part,
/// with chunks scaled down, so only a few large files go at once.
async fn uploaded_large(count: u32) -> Fx {
    let fx = Fx::new(32 * MIB, 1 << 30);
    fx.storage.set_upload_chunks(8, 1 << 10);
    fx.vol.set_bundle_limit(4 << 10);
    for i in 0..count {
        put_data(&fx, &format!("/big{i}"), &large(i)).await;
    }
    fx.upload_all().await;
    fx
}

/// Large repeated files are asked about together, not two at a time.
#[tokio::test(start_paused = true)]
async fn many_large_copies_cost_only_a_few_questions() {
    let fx = uploaded_large(500).await;
    let (puts, asked) = (fx.storage.calls(Op::Put), fx.storage.check_requests());
    for i in 0..500 {
        put_data(&fx, &format!("/copy{i}"), &large(i)).await;
    }
    let reports = fx.vol.run_uploads(8).await.unwrap();

    assert_eq!(reports.len(), 500);
    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
    assert_eq!(fx.storage.calls(Op::Put), puts, "nothing is sent again");
    let asked = fx.storage.check_requests() - asked;
    assert!(asked <= 25, "{asked} requests to check 500 copies");
}

/// Large copies waiting for their check leave the large upload places to new files.
#[tokio::test]
async fn a_new_large_file_is_sent_while_large_copies_wait_for_their_check() {
    let fx = uploaded_large(4).await;
    for i in 0..4 {
        put_data(&fx, &format!("/copy{i}"), &large(i)).await;
    }
    let asked = fx.storage.check_requests();
    fx.storage.close_check_gate();
    let vol = fx.vol.clone();
    let uploading = tokio::spawn(async move { vol.run_uploads(8).await.map(drop) });
    while fx.storage.check_requests() == asked {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // every copy taken is waiting before the new file arrives
    tokio::time::sleep(Duration::from_millis(500)).await;
    let puts = fx.storage.calls(Op::Put);
    put_data(&fx, "/new", &large(1000)).await;
    let sent = sent_after(&fx, puts).await;
    fx.storage.open_check_gate();
    uploading.await.unwrap().unwrap();

    assert!(sent, "the new file is sent while the checks wait");
    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
}

/// A part a writer pushed out early waits for its check without an upload slot.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_writer_part_waiting_for_its_check_holds_no_upload_slot() {
    let mut cfg = config(MIB, 64 * MIB);
    cfg.memory_staging = true;
    cfg.staging_limit = Some(8 * MIB);
    cfg.block_size = 256 << 10;
    cfg.max_remote_concurrency = 1;
    let fx = Fx::with_config(cfg);
    let data = vec![7; 3 * MIB as usize];
    put_data(&fx, "/orig", &data).await;
    fx.upload_all().await;

    let asked = fx.storage.check_requests();
    fx.storage.close_check_gate();
    let copy = fx.vol.create("/copy").unwrap();
    for i in 0..3 {
        let chunk = &data[..MIB as usize];
        fx.vol.write(copy, i * MIB, chunk).await.unwrap();
        fx.vol.start_ready_parts(copy, i * MIB, MIB).await.unwrap();
    }
    let waiting = tokio::time::timeout(Duration::from_secs(10), async {
        while fx.storage.check_requests() == asked {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(waiting.is_ok(), "no writer part asked about its copy");

    let puts = fx.storage.calls(Op::Put);
    put_data(&fx, "/new", &content(1)).await;
    let vol = fx.vol.clone();
    let uploading = tokio::spawn(async move { vol.run_uploads(2).await.map(drop) });
    let sent = sent_after(&fx, puts).await;
    fx.storage.open_check_gate();
    uploading.await.unwrap().unwrap();
    fx.vol.close(copy).unwrap();
    fx.upload_all().await;

    assert!(sent, "the new file is sent while the writer part waits");
}

/// A folder copied again while its first copy is still going up: each content is sent once,
/// whether its original is on the way or still queued.
#[tokio::test]
async fn copies_of_files_still_going_up_are_not_sent_twice() {
    const FILES: u32 = 60;
    let fx = Fx::new(32 * MIB, 1 << 30);
    fx.vol.set_bundle_limit(2 << 10);
    fx.vol.mkdir("/d").unwrap();
    fx.vol.mkdir("/again").unwrap();
    for i in 0..FILES {
        put(&fx, "/d", i).await;
    }
    fx.storage.close_gate(Op::Put);
    let vol = fx.vol.clone();
    let uploading = tokio::spawn(async move { vol.run_uploads(8).await.map(drop) });
    while fx.storage.calls(Op::Put) == 0 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    for i in 0..FILES {
        put(&fx, "/again", i).await;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    fx.storage.open_gate(Op::Put);
    uploading.await.unwrap().unwrap();

    assert_eq!(fx.vol.stats().unwrap().queue.pending_bytes, 0);
    assert_eq!(fx.storage.stored_bytes(), u64::from(FILES) * 200);
    assert_all_read(&fx, "/again", FILES).await;
}
