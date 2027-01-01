//! Direct upload, one test per rule. A panic at a hook point stands in for a crash.

use super::*;
use crate::crypto::{KdfParams, MasterKey, MemoryKeyStore, create_key};
use crate::error::ErrorKind;
use crate::storage::{Fault, MemoryStorage, Op};
use std::sync::atomic::{AtomicBool, Ordering as Seq};
use tokio::time::Instant as Clock;

type Vol = Volume<MemoryStorage>;

const PART: u64 = 1 << 20;
/// Bytes of one write.
const CHUNK: usize = 256 << 10;
/// Five and a half parts.
const LEN: usize = (PART as usize) * 5 + (PART as usize) / 2;
const HOUR: Duration = Duration::from_secs(3600);

struct Fx {
    dir: tempfile::TempDir,
    storage: Arc<MemoryStorage>,
    cfg: VolumeConfig,
    key: Option<MasterKey>,
}

impl Fx {
    /// A drive that stages on disk, or in RAM.
    fn new(ram: bool) -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            storage: Arc::new(MemoryStorage::new()),
            cfg: VolumeConfig {
                part_size: PART,
                block_size: 64 << 10,
                memory_staging: ram,
                staging_limit: ram.then_some(64 * PART),
                queue: QueueConfig {
                    retry_base: Duration::ZERO,
                    max_attempts: 4,
                },
                purge_grace: Duration::ZERO,
                ..VolumeConfig::default()
            },
            key: None,
        }
    }

    /// Open the drive as a new process would, with direct upload on.
    fn open(&self) -> Vol {
        let root = self.dir.path().join("vol");
        let (storage, cfg) = (self.storage.clone(), self.cfg.clone());
        let v = match &self.key {
            Some(key) => Volume::open_encrypted(&root, storage, cfg, key),
            None => Volume::open(&root, storage, cfg),
        }
        .unwrap();
        v.set_direct_upload(true);
        v
    }

    fn puts(&self) -> u64 {
        self.storage.calls(Op::Put)
    }
}

fn content(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| ((i * 31 + i / 4099) % 251) as u8 ^ seed)
        .collect()
}

fn never() -> CancellationToken {
    CancellationToken::new()
}

/// A new file declared `len` bytes long, as Explorer does before it writes.
async fn begin(v: &Vol, path: &str, len: usize) -> Handle {
    let h = v.create(path).unwrap();
    assert!(v.direct_begin(h, len as u64).unwrap(), "{path} goes direct");
    v.truncate(h, len as u64).await.unwrap();
    h
}

async fn write_range(v: &Vol, h: Handle, data: &[u8], from: usize, to: usize) -> Result<()> {
    for at in (from..to).step_by(CHUNK) {
        v.write(h, at as u64, &data[at..to.min(at + CHUNK)]).await?;
    }
    Ok(())
}

async fn send(v: &Vol, h: Handle, data: &[u8]) -> Result<()> {
    write_range(v, h, data, 0, data.len()).await?;
    assert!(v.direct_finish(h, &never()).await?, "it was a direct copy");
    Ok(())
}

async fn copy(v: &Vol, path: &str, data: &[u8]) -> Result<()> {
    let h = begin(v, path, data.len()).await;
    send(v, h, data).await?;
    v.close(h)
}

async fn read_back(v: &Vol, path: &str, len: usize) -> Vec<u8> {
    let h = v.open_file(path).unwrap();
    let data = v.read(h, 0, len).await.unwrap();
    v.close(h).unwrap();
    data
}

fn gone(v: &Vol, path: &str) {
    assert_eq!(v.stat(path).unwrap_err().kind(), ErrorKind::NotFound);
    assert!(v.list("/").unwrap().iter().all(|n| n.kind == NodeKind::Dir));
}

/// Wait until `done`, in the clock of the test.
async fn until(done: impl Fn() -> bool) {
    for _ in 0..100_000 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never happened");
}

fn staged_parts(v: &Vol) -> i64 {
    v.inner
        .db
        .with(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM parts WHERE state = 'staged'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap()
}

/// Move the end of every 24 hour wait into the past.
fn a_day_later(v: &Vol) {
    v.inner
        .db
        .tx(|c| {
            c.execute("UPDATE parts SET keep_until = 1 WHERE keep_until > 0", [])?;
            c.execute(
                "UPDATE upload_attempts SET keep_until = 1 WHERE keep_until > 0",
                [],
            )?;
            Ok(())
        })
        .unwrap();
}

async fn delete_due(v: &Vol) {
    while v.process_deletions(100).await.unwrap() > 0 {}
}

// ---------- done means on the remote ----------

#[tokio::test(start_paused = true)]
async fn when_finish_returns_the_whole_file_is_on_the_remote_and_nothing_was_written_to_disk() {
    for ram in [false, true] {
        let fx = Fx::new(ram);
        let v = fx.open();
        let data = content(LEN, 1);
        copy(&v, "/a", &data).await.unwrap();
        assert_eq!(fx.storage.part_count(), 6, "ram={ram}");
        assert_eq!(fx.storage.stored_bytes(), LEN as u64);
        assert!(
            v.upload_state("/a")
                .unwrap()
                .is_some_and(|job| job.state == crate::queue::JobState::RemoteConfirmed)
        );
        assert_eq!(v.stats().unwrap().storage.local_write_staging_bytes, 0);
        drop(v);
        // the record survived the process
        let v = fx.open();
        assert_eq!(v.stat("/a").unwrap().size, LEN as u64);
        assert_eq!(read_back(&v, "/a", LEN).await, data, "ram={ram}");
    }
}

#[tokio::test(start_paused = true)]
async fn finish_is_held_while_a_part_is_not_confirmed() {
    let fx = Fx::new(false);
    let v = fx.open();
    let data = content(LEN, 2);
    let h = begin(&v, "/a", LEN).await;
    // everything but the tail goes at once; the tail waits for a pass
    write_range(&v, h, &data, 0, LEN - CHUNK).await.unwrap();
    until(|| staged_parts(&v) == 5).await;
    fx.storage.close_gate(Op::Put);
    write_range(&v, h, &data, LEN - CHUNK, LEN).await.unwrap();
    let held = {
        let v = v.clone();
        tokio::spawn(async move { v.direct_finish(h, &never()).await })
    };
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(!held.is_finished(), "one part is not confirmed");
    fx.storage.open_gate(Op::Put);
    assert!(held.await.unwrap().unwrap());
}

#[tokio::test(start_paused = true)]
async fn only_a_new_file_over_one_megabyte_goes_direct_and_only_while_the_option_is_on() {
    let fx = Fx::new(false);
    let v = fx.open();
    let small = v.create("/small").unwrap();
    assert!(!v.direct_begin(small, DIRECT_MIN_BYTES).unwrap());
    let h = v.create("/written").unwrap();
    v.write(h, 0, b"x").await.unwrap();
    assert!(!v.direct_begin(h, LEN as u64).unwrap(), "already written");
    v.set_direct_upload(false);
    let off = v.create("/off").unwrap();
    assert!(!v.direct_begin(off, LEN as u64).unwrap());
    v.set_direct_upload(true);
    let data = content(LEN, 3);
    copy(&v, "/a", &data).await.unwrap();
    let again = v.open_file("/a").unwrap();
    assert!(!v.direct_begin(again, LEN as u64).unwrap(), "an edit");
    assert!(!v.direct_finish(again, &never()).await.unwrap());
}

// ---------- RAM ----------

#[tokio::test(start_paused = true)]
async fn four_copies_at_once_never_hold_more_than_four_parts_in_ram() {
    for ram in [false, true] {
        let fx = Fx::new(ram);
        let v = fx.open();
        fx.storage.set_latency(Duration::from_millis(50));
        let copies: Vec<_> = (0..4u8)
            .map(|i| {
                let v = v.clone();
                tokio::spawn(async move { copy(&v, &format!("/{i}"), &content(LEN, 10 + i)).await })
            })
            .collect();
        for one in copies {
            one.await.unwrap().unwrap();
        }
        let (_, peak) = v.memory_staging_stats();
        assert!(peak > 0, "ram={ram}: the parts were in RAM");
        assert!(
            peak <= DIRECT_PARTS as u64 * PART,
            "ram={ram}: {peak} bytes held"
        );
        for i in 0..4u8 {
            assert_eq!(
                read_back(&v, &format!("/{i}"), LEN).await,
                content(LEN, 10 + i)
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn more_copies_than_parts_share_them_and_none_waits_for_another_to_end() {
    let fx = Fx::new(false);
    let v = fx.open();
    fx.storage.set_latency(Duration::from_millis(50));
    // long enough that the part slots the first copy took before the others came do not count
    let len = 16 * PART as usize;
    let mut handles = Vec::new();
    for i in 0..6 {
        handles.push(begin(&v, &format!("/{i}"), len).await);
    }
    let done = Arc::new(Mutex::new(Vec::new()));
    let copies: Vec<_> = handles
        .iter()
        .enumerate()
        .map(|(i, &h)| {
            let (v, done, all) = (v.clone(), done.clone(), handles.clone());
            tokio::spawn(async move {
                send(&v, h, &content(len, i as u8)).await.unwrap();
                // how far every copy was when this one ended
                let seen: Vec<u64> = all
                    .iter()
                    .map(|&h| v.direct_state(h).unwrap().map_or(len as u64, |s| s.written))
                    .collect();
                lock(&done).push(seen);
            })
        })
        .collect();
    for one in copies {
        one.await.unwrap();
    }
    let first = lock(&done)[0].clone();
    assert!(
        first.iter().all(|&written| written >= len as u64 / 2),
        "{first:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn direct_copies_fit_a_write_buffer_smaller_than_four_parts() {
    let mut fx = Fx::new(true);
    fx.cfg.staging_limit = Some(2 * PART);
    let v = fx.open();
    let data = content(LEN, 30);
    let some = 3 * CHUNK;
    let mut handles = Vec::new();
    for i in 0..DIRECT_PARTS {
        let h = begin(&v, &format!("/{i}"), LEN).await;
        write_range(&v, h, &data, 0, some).await.unwrap();
        handles.push(h);
    }
    for (i, h) in handles.into_iter().enumerate() {
        write_range(&v, h, &data, some, LEN).await.unwrap();
        assert!(v.direct_finish(h, &never()).await.unwrap());
        v.close(h).unwrap();
        assert_eq!(read_back(&v, &format!("/{i}"), LEN).await, data);
    }
}

// ---------- what is kept working ----------

#[tokio::test(start_paused = true)]
async fn an_encrypted_drive_sends_a_direct_copy_encrypted() {
    let mut fx = Fx::new(false);
    let cheap = KdfParams {
        memory_kib: 8,
        iterations: 1,
        parallelism: 1,
    };
    fx.key = Some(create_key(&MemoryKeyStore::new(), "password1", cheap).unwrap());
    let v = fx.open();
    let data = content(LEN, 4);
    copy(&v, "/a", &data).await.unwrap();
    assert!(fx.storage.stored_bytes() > LEN as u64);
    assert!(
        fx.storage
            .all_parts()
            .iter()
            .all(|part| !part.windows(64).any(|w| w == &data[..64]))
    );
    assert_eq!(read_back(&v, "/a", LEN).await, data);
}

#[tokio::test(start_paused = true)]
async fn parts_already_on_the_remote_are_not_sent_again() {
    let fx = Fx::new(false);
    let v = fx.open();
    let data = content(LEN, 5);
    copy(&v, "/a", &data).await.unwrap();
    let sent = fx.puts();
    let h = begin(&v, "/b", LEN).await;
    send(&v, h, &data).await.unwrap();
    assert_eq!(fx.puts(), sent, "nothing was sent twice");
    v.close(h).unwrap();
    assert_eq!(read_back(&v, "/b", LEN).await, data);
}

// ---------- order ----------

#[tokio::test(start_paused = true)]
async fn writes_a_little_out_of_order_stay_direct() {
    let fx = Fx::new(false);
    let v = fx.open();
    let data = content(LEN, 6);
    let h = begin(&v, "/a", LEN).await;
    for pair in (0..LEN).step_by(2 * CHUNK) {
        let second = pair + CHUNK;
        if second < LEN {
            write_range(&v, h, &data, second, LEN.min(second + CHUNK))
                .await
                .unwrap();
        }
        write_range(&v, h, &data, pair, LEN.min(second))
            .await
            .unwrap();
    }
    assert!(v.direct_finish(h, &never()).await.unwrap());
    assert!(v.take_direct_left().is_empty());
    v.close(h).unwrap();
    assert_eq!(read_back(&v, "/a", LEN).await, data);
}

#[tokio::test(start_paused = true)]
async fn a_write_that_jumps_back_leaves_direct_mode_with_every_byte() {
    for ram in [false, true] {
        let fx = Fx::new(ram);
        let v = fx.open();
        let mut data = content(LEN, 7);
        let h = begin(&v, "/a", LEN).await;
        write_range(&v, h, &data, 0, 3 * PART as usize)
            .await
            .unwrap();
        until(|| staged_parts(&v) == 3).await;
        data[10..20].fill(0xEE);
        v.write(h, 10, &data[10..20]).await.unwrap();
        assert_eq!(v.direct_state(h).unwrap(), None, "ram={ram}");
        assert_eq!(v.take_direct_left(), ["a"]);
        write_range(&v, h, &data, 3 * PART as usize, LEN)
            .await
            .unwrap();
        assert!(!v.direct_finish(h, &never()).await.unwrap());
        v.close(h).unwrap();
        for report in v.run_uploads(1).await.unwrap() {
            assert_eq!(report.outcome, UploadOutcome::Confirmed);
        }
        assert_eq!(read_back(&v, "/a", LEN).await, data, "ram={ram}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_jump_more_than_a_part_ahead_leaves_direct_mode() {
    let fx = Fx::new(false);
    let v = fx.open();
    let data = content(LEN, 8);
    let h = begin(&v, "/a", LEN).await;
    write_range(&v, h, &data, 3 * PART as usize, 4 * PART as usize)
        .await
        .unwrap();
    assert_eq!(v.direct_state(h).unwrap(), None);
    write_range(&v, h, &data, 0, 3 * PART as usize)
        .await
        .unwrap();
    write_range(&v, h, &data, 4 * PART as usize, LEN)
        .await
        .unwrap();
    v.close(h).unwrap();
    for report in v.run_uploads(1).await.unwrap() {
        assert_eq!(report.outcome, UploadOutcome::Confirmed);
    }
    assert_eq!(read_back(&v, "/a", LEN).await, data);
}

#[tokio::test(start_paused = true)]
async fn a_complete_copy_closed_without_finish_is_kept_and_sent() {
    let fx = Fx::new(false);
    let v = fx.open();
    let data = content(LEN, 9);
    let h = begin(&v, "/a", LEN).await;
    write_range(&v, h, &data, 0, LEN).await.unwrap();
    v.close(h).unwrap();
    for report in v.run_uploads(1).await.unwrap() {
        assert_eq!(report.outcome, UploadOutcome::Confirmed);
    }
    assert_eq!(read_back(&v, "/a", LEN).await, data);
}

#[tokio::test(start_paused = true)]
async fn a_file_only_sized_by_its_writer_is_kept_as_any_file() {
    let fx = Fx::new(false);
    let v = fx.open();
    let h = begin(&v, "/a", LEN).await;
    v.close(h).unwrap();
    for report in v.run_uploads(1).await.unwrap() {
        assert_eq!(report.outcome, UploadOutcome::Confirmed);
    }
    assert_eq!(read_back(&v, "/a", LEN).await, vec![0; LEN]);
}

#[tokio::test(start_paused = true)]
async fn a_direct_copy_needs_no_room_in_the_disk_queue() {
    let mut fx = Fx::new(false);
    fx.cfg.staging_limit = Some(4 * PART);
    let v = fx.open();
    v.set_direct_upload(false);
    let waiting = v.create("/waiting").unwrap();
    v.write(waiting, 0, &content(3 * PART as usize + CHUNK, 25))
        .await
        .unwrap();
    v.close(waiting).unwrap();
    v.set_direct_upload(true);
    let data = content(LEN, 26);
    copy(&v, "/a", &data).await.unwrap();
    assert_eq!(read_back(&v, "/a", LEN).await, data);
}

// ---------- waits ----------

#[tokio::test(start_paused = true)]
async fn five_minutes_without_progress_end_the_copy_with_an_error_that_can_be_retried() {
    let fx = Fx::new(false);
    let v = fx.open();
    fx.storage.fail_always(Op::Put, Fault::Transient);
    let data = content(LEN, 11);
    let h = begin(&v, "/a", LEN).await;
    let began = Clock::now();
    let writer = {
        let (v, data) = (v.clone(), data.clone());
        tokio::spawn(async move { send(&v, h, &data).await })
    };
    tokio::time::sleep(Duration::from_secs(60)).await;
    let (rows, _) = v.upload_progress(0).unwrap();
    let direct = rows[0].direct.expect("a direct row");
    assert_eq!(direct.wait, Some(DirectWait::Network));
    let left = direct.wait_secs_left.unwrap();
    assert!((200..=241).contains(&left), "{left}");
    fx.storage
        .set_wait_remaining(Some(Duration::from_secs(900)));
    tokio::time::sleep(Duration::from_secs(5)).await;
    let (rows, _) = v.upload_progress(0).unwrap();
    assert_eq!(rows[0].direct.unwrap().wait, Some(DirectWait::Telegram));
    let err = writer.await.unwrap().unwrap_err();
    assert_eq!(err.kind(), ErrorKind::StorageTransient);
    let took = began.elapsed();
    assert!(
        (Duration::from_secs(300)..Duration::from_secs(330)).contains(&took),
        "{took:?}"
    );
    gone(&v, "/a");
    // whoever asks later is not told it is done
    assert!(v.direct_finish(h, &never()).await.is_err());
    v.close(h).unwrap();
    assert!(v.run_uploads(1).await.unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_pause_by_the_person_holds_the_writer_with_no_limit() {
    let fx = Fx::new(false);
    let v = fx.open();
    let data = content(LEN, 12);
    let h = begin(&v, "/a", LEN).await;
    v.pause_all_uploads().unwrap();
    let writer = {
        let (v, data) = (v.clone(), data.clone());
        tokio::spawn(async move { send(&v, h, &data).await })
    };
    tokio::time::sleep(HOUR).await;
    assert!(!writer.is_finished());
    assert_eq!(fx.puts(), 0);
    let (rows, _) = v.upload_progress(0).unwrap();
    let direct = rows[0].direct.unwrap();
    assert_eq!(
        (direct.wait, direct.wait_secs_left),
        (Some(DirectWait::Paused), None)
    );
    v.resume_all_uploads().unwrap();
    writer.await.unwrap().unwrap();
    v.close(h).unwrap();
    assert_eq!(read_back(&v, "/a", LEN).await, data);
}

#[tokio::test(start_paused = true)]
async fn a_waiting_copy_blocks_neither_listing_nor_reading_nor_another_file() {
    let fx = Fx::new(false);
    let v = fx.open();
    v.set_direct_upload(false);
    let h = v.create("/old").unwrap();
    v.write(h, 0, b"old file").await.unwrap();
    v.close(h).unwrap();
    v.set_direct_upload(true);
    fx.storage.close_gate(Op::Put);
    let h = begin(&v, "/a", LEN).await;
    let writer = {
        let v = v.clone();
        tokio::spawn(async move { send(&v, h, &content(LEN, 13)).await })
    };
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!writer.is_finished());
    assert_eq!(v.list("/").unwrap().len(), 2);
    assert_eq!(read_back(&v, "/old", 8).await, b"old file");
    let other = v.create("/other").unwrap();
    v.write(other, 0, b"small").await.unwrap();
    v.close(other).unwrap();
    assert_eq!(v.stats().unwrap().direct_copies, 1);
    fx.storage.open_gate(Op::Put);
    writer.await.unwrap().unwrap();
    assert_eq!(v.stats().unwrap().direct_copies, 0);
}

// ---------- cancel ----------

#[tokio::test(start_paused = true)]
async fn a_cancel_from_either_side_leaves_no_file_and_deletes_what_was_sent() {
    for way in ["windows", "delete", "app", "all"] {
        let fx = Fx::new(false);
        let v = fx.open();
        let data = content(LEN, 14);
        let h = begin(&v, "/a", LEN).await;
        write_range(&v, h, &data, 0, 3 * PART as usize)
            .await
            .unwrap();
        until(|| staged_parts(&v) == 3).await;
        match way {
            "windows" => v.direct_cancel(h).unwrap(),
            "delete" => v.delete("/a").unwrap(),
            "app" => {
                let (rows, _) = v.upload_progress(0).unwrap();
                assert!(
                    v.cancel_upload("/a", rows[0].node, rows[0].publication_id)
                        .unwrap()
                );
            }
            _ => {
                v.cancel_all_uploads().unwrap();
            }
        }
        gone(&v, "/a");
        assert!(
            write_range(&v, h, &data, 3 * PART as usize, LEN)
                .await
                .is_err(),
            "{way}: the writer stops"
        );
        v.close(h).unwrap();
        delete_due(&v).await;
        assert_eq!(fx.storage.part_count(), 0, "{way}");
        assert!(v.trash().unwrap().is_empty(), "{way}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_deletion_that_fails_is_tried_again_and_never_forgotten() {
    let fx = Fx::new(false);
    let v = fx.open();
    let data = content(LEN, 15);
    let h = begin(&v, "/a", LEN).await;
    write_range(&v, h, &data, 0, 3 * PART as usize)
        .await
        .unwrap();
    until(|| staged_parts(&v) == 3).await;
    fx.storage.fail_always(Op::Delete, Fault::Transient);
    v.direct_cancel(h).unwrap();
    for _ in 0..40 {
        v.process_deletions(100).await.unwrap();
    }
    assert_eq!(fx.storage.part_count(), 3);
    fx.storage.clear_faults();
    delete_due(&v).await;
    assert_eq!(fx.storage.part_count(), 0);
}

// ---------- a request Windows gave up on ----------

#[tokio::test(start_paused = true)]
async fn a_request_windows_gave_up_on_is_an_interruption_and_keeps_the_parts() {
    for held in [false, true] {
        let fx = Fx::new(false);
        let v = fx.open();
        let data = content(LEN, 27);
        let h = begin(&v, "/a", LEN).await;
        write_range(&v, h, &data, 0, 3 * PART as usize)
            .await
            .unwrap();
        until(|| staged_parts(&v) == 3).await;
        let token = CancellationToken::new();
        let err = if held {
            fx.storage.close_gate(Op::Put);
            write_range(&v, h, &data, 3 * PART as usize, LEN)
                .await
                .unwrap();
            let (waiting, given_up) = (v.clone(), token.clone());
            let finish = tokio::spawn(async move { waiting.direct_finish(h, &given_up).await });
            tokio::time::sleep(Duration::from_secs(1)).await;
            token.cancel();
            finish.await.unwrap().unwrap_err()
        } else {
            token.cancel();
            v.write_cancellable(h, 3 * PART, &data[..CHUNK], &token)
                .await
                .unwrap_err()
        };
        assert_eq!(err.kind(), ErrorKind::Cancelled, "held={held}");
        fx.storage.open_gate(Op::Put);
        gone(&v, "/a");
        delete_due(&v).await;
        assert_eq!(fx.storage.part_count(), 3, "held={held}: kept");
        // the person's own cancel, told after the request was given up
        v.direct_cancel(h).unwrap();
        delete_due(&v).await;
        assert_eq!(fx.storage.part_count(), 0, "held={held}: deleted");
    }
}

// ---------- only Telegram and the network are waited for five minutes ----------

#[tokio::test(start_paused = true)]
async fn a_writer_that_stops_writing_is_held_with_no_limit() {
    let fx = Fx::new(false);
    let v = fx.open();
    let data = content(LEN, 28);
    let h = begin(&v, "/a", LEN).await;
    // as a copy paused in Explorer: two parts and a half, then nothing
    let some = 2 * PART as usize + 2 * CHUNK;
    write_range(&v, h, &data, 0, some).await.unwrap();
    tokio::time::sleep(HOUR).await;
    let state = v.direct_state(h).unwrap().expect("still running");
    assert_eq!(state.transfer.wait, None);
    write_range(&v, h, &data, some, LEN).await.unwrap();
    assert!(v.direct_finish(h, &never()).await.unwrap());
    v.close(h).unwrap();
    assert_eq!(read_back(&v, "/a", LEN).await, data);
}

#[tokio::test(start_paused = true)]
async fn a_copy_waiting_for_the_others_never_fails_for_it_and_says_so() {
    let fx = Fx::new(false);
    let v = fx.open();
    let data = content(LEN, 29);
    let mut holders = Vec::new();
    for i in 0..DIRECT_PARTS {
        let h = begin(&v, &format!("/{i}"), LEN).await;
        write_range(&v, h, &data, 0, CHUNK).await.unwrap();
        holders.push(h);
    }
    let last = begin(&v, "/last", LEN).await;
    let writer = {
        let (v, data) = (v.clone(), data.clone());
        tokio::spawn(async move { send(&v, last, &data).await })
    };
    tokio::time::sleep(HOUR).await;
    assert!(!writer.is_finished());
    let transfer = v.direct_state(last).unwrap().expect("running").transfer;
    assert_eq!(
        (transfer.wait, transfer.wait_secs_left),
        (Some(DirectWait::OtherCopies), None)
    );
    for h in holders {
        v.direct_cancel(h).unwrap();
    }
    writer.await.unwrap().unwrap();
    v.close(last).unwrap();
    assert_eq!(read_back(&v, "/last", LEN).await, data);
}

// ---------- half way ----------

#[tokio::test(start_paused = true)]
async fn an_error_half_way_keeps_the_sent_parts_a_day_for_the_same_content() {
    let fx = Fx::new(false);
    let v = fx.open();
    let data = content(LEN, 16);
    fx.storage.fail_nth(Op::Put, 4, Fault::Permanent);
    let err = copy(&v, "/a", &data).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::StoragePermanent);
    gone(&v, "/a");
    fx.storage.clear_faults();
    delete_due(&v).await;
    let kept = fx.storage.part_count();
    assert!(kept >= 3, "{kept}");
    let sent = fx.puts();
    let h = begin(&v, "/b", LEN).await;
    write_range(&v, h, &data, 0, LEN).await.unwrap();
    assert!(v.direct_finish(h, &never()).await.unwrap());
    assert_eq!(
        fx.puts() - sent,
        6 - kept as u64,
        "a confirmed part is not sent again"
    );
    v.close(h).unwrap();
    assert_eq!(read_back(&v, "/b", LEN).await, data);
    a_day_later(&v);
    delete_due(&v).await;
    assert_eq!(fx.storage.part_count(), 6, "the file keeps its parts");
    assert_eq!(read_back(&v, "/b", LEN).await, data);
}

#[tokio::test(start_paused = true)]
async fn after_a_day_the_kept_parts_are_deleted() {
    let fx = Fx::new(false);
    let v = fx.open();
    let data = content(LEN, 17);
    let h = begin(&v, "/a", LEN).await;
    write_range(&v, h, &data, 0, 3 * PART as usize)
        .await
        .unwrap();
    until(|| staged_parts(&v) == 3).await;
    // closed half way: the program writing it went away
    v.close(h).unwrap();
    gone(&v, "/a");
    delete_due(&v).await;
    assert_eq!(fx.storage.part_count(), 3);
    a_day_later(&v);
    delete_due(&v).await;
    assert_eq!(fx.storage.part_count(), 0);
}

#[tokio::test(start_paused = true)]
async fn other_content_under_the_same_name_and_size_is_sent_anew() {
    let fx = Fx::new(false);
    let v = fx.open();
    let h = begin(&v, "/a", LEN).await;
    write_range(&v, h, &content(LEN, 18), 0, 3 * PART as usize)
        .await
        .unwrap();
    until(|| staged_parts(&v) == 3).await;
    v.close(h).unwrap();
    let sent = fx.puts();
    let other = content(LEN, 19);
    copy(&v, "/a", &other).await.unwrap();
    assert_eq!(fx.puts() - sent, 6);
    assert_eq!(read_back(&v, "/a", LEN).await, other);
}

#[tokio::test(start_paused = true)]
async fn an_answer_lost_after_the_remote_stored_a_part_does_not_send_it_twice() {
    let fx = Fx::new(false);
    let v = fx.open();
    let data = content(LEN, 20);
    fx.storage.lose_answers(2);
    copy(&v, "/a", &data).await.unwrap();
    assert_eq!(fx.storage.part_count(), 6, "no part is stored twice");
    assert_eq!(fx.puts(), 6, "no part is sent twice");
    assert_eq!(read_back(&v, "/a", LEN).await, data);
}

#[tokio::test(start_paused = true)]
async fn a_part_whose_answer_was_lost_serves_the_next_copy() {
    let fx = Fx::new(false);
    let v = fx.open();
    let data = content(LEN, 21);
    let h = begin(&v, "/a", LEN).await;
    fx.storage.lose_answers(1);
    fx.storage.fail_nth(Op::Put, 2, Fault::Permanent);
    assert!(send(&v, h, &data).await.is_err());
    v.close(h).unwrap();
    fx.storage.clear_faults();
    fx.storage.lose_answers(0);
    delete_due(&v).await;
    let (kept, sent) = (fx.storage.part_count() as u64, fx.puts());
    assert!(kept >= 1);
    copy(&v, "/a", &data).await.unwrap();
    assert_eq!(fx.puts() - sent, 6 - kept);
    assert_eq!(read_back(&v, "/a", LEN).await, data);
}

fn paused_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap()
}

/// Every step of a direct copy, in order; the process dies at each in turn.
#[test]
fn a_crash_between_every_two_steps_leaves_no_half_file_and_keeps_the_sent_parts() {
    for (point, ram) in [
        "direct.begun",
        "write.step",
        "spill.planned",
        "spill.journaled",
        "spill.sent",
        "spill.recorded",
        "upload.checked",
        "upload.publish",
        "upload.published",
    ]
    .into_iter()
    .flat_map(|point| [(point, false), (point, true)])
    {
        let fx = Fx::new(ram);
        let v = fx.open();
        let data = content(LEN, 22);
        let hit = Arc::new(AtomicBool::new(false));
        let flag = hit.clone();
        v.set_hook(move |p| {
            if p == point {
                flag.store(true, Seq::SeqCst);
                panic!("simulated crash at {point}");
            }
        });
        let runtime = paused_runtime();
        // a panic on the writer's own path unwinds out of here; one on a task it started is
        // seen through the flag
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            runtime.block_on(async {
                tokio::select! {
                    _ = copy(&v, "/a", &data) => {}
                    () = until(|| hit.load(Seq::SeqCst)) => {}
                }
            })
        }));
        // the process is gone, with whatever it was doing
        drop(runtime);
        assert!(hit.load(Seq::SeqCst), "the volume reached {point}");
        drop(v);
        let v = fx.open();
        paused_runtime().block_on(async {
            if point == "upload.published" {
                assert_eq!(read_back(&v, "/a", LEN).await, data, "{point}");
                return;
            }
            gone(&v, "/a");
            delete_due(&v).await;
            assert!(v.run_uploads(1).await.unwrap().is_empty(), "{point}");
            let (kept, sent) = (fx.storage.part_count() as u64, fx.puts());
            copy(&v, "/a", &data).await.unwrap();
            assert_eq!(fx.puts() - sent, 6 - kept, "{point} ram={ram}");
            assert_eq!(read_back(&v, "/a", LEN).await, data, "{point}");
            a_day_later(&v);
            delete_due(&v).await;
            assert_eq!(fx.storage.part_count(), 6, "{point}: no orphan is left");
        });
    }
}

#[tokio::test(start_paused = true)]
async fn a_drive_going_away_stops_the_held_writer_and_keeps_the_sent_parts() {
    for way in ["interrupt", "quiesce", "abandon"] {
        let fx = Fx::new(false);
        let v = fx.open();
        let data = content(LEN, 23);
        let h = begin(&v, "/a", LEN).await;
        write_range(&v, h, &data, 0, 3 * PART as usize)
            .await
            .unwrap();
        until(|| staged_parts(&v) == 3).await;
        fx.storage.close_gate(Op::Put);
        let writer = {
            let (v, data) = (v.clone(), data.clone());
            tokio::spawn(async move {
                match write_range(&v, h, &data, 3 * PART as usize, LEN).await {
                    Ok(()) => v.direct_finish(h, &never()).await,
                    Err(e) => Err(e),
                }
            })
        };
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(v.direct_copies(), 1);
        match way {
            "interrupt" => assert_eq!(v.interrupt_direct_copies(), 1),
            "quiesce" => v.quiesce(),
            _ => v.abandon(h).unwrap(),
        }
        assert!(writer.await.unwrap().is_err(), "{way}");
        assert_eq!(v.direct_copies(), 0);
        assert_eq!(v.persist_pending_writes_to_disk().unwrap(), 0, "{way}");
        gone(&v, "/a");
        fx.storage.open_gate(Op::Put);
        delete_due(&v).await;
        assert!(fx.storage.part_count() >= 3, "{way}");
        assert!(v.unverified().unwrap().is_empty());
    }
}

// ---------- refusal ----------

#[tokio::test(start_paused = true)]
async fn a_drive_that_may_not_send_refuses_the_copy_at_once() {
    let fx = Fx::new(false);
    let v = fx.open();
    let h = v.create("/a").unwrap();
    v.set_direct_gate(|| false);
    let err = v.direct_begin(h, LEN as u64).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::ReadOnly);
    v.set_direct_gate(|| true);
    v.set_write_blocked(true);
    let err = v.direct_begin(h, LEN as u64).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::ReadOnly);
}

#[tokio::test(start_paused = true)]
async fn a_drive_that_stops_being_able_to_send_ends_the_copy_at_once() {
    let fx = Fx::new(false);
    let v = fx.open();
    let may = Arc::new(AtomicBool::new(true));
    let gate = may.clone();
    v.set_direct_gate(move || gate.load(Seq::SeqCst));
    let h = begin(&v, "/a", LEN).await;
    fx.storage.close_gate(Op::Put);
    let writer = {
        let v = v.clone();
        tokio::spawn(async move { send(&v, h, &content(LEN, 24)).await })
    };
    tokio::time::sleep(Duration::from_secs(1)).await;
    let began = Clock::now();
    may.store(false, Seq::SeqCst);
    assert_eq!(
        writer.await.unwrap().unwrap_err().kind(),
        ErrorKind::ReadOnly
    );
    assert!(began.elapsed() < Duration::from_secs(10));
    gone(&v, "/a");
}
