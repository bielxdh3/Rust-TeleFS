//! An upload attempt that hangs is cut at its time budget and rescheduled with its backoff,
//! without keeping its slot; its journal entries stay. Hangs alternating with transient floods
//! end in a bounded failure instead of an unbounded retry chain.

mod common;

use common::*;
use std::path::Path;
use std::time::Duration;
use telefs_core::storage::{Fault, Op};
use telefs_core::volume::UploadOutcome;

fn journal_rows(root: &Path) -> i64 {
    rusqlite::Connection::open(root.join("catalog.db"))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM upload_attempts", [], |r| r.get(0))
        .unwrap()
}

/// The job's state and its next attempt time, straight from the journal.
fn job_row(root: &Path) -> (String, i64) {
    rusqlite::Connection::open(root.join("catalog.db"))
        .unwrap()
        .query_row("SELECT state, next_attempt_at FROM upload_jobs", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_hung_attempt_is_cut_at_its_budget_and_rescheduled_with_backoff() {
    let mut cfg = config(1000, 1 << 20);
    cfg.queue.retry_base = Duration::from_secs(60);
    let fx = Fx::with_config(cfg);
    fx.put_file("/h.bin", &pattern(1000)).await;
    fx.storage.close_gate(Op::Put);
    let report = tokio::time::timeout(Duration::from_secs(7200), fx.vol.process_next())
        .await
        .expect("the hung attempt was never cut")
        .unwrap()
        .unwrap();
    assert_eq!(report.outcome, UploadOutcome::Retry);
    assert_eq!(
        journal_rows(&fx.root()),
        1,
        "the part was dispatched and may be on the remote: its entry stays"
    );
    let (state, next_at) = job_row(&fx.root());
    assert_eq!(state, "queued", "the cut attempt goes back to the queue");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    assert!(next_at - now >= 50_000, "the retry waits out its backoff");
    assert!(
        fx.vol.process_next().await.unwrap().is_none(),
        "a job in backoff is not due, so the slot is free for other work"
    );
    fx.storage.open_gate(Op::Put);
}

#[tokio::test(start_paused = true)]
async fn alternating_hangs_and_floods_end_in_a_bounded_failure() {
    let fx = Fx::new(1000, 1 << 20);
    fx.put_file("/a.bin", &pattern(1000)).await;
    let mut outcomes = Vec::new();
    // max_attempts is 4: hang, flood, hang, flood
    for attempt in 0..4 {
        if attempt % 2 == 0 {
            fx.storage.close_gate(Op::Put);
        } else {
            fx.storage.open_gate(Op::Put);
            fx.storage.fail_next(Op::Put, 1, Fault::Transient);
        }
        let report = tokio::time::timeout(Duration::from_secs(7200), fx.vol.process_next())
            .await
            .expect("an attempt held its slot past its budget")
            .unwrap()
            .unwrap();
        outcomes.push(report.outcome);
    }
    fx.storage.open_gate(Op::Put);
    assert_eq!(
        outcomes,
        vec![
            UploadOutcome::Retry,
            UploadOutcome::Retry,
            UploadOutcome::Retry,
            UploadOutcome::Failed
        ]
    );
}
