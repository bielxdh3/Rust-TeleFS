use super::*;
use crate::catalog::{Catalog, ROOT_ID};
use std::time::Duration;

struct Fx {
    _dir: tempfile::TempDir,
    db: Db,
    cat: Catalog,
    q: Queue,
}

fn fx(base: Duration, max_attempts: u32) -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("c.db")).unwrap();
    let q = Queue::new(
        db.clone(),
        QueueConfig {
            retry_base: base,
            max_attempts,
        },
    );
    Fx {
        cat: Catalog::new(db.clone()),
        db,
        q,
        _dir: dir,
    }
}

impl Fx {
    fn node(&self, name: &str, size: u64) -> u64 {
        let n = self.cat.create(ROOT_ID, name).unwrap().id;
        self.cat.set_size(n, size).unwrap();
        n
    }
    fn queued(&self, name: &str, size: u64) -> u64 {
        let n = self.node(name, size);
        self.db.tx(|c| Queue::stage_tx(c, n)).unwrap();
        self.q.promote(n).unwrap();
        n
    }
    fn state(&self, n: u64) -> JobState {
        self.q.job(n).unwrap().unwrap().state
    }
}

#[test]
fn a_staged_file_with_parts_on_the_wire_counts_as_uploading() {
    // The file is still open for writing (state `staged`), but one of its parts is already dispatched.
    let f = fx(Duration::ZERO, 3);
    let sending = f.node("windows.iso", 100);
    let idle = f.node("idle.txt", 10);
    f.db.tx(|c| Queue::stage_tx(c, sending)).unwrap();
    f.db.tx(|c| Queue::stage_tx(c, idle)).unwrap();
    f.db.with(|c| {
        c.execute(
            "UPDATE upload_jobs SET upload_id = zeroblob(16) WHERE node = ?1",
            [sending],
        )?;
        c.execute(
            "INSERT INTO upload_attempts(upload_id, publication_id, node, version, idx, offset, len, block_size, overhead, dispatched)
             SELECT zeroblob(16), zeroblob(16), j.node, n.version + 1, 0, 0, 5, 5, 0, 1
             FROM upload_jobs j JOIN nodes n ON n.id = j.node WHERE j.node = ?1",
            [sending],
        )?;
        Ok(())
    })
    .unwrap();

    let s = f.q.stats().unwrap();

    assert_eq!(
        (s.staged, s.queued, s.uploading),
        (1, 0, 1),
        "the dispatched file is sending; only the idle file still waits"
    );
}

#[test]
fn staged_job_is_not_claimable_until_promoted() {
    let f = fx(Duration::ZERO, 3);
    let n = f.node("a", 10);
    f.db.tx(|c| Queue::stage_tx(c, n)).unwrap();
    assert_eq!(f.state(n), JobState::Staged);
    assert_eq!(f.q.claim_next().unwrap(), None);
    f.q.promote(n).unwrap();
    assert_eq!(f.state(n), JobState::Queued);
    assert_eq!(f.q.claim_next().unwrap(), Some(n));
    assert_eq!(f.state(n), JobState::Uploading);
    assert_eq!(f.q.claim_next().unwrap(), None);
}

#[test]
fn upload_jobs_default_to_not_paused() {
    let f = fx(Duration::ZERO, 3);
    let n = f.queued("a", 10);

    let paused =
        f.db.with(|c| {
            Ok(
                c.query_row("SELECT paused FROM upload_jobs WHERE node = ?1", [n], |r| {
                    r.get::<_, i64>(0)
                })?,
            )
        })
        .unwrap();

    assert_eq!(
        paused, 0,
        "new uploads are eligible until explicitly paused"
    );
}

#[test]
fn paused_jobs_are_not_claimed_after_recovery() {
    let f = fx(Duration::ZERO, 3);
    let n = f.queued("a", 10);
    f.db.with(|c| {
        c.execute("UPDATE upload_jobs SET paused = 1 WHERE node = ?1", [n])?;
        Ok(())
    })
    .unwrap();
    f.q.recover(false).unwrap();

    assert_eq!(
        f.q.claim_next().unwrap(),
        None,
        "recovery must keep a paused upload out of the queue"
    );
}

#[test]
fn staging_twice_keeps_one_job_and_does_not_disturb_active_ones() {
    let f = fx(Duration::ZERO, 3);
    let n = f.queued("a", 5);
    f.db.tx(|c| Queue::stage_tx(c, n)).unwrap();
    assert_eq!(f.state(n), JobState::Queued);
    f.q.claim_next().unwrap();
    f.db.tx(|c| Queue::stage_tx(c, n)).unwrap();
    assert_eq!(f.state(n), JobState::Uploading);
}

#[test]
fn upload_identity_survives_requeue_and_rotates_for_new_content() {
    let f = fx(Duration::ZERO, 3);
    let n = f.queued("a", 5);
    let original = f.q.upload_id(n).unwrap();
    assert_eq!(f.q.claim_next().unwrap(), Some(n));
    f.q.requeue(n).unwrap();
    assert_eq!(f.q.upload_id(n).unwrap(), original);

    f.db.tx(|c| Queue::rotate_upload_id_tx(c, n)).unwrap();
    assert_ne!(f.q.upload_id(n).unwrap(), original);
}

#[test]
fn accepting_unverified_content_starts_a_new_remote_generation() {
    let f = fx(Duration::ZERO, 3);
    let n = f.queued("a", 5);
    f.db.tx(|c| {
        c.execute(
            "UPDATE upload_jobs SET state = 'unverified' WHERE node = ?1",
            [n as i64],
        )?;
        Ok(())
    })
    .unwrap();
    let previous = f.q.upload_id(n).unwrap();

    assert!(f.q.keep_unverified(n).unwrap());

    assert_ne!(f.q.upload_id(n).unwrap(), previous);
    assert_eq!(f.state(n), JobState::Queued);
}

#[test]
fn recover_resets_uploading_and_staged_to_queued() {
    let f = fx(Duration::ZERO, 3);
    let (a, b) = (f.queued("a", 1), f.node("b", 1));
    f.q.claim_next().unwrap();
    f.db.tx(|c| Queue::stage_tx(c, b)).unwrap();
    f.q.recover(false).unwrap();
    assert_eq!(
        (f.state(a), f.state(b)),
        (JobState::Queued, JobState::Queued)
    );
}

#[test]
fn transient_failures_back_off_then_fail_after_max_attempts() {
    let f = fx(Duration::from_secs(3600), 2);
    let n = f.queued("a", 1);
    f.q.claim_next().unwrap();
    assert_eq!(
        f.q.fail_attempt(n, &StorageError::transient("net"))
            .unwrap(),
        JobState::Queued
    );
    assert_eq!(f.q.claim_next().unwrap(), None, "backoff not elapsed");
    let j = f.q.job(n).unwrap().unwrap();
    assert_eq!(
        (j.attempts, j.last_error.as_deref()),
        (1, Some("transient storage error: net"))
    );
    f.db.with(|c| Ok(c.execute("UPDATE upload_jobs SET next_attempt_at = 0", [])?))
        .unwrap();
    f.q.claim_next().unwrap();
    assert_eq!(
        f.q.fail_attempt(n, &StorageError::transient("net"))
            .unwrap(),
        JobState::Failed
    );
    let s = f.q.stats().unwrap();
    assert_eq!((s.failed, s.retries, s.queued), (1, 2, 0));
}

#[test]
fn server_retry_after_uses_the_requested_delay_without_spending_attempts() {
    let f = fx(Duration::from_secs(2), 2);
    let n = f.queued("flooded", 1);
    f.q.claim_next().unwrap();
    let wait = Duration::from_secs(2 * 60 * 60);
    let before = now_ms();

    assert_eq!(
        f.q.fail_attempt(n, &StorageError::transient_after("flood wait", wait))
            .unwrap(),
        JobState::Queued
    );

    let job = f.q.job(n).unwrap().unwrap();
    assert_eq!(job.attempts, 0, "a server wait is not a failed retry");
    assert!(
        job.next_attempt_at >= before + wait.as_millis() as i64,
        "the retry must not run before Telegram's wait ends: {job:?}"
    );
    assert_eq!(
        f.q.claim_next().unwrap(),
        None,
        "the server wait is not elapsed"
    );
}

#[test]
fn permanent_failure_fails_at_once_and_can_be_retried() {
    let f = fx(Duration::ZERO, 5);
    let n = f.queued("a", 1);
    f.q.claim_next().unwrap();
    assert_eq!(
        f.q.fail_attempt(n, &StorageError::permanent("bad"))
            .unwrap(),
        JobState::Failed
    );
    assert_eq!(f.q.claim_next().unwrap(), None);
    assert_eq!(f.q.retry_failed().unwrap(), 1);
    assert_eq!(f.q.job(n).unwrap().unwrap().attempts, 0);
    assert_eq!(f.q.claim_next().unwrap(), Some(n));
}

#[test]
fn requeue_gives_the_job_back_without_penalty() {
    let f = fx(Duration::from_secs(3600), 1);
    let n = f.queued("a", 1);
    f.q.claim_next().unwrap();
    f.q.requeue(n).unwrap();
    assert_eq!(f.q.job(n).unwrap().unwrap().attempts, 0);
    assert_eq!(f.q.claim_next().unwrap(), Some(n));
}

#[test]
fn stats_separate_pending_failed_and_confirmed_bytes() {
    let f = fx(Duration::ZERO, 3);
    let (a, b, c) = (f.queued("a", 100), f.queued("b", 20), f.queued("c", 3));
    f.q.claim_next().unwrap(); // a uploading
    f.db.tx(|c| Queue::confirm_tx(c, a, 100)).unwrap();
    assert_eq!(f.state(a), JobState::RemoteConfirmed);
    f.q.claim_next().unwrap(); // b
    f.q.fail_attempt(b, &StorageError::permanent("x")).unwrap();
    let s = f.q.stats().unwrap();
    assert_eq!((s.queued, s.failed, s.uploading, s.staged), (1, 1, 0, 0));
    assert_eq!(
        (s.pending_bytes, s.failed_bytes, s.confirmed_bytes),
        (3, 20, 100)
    );
    f.db.tx(|c| Queue::stage_tx(c, a)).unwrap();
    assert_eq!(
        f.state(a),
        JobState::Staged,
        "new writes after confirmation start a new cycle"
    );
    let _ = c;
}

#[test]
fn after_a_reboot_staged_jobs_become_unverified_but_uploading_ones_are_requeued() {
    let f = fx(Duration::ZERO, 3);
    let (a, b) = (f.queued("a", 1), f.node("b", 1));
    f.q.claim_next().unwrap(); // a uploading (its data was fsynced when it was flushed)
    f.db.tx(|c| Queue::stage_tx(c, b)).unwrap();
    f.q.recover(true).unwrap();
    assert_eq!(
        (f.state(a), f.state(b)),
        (JobState::Queued, JobState::Unverified)
    );
    assert_eq!(f.q.claim_next().unwrap(), Some(a));
    assert_eq!(
        f.q.claim_next().unwrap(),
        None,
        "unverified jobs are never claimed"
    );
    assert_eq!(f.q.unverified_nodes().unwrap(), vec![b]);
    assert_eq!(f.q.stats().unwrap().unverified, 1);
    f.q.promote(b).unwrap();
    assert_eq!(
        f.state(b),
        JobState::Unverified,
        "a flush does not clear the doubt"
    );
    assert!(f.q.keep_unverified(b).unwrap());
    assert!(!f.q.keep_unverified(b).unwrap());
    assert_eq!(f.state(b), JobState::Queued);
}

/// F16: a job that failed before the reboot still holds data written after its last fsync.
/// The reboot must mark that data unverified too, so `retry_failed` cannot queue it blindly.
#[test]
fn after_a_reboot_a_failed_job_with_unsynced_data_is_unverified() {
    let f = fx(Duration::ZERO, 1);
    let a = f.queued("a", 1);
    f.q.claim_next().unwrap();
    f.q.fail_attempt(a, &StorageError::permanent("bad"))
        .unwrap();
    assert_eq!(f.state(a), JobState::Failed);
    f.db.with(|c| {
        c.execute(
            "INSERT INTO cache_entries(node, dirty, bytes, version, last_access, unsynced, volatile)
             VALUES (?1, 1, 1, 0, 0, 1, 0)",
            [a as i64],
        )?;
        Ok(())
    })
    .unwrap();
    f.q.recover(true).unwrap();
    assert_eq!(f.state(a), JobState::Unverified);
}

#[test]
fn after_a_reboot_any_job_with_unsynced_data_is_unverified_whatever_its_state() {
    let f = fx(Duration::ZERO, 3);
    let (queued, uploading, synced) = (f.queued("q", 1), f.queued("u", 1), f.queued("s", 1));
    f.q.claim_next().unwrap(); // claims `q` (lowest node)... then `u`
    f.q.claim_next().unwrap();
    f.db.with(|c| {
        for n in [queued, uploading, synced] {
            c.execute("INSERT INTO cache_entries(node, dirty, bytes, version, last_access, unsynced) VALUES (?1, 1, 1, 0, 0, ?2)", (n as i64, i64::from(n != synced)))?;
        }
        Ok(())
    })
    .unwrap();
    f.q.recover(true).unwrap();
    assert_eq!(f.state(queued), JobState::Unverified);
    assert_eq!(f.state(uploading), JobState::Unverified);
    assert_eq!(
        f.state(synced),
        JobState::Queued,
        "fully fsynced data is trusted"
    );
}

#[test]
fn without_a_reboot_unsynced_data_is_still_queued() {
    let f = fx(Duration::ZERO, 3);
    let n = f.queued("q", 1);
    f.db.with(|c| Ok(c.execute("INSERT INTO cache_entries(node, dirty, bytes, version, last_access, unsynced) VALUES (?1, 1, 1, 0, 0, 1)", [n as i64])?)).unwrap();
    f.q.recover(false).unwrap();
    assert_eq!(f.state(n), JobState::Queued);
}

#[test]
fn claiming_the_next_upload_does_not_read_the_whole_queue() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("q.db")).unwrap();
    let plan: Vec<String> = db
        .with(|c| {
            let mut st = c.prepare(&format!("EXPLAIN QUERY PLAN {CLAIM_NEXT}"))?;
            let rows = st.query_map([0, i64::MAX], |r| r.get::<_, String>(3))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .unwrap();
    assert!(
        !plan
            .iter()
            .any(|step| step.starts_with("SCAN") || step.contains("TEMP B-TREE")),
        "{plan:?}"
    );
}

#[test]
fn claiming_past_many_blocked_jobs_does_not_walk_them() {
    let f = fx(Duration::ZERO, 3);
    f.db.tx(|c| {
        c.execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 100 UNION ALL SELECT i + 1 FROM n WHERE i < 5099)
             INSERT INTO nodes(id, parent, name, name_key, kind, mtime, ctime)
                 SELECT i, 1, 'b' || i, 'b' || i, 1, 0, 0 FROM n;
             INSERT INTO cache_entries(node, dirty, bytes, version, last_access, write_pending)
                 SELECT id, 1, 1, 0, 0, 1 FROM nodes WHERE id >= 100;
             INSERT INTO upload_jobs(node, state, updated_at)
                 SELECT id, 'queued', 0 FROM nodes WHERE id >= 100;",
        )?;
        Ok(())
    })
    .unwrap();
    let ready = f.queued("ready", 1);
    let claim = || {
        f.db.with(|c| {
            let mut st = c.prepare(CLAIM_NEXT)?;
            let node: i64 = st.query_row([now_ms(), i64::MAX], |r| r.get(0))?;
            Ok((
                node as u64,
                st.get_status(rusqlite::StatementStatus::VmStep),
            ))
        })
        .unwrap()
    };

    let (node, steps) = claim();
    assert_eq!(node, ready);
    assert!(
        steps < 1000,
        "{steps} steps to claim one job past 5000 blocked ones"
    );

    // a finished write makes its job claimable again
    f.db.with(|c| {
        c.execute(
            "UPDATE cache_entries SET write_pending = 0 WHERE node = 4000",
            [],
        )?;
        Ok(())
    })
    .unwrap();
    assert_eq!(claim().0, 4000);
}

#[test]
fn an_upload_that_ends_late_leaves_a_held_job_held() {
    let f = fx(Duration::ZERO, 3);
    let n = f.queued("a", 1);
    f.q.claim_next().unwrap();
    f.q.mark_unverified(n).unwrap();
    f.q.requeue(n).unwrap();
    assert_eq!(f.state(n), JobState::Unverified);
    let failed =
        f.q.fail_attempt(n, &StorageError::transient("net"))
            .unwrap();
    assert_eq!(failed, JobState::Unverified);
    assert_eq!(f.state(n), JobState::Unverified);
}

#[test]
fn an_upload_in_flight_cannot_take_a_job_out_of_unverified() {
    let f = fx(Duration::ZERO, 3);
    let n = f.queued("a", 5);
    f.q.claim_next().unwrap();
    f.q.mark_unverified(n).unwrap();
    f.q.requeue(n).unwrap();
    assert_eq!(f.state(n), JobState::Unverified);
}

/// The package of a job and the first package of its copy.
fn pack_of(f: &Fx, n: u64) -> (Option<i64>, Option<i64>) {
    f.db.with(|c| {
        Ok(c.query_row(
            "SELECT pack, pack_first FROM upload_jobs WHERE node = ?1",
            [n as i64],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    })
    .unwrap()
}

#[test]
fn small_files_are_packaged_by_the_thousand_in_the_order_they_are_queued() {
    let f = fx(Duration::ZERO, 3);
    let large = f.queued("large", (1 << 20) + 1);
    let small: Vec<u64> = (0..1_001).map(|i| f.queued(&format!("{i}"), 10)).collect();
    assert_eq!(pack_of(&f, large), (None, None), "large files stay alone");
    assert_eq!(pack_of(&f, small[0]), (Some(1), Some(1)));
    assert_eq!(pack_of(&f, small[999]), (Some(1), Some(1)));
    assert_eq!(pack_of(&f, small[1_000]), (Some(2), Some(1)));
}

#[test]
fn a_copy_made_after_everything_was_sent_counts_its_packages_from_one() {
    let f = fx(Duration::ZERO, 3);
    let first = f.queued("a", 10);
    f.db.tx(|c| {
        // sent an hour ago
        c.execute(
            "UPDATE upload_jobs SET state = 'remote_confirmed', updated_at = updated_at - 3600000",
            [],
        )?;
        Ok(())
    })
    .unwrap();
    let second = f.queued("b", 10);
    assert_eq!(pack_of(&f, first), (Some(1), Some(1)));
    assert_eq!(pack_of(&f, second), (Some(2), Some(2)));
}

#[test]
fn packaged_files_are_sent_first_then_the_others_largest_first() {
    let f = fx(Duration::ZERO, 3);
    let two = f.queued("two", 2 << 20);
    let small = f.queued("small", 10);
    let five = f.queued("five", 5 << 20);
    let edge = f.queued("edge", 1 << 20);
    let three = f.queued("three", 3 << 20);
    let order: Vec<u64> = std::iter::from_fn(|| f.q.claim_next().unwrap()).collect();
    assert_eq!(order, [small, edge, five, three, two]);
}

/// Regression: uploads that caught up with a copy still going restarted its package numbering.
#[test]
fn a_queue_drained_in_the_middle_of_a_copy_keeps_its_package_numbering() {
    let f = fx(Duration::ZERO, 3);
    f.queued("a", 10);
    f.q.claim_next().unwrap();
    f.db.tx(|c| {
        c.execute(
            "UPDATE upload_jobs SET state = 'remote_confirmed', updated_at = ?1",
            [telefs_now_ms()],
        )?;
        Ok(())
    })
    .unwrap();
    let next = f.queued("b", 10);
    assert_eq!(pack_of(&f, next), (Some(1), Some(1)));
}

fn telefs_now_ms() -> i64 {
    std::time::UNIX_EPOCH.elapsed().unwrap().as_millis() as i64
}
