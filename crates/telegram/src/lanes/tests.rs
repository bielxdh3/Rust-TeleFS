use super::*;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

#[test]
fn the_global_upload_chunk_window_is_capped_at_128() {
    assert_eq!(
        MAX_UPLOAD_CONNECTIONS, 8,
        "keep the existing connection ceiling"
    );
    assert_eq!(MAX_UPLOAD_CHUNKS_IN_FLIGHT, 128);
}

#[test]
fn the_adaptive_window_grows_only_with_full_faster_windows() {
    let controller = UploadController::default();
    assert_eq!(controller.window_limit(), 64);
    let start = Instant::now();
    let bytes = 512 * 1024;

    for _ in 0..32 {
        controller.succeeded(bytes, start, start + Duration::from_secs(1));
    }
    assert_eq!(controller.window_limit(), 80);
    assert_eq!(controller.connections(), 5);

    let slower_start = start + Duration::from_secs(1);
    for _ in 0..40 {
        controller.succeeded(
            bytes,
            slower_start,
            slower_start + Duration::from_millis(1_250),
        );
    }
    assert_eq!(
        controller.window_limit(),
        80,
        "a full window with unchanged bytes per second does not grow"
    );
}

#[test]
fn rising_chunk_rtt_without_a_throughput_gain_reduces_the_window_by_one_quarter() {
    let controller = UploadController::default();
    let start = Instant::now();
    let bytes = 512 * 1024;

    for _ in 0..32 {
        controller.succeeded(bytes, start, start + Duration::from_secs(1));
    }
    let slower_start = start + Duration::from_secs(1);
    for _ in 0..40 {
        controller.succeeded(bytes, slower_start, slower_start + Duration::from_secs(2));
    }

    assert_eq!(
        controller.connections(),
        5,
        "RTT backoff leaves the connection ceiling alone"
    );
    assert_eq!(controller.window_limit(), 60);
}
use crate::error::TgError;
use std::time::{Duration, Instant};

fn progress_for_lanes() -> Vec<Progress> {
    (0..MAX_UPLOAD_CONNECTIONS)
        .map(|_| Progress::default())
        .collect()
}

#[test]
fn chunks_go_round_robin_over_all_the_connections() {
    let board = LaneBoard::new(7);
    board.set_connections(8);
    let now = Instant::now();
    let progress = progress_for_lanes();
    let mut per_lane = [0usize; 8];
    for part in 0..64 {
        per_lane[board.pick(part, now, &progress, 512 * 1024)] += 1;
    }
    assert_eq!(per_lane, [8; 8]);
}

#[test]
fn lane_selection_moves_new_chunks_away_from_a_large_slow_backlog() {
    let board = LaneBoard::new(7);
    board.set_connections(8);
    let now = Instant::now();
    let progress = progress_for_lanes();
    {
        let mut slow = progress[0].lock();
        slow.in_flight = 8;
        slow.in_flight_bytes = 8 * 512 * 1024;
        slow.round_trip_time = Some(Duration::from_secs(10));
    }

    assert_eq!(progress[0].in_flight(), 8);
    assert_eq!(board.pick(0, now, &progress, 512 * 1024), 1);
}

#[test]
fn lane_selection_uses_measured_drain_rate_when_round_trip_is_the_same() {
    let board = LaneBoard::new(1);
    board.set_connections(2);
    let now = Instant::now();
    let progress: Vec<_> = (0..2).map(|_| Progress::default()).collect();
    for lane in &progress {
        lane.answered(Duration::from_secs(1));
    }
    progress[0].lock().upload_rate_bytes_per_sec = Some(281_250);
    progress[1].lock().upload_rate_bytes_per_sec = Some(2_812_500);

    assert_eq!(board.pick(0, now, &progress, 512 * 1024), 1);
}

#[tokio::test(start_paused = true)]
async fn unknown_connections_allow_two_probes_then_reuse_the_measured_lane() {
    let board = std::sync::Arc::new(LaneBoard::new(2));
    board.set_connections(3);
    let progress: std::sync::Arc<Vec<_>> =
        std::sync::Arc::new((0..3).map(|_| Progress::default()).collect());
    let mut probes = Vec::new();

    for part in 0..6 {
        let (lane, probe) = tokio::time::timeout(
            Duration::from_millis(100),
            board.pick_for_upload(part, &progress, 512 * 1024),
        )
        .await
        .expect("each unmeasured lane should accept two bounded probe chunks");
        assert_eq!(lane, (part % 3) as usize);
        assert!(probe.is_some());
        let mut state = progress[lane].lock();
        state.in_flight += 1;
        state.in_flight_bytes += 512 * 1024;
        drop(state);
        probes.push((lane, probe));
    }

    let next_board = board.clone();
    let next_progress = progress.clone();
    let waiting = tokio::spawn(async move {
        next_board
            .pick_for_upload(3, &next_progress, 512 * 1024)
            .await
    });
    tokio::task::yield_now().await;
    assert!(
        !waiting.is_finished(),
        "an unknown lane exceeded two probes"
    );

    progress[1].answered(Duration::from_millis(500));
    {
        let mut state = progress[1].lock();
        state.in_flight = 0;
        state.in_flight_bytes = 0;
    }
    probes.retain(|(lane, _)| *lane != 1);
    let (lane, probe) = tokio::time::timeout(Duration::from_secs(1), waiting)
        .await
        .expect("a measured lane should take the waiting chunk")
        .unwrap();
    assert_eq!(lane, 1);
    assert!(probe.is_none());
}

#[test]
fn chunk_rtt_percentiles_use_the_recent_completed_requests() {
    let progress = Progress::default();
    for millis in [10, 20, 30, 40, 100] {
        progress.answered(Duration::from_millis(millis));
    }
    let mut samples = progress.take_round_trip_samples();
    assert_eq!(
        percentiles(&mut samples),
        Some((Duration::from_millis(30), Duration::from_millis(100)))
    );
    assert!(progress.take_round_trip_samples().is_empty());
}

#[test]
fn a_flood_wait_on_one_connection_parks_only_that_one() {
    let board = LaneBoard::new(7);
    board.set_connections(8);
    let now = Instant::now();
    let progress = progress_for_lanes();
    board.park(3, now + Duration::from_secs(30));
    assert_eq!(board.parked(now), 1);
    for part in 0..64u32 {
        let lane = board.pick(part, now, &progress, 512 * 1024);
        assert_ne!(lane, 3, "chunk {part} went to the parked connection");
        if part % 8 != 3 {
            assert_eq!(lane, (part % 8) as usize, "chunk {part} moved needlessly");
        }
    }
}

#[test]
fn a_parked_connection_comes_back_when_its_wait_is_over() {
    let board = LaneBoard::new(7);
    board.set_connections(8);
    let now = Instant::now();
    let progress = progress_for_lanes();
    board.park(5, now + Duration::from_secs(10));
    assert_ne!(board.pick(5, now, &progress, 512 * 1024), 5);
    let later = now + Duration::from_secs(11);
    assert_eq!(board.parked(later), 0);
    assert_eq!(board.pick(5, later, &progress, 512 * 1024), 5);
}

#[test]
fn the_main_connection_is_never_parked_and_catches_the_chunks_when_all_others_are() {
    let board = LaneBoard::new(3);
    let now = Instant::now();
    board.park(0, now + Duration::from_secs(60));
    for lane in 1..=3 {
        board.park(lane, now + Duration::from_secs(60));
    }
    assert_eq!(board.parked(now), 3);
    let progress = progress_for_lanes();
    for part in 0..16 {
        assert_eq!(board.pick(part, now, &progress, 512 * 1024), 0);
    }
}

#[test]
fn only_flood_waits_and_connection_errors_park_a_connection() {
    assert_eq!(
        park_for(&TgError::rpc(420, "FLOOD_WAIT", Some(12))),
        Some(Duration::from_secs(12))
    );
    assert_eq!(
        park_for(&TgError::Io("connection reset".into())),
        Some(Duration::from_secs(5))
    );
    assert_eq!(
        park_for(&TgError::rpc(400, "FILE_PART_INVALID", None)),
        None
    );
}

#[test]
fn a_premium_flood_wait_parks_the_connection_for_its_full_wait() {
    // FLOOD_PREMIUM_WAIT is the same throttle for accounts without Premium: it parks like FLOOD_WAIT
    let error = TgError::rpc(420, "FLOOD_PREMIUM_WAIT", Some(30));
    assert_eq!(flood_wait(&error), Some(Duration::from_secs(30)));
    assert_eq!(park_for(&error), Some(Duration::from_secs(30)));
}

#[test]
fn a_stall_parks_its_connection_but_does_not_cut_the_pool() {
    // a silent connection (or a saturated uplink) is not a reset: it is parked, and only a reset,
    // a connection error or a flood wait halves the pool
    let stall = TgError::Io("chunk 3 got no answer within 36s".into());
    assert_eq!(park_for(&stall), Some(Duration::from_secs(5)));
    assert!(!cuts_pool(&stall, true));
    assert!(cuts_pool(&TgError::Io("connection reset".into()), false));
    assert!(cuts_pool(&TgError::rpc(420, "FLOOD_WAIT", Some(9)), false));
    assert!(!cuts_pool(
        &TgError::rpc(400, "FILE_PART_INVALID", None),
        false
    ));
}

#[test]
fn cutting_the_pool_leaves_the_senders_above_it_idle_to_close() {
    // a smaller pool only stops picking the senders above it: they keep their sockets open
    // unless they are closed, so they are named here to be closed
    assert_eq!(idle_upload_lanes(4, 7), 3..7);
    assert_eq!(idle_upload_lanes(8, 7), 7..7);
    assert_eq!(idle_upload_lanes(1, 7), 0..7);
}

#[test]
fn a_refused_key_on_an_upload_connection_rebuilds_that_connection() {
    // an upload connection works on its own copy of the session: when Telegram refuses that copy,
    // the connection is rebuilt from the session; the main connection's key is the session's own
    let refused = TgError::rpc(401, "AUTH_KEY_UNREGISTERED", None);
    assert!(rebuilds_upload_connection(2, &refused));
    assert!(!rebuilds_upload_connection(0, &refused));
    assert!(!rebuilds_upload_connection(
        2,
        &TgError::rpc(400, "FILE_PART_INVALID", None)
    ));
}

#[test]
fn a_second_stall_episode_on_one_upload_connection_rebuilds_only_that_one() {
    let stalls = LaneStalls::new();
    let t0 = Instant::now();
    assert_eq!(stalls.stalled(2, t0), StallVerdict::Noted);
    assert_eq!(
        stalls.stalled(3, t0 + Duration::from_secs(1)),
        StallVerdict::Noted,
        "another connection's first stall is its own episode"
    );
    assert_eq!(
        stalls.stalled(2, t0 + Duration::from_secs(30)),
        StallVerdict::Rebuild,
        "a second, separate episode within two minutes asks for the rebuild of connection 2"
    );
}

#[test]
fn without_upload_senders_everything_goes_over_the_main_connection() {
    let board = LaneBoard::new(0);
    let progress = progress_for_lanes();
    assert!((0..100).all(|part| board.pick(part, Instant::now(), &progress, 512 * 1024) == 0));
}

#[test]
fn the_upload_pool_starts_at_four_and_rising_chunk_batches_grow_to_eight() {
    let controller = UploadController::default();
    assert_eq!(controller.connections(), 4);

    let start = Instant::now();
    let mut seconds = 1;
    while controller.connections() < 8 {
        let samples = controller.connections() * UPLOAD_CHUNKS_IN_FLIGHT_PER_PART;
        for _ in 0..samples {
            controller.succeeded(
                512 * 1024,
                start + Duration::from_secs(seconds - 1),
                start + Duration::from_secs(seconds),
            );
        }
        seconds += 1;
    }
    let samples = 8 * UPLOAD_CHUNKS_IN_FLIGHT_PER_PART;
    for _ in 0..samples {
        controller.succeeded(
            512 * 1024,
            start + Duration::from_secs(seconds - 1),
            start + Duration::from_secs(seconds),
        );
    }
    assert_eq!(controller.connections(), 8, "the hard maximum is eight");
}

#[test]
fn waiting_with_nothing_on_the_wire_does_not_lower_the_measured_goodput() {
    let controller = UploadController::default();
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    for _ in 0..32 {
        controller.succeeded(512 * 1024, at(0), at(1_000));
    }
    assert_eq!(controller.window_limit(), 80);

    // 40 chunks in one second of transfer, split by ten seconds in a queue or a retry pause
    for _ in 0..20 {
        controller.succeeded(512 * 1024, at(1_000), at(1_500));
    }
    for _ in 0..20 {
        controller.succeeded(512 * 1024, at(11_500), at(12_000));
    }
    assert_eq!(controller.window_limit(), 96, "20 MiB/s beats 16 MiB/s");
}

#[test]
fn a_sample_covers_a_fixed_interval_of_transfer_however_fast_chunks_confirm() {
    let controller = UploadController::default();
    controller.set_connections(MAX_UPLOAD_CONNECTIONS);
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    for _ in 0..MAX_UPLOAD_CONNECTIONS * UPLOAD_CHUNKS_IN_FLIGHT_PER_PART {
        controller.succeeded(1 << 20, at(0), at(100));
    }
    assert!(
        controller.take_cap_batch().is_none(),
        "100 ms is too short to judge"
    );
    controller.succeeded(1 << 20, at(100), at(500));
    let (_, bytes_per_sec) = controller.take_cap_batch().expect("the interval ended");
    let confirmed = (MAX_UPLOAD_CONNECTIONS * UPLOAD_CHUNKS_IN_FLIGHT_PER_PART + 1) << 20;
    assert!((bytes_per_sec - confirmed as f64 / 0.5).abs() < 1.0);
}

#[test]
fn a_reset_burst_halves_the_pool_to_a_minimum_of_two() {
    let controller = UploadController::default();
    assert_eq!(controller.failed(), Some((4, 2)));
    assert_eq!(controller.failed(), None);
    assert_eq!(controller.connections(), 2);
    assert_eq!(controller.lowest_connections(), 2);
}

#[tokio::test(start_paused = true)]
async fn the_growth_cooldown_is_timed_on_the_clock_the_lanes_use() {
    // Paused time has moved 100s before the cut. The cut starts a 60s cooldown on the lanes clock,
    // so growth waits until 160s. A controller that read the real clock would end the cooldown
    // about 60s after the real cut, which is inside this window.
    tokio::time::advance(Duration::from_secs(100)).await;
    let controller = UploadController::default();
    assert_eq!(controller.failed(), Some((4, 2)));
    tokio::time::advance(Duration::from_secs(30)).await;

    let started = now();
    for _ in 0..2 * UPLOAD_CHUNKS_IN_FLIGHT_PER_PART {
        controller.succeeded(512 * 1024, started, now());
    }
    assert_eq!(
        controller.connections(),
        2,
        "the cooldown still applies 30s after the cut"
    );
}

#[test]
fn a_chunk_batch_after_a_reset_can_grow_from_the_reduced_pool() {
    let controller = UploadController::default();
    let start = Instant::now();
    let bytes = 512 * 1024;

    for _ in 0..4 * UPLOAD_CHUNKS_IN_FLIGHT_PER_PART {
        controller.succeeded(bytes, start, start + Duration::from_secs(1));
    }
    assert_eq!(controller.connections(), 5);
    assert_eq!(controller.failed(), Some((5, 2)));

    for _ in 0..2 * UPLOAD_CHUNKS_IN_FLIGHT_PER_PART {
        controller.succeeded(
            bytes,
            start + Duration::from_secs(61),
            start + Duration::from_secs(62),
        );
    }
    assert_eq!(
        controller.connections(),
        3,
        "a post-reset chunk batch should establish a fresh throughput baseline"
    );
}

#[test]
fn stalls_of_one_freeze_are_one_episode_and_two_episodes_ask_for_a_rebuild() {
    let watch = StallWatch::default();
    let now = Instant::now();
    // eight requests time out together: one episode, no rebuild
    for i in 0..8 {
        assert_eq!(
            watch.episode(now + Duration::from_millis(100 * i)),
            StallVerdict::Noted
        );
    }
    // a separate episode 30 s later: rebuild
    assert_eq!(
        watch.episode(now + Duration::from_secs(30)),
        StallVerdict::Rebuild
    );
    // its own burst of timeouts does not count again
    assert_eq!(
        watch.episode(now + Duration::from_secs(31)),
        StallVerdict::Noted
    );
}

#[test]
fn a_stall_long_after_the_first_episode_starts_over() {
    let watch = StallWatch::default();
    let now = Instant::now();
    assert_eq!(watch.episode(now), StallVerdict::Noted);
    assert_eq!(
        watch.episode(now + Duration::from_secs(3600)),
        StallVerdict::Noted
    );
}

#[test]
fn a_stall_soon_after_a_rebuild_says_the_new_connection_is_stuck_too() {
    let watch = StallWatch::default();
    let now = Instant::now();
    assert_eq!(watch.episode(now), StallVerdict::Noted);
    assert_eq!(
        watch.episode(now + Duration::from_secs(20)),
        StallVerdict::Rebuild
    );
    assert_eq!(
        watch.episode(now + Duration::from_secs(50)),
        StallVerdict::StillStuck
    );
    assert_eq!(
        watch.episode(now + Duration::from_secs(1000)),
        StallVerdict::Noted
    );
}

#[test]
fn a_chunk_batch_at_the_cap_reports_its_rate_once() {
    let controller = UploadController::default();
    controller.set_connections(MAX_UPLOAD_CONNECTIONS);
    let start = Instant::now();
    let end = start + Duration::from_secs(1);
    for _ in 0..MAX_UPLOAD_CONNECTIONS * UPLOAD_CHUNKS_IN_FLIGHT_PER_PART {
        controller.succeeded(1 << 20, start, end);
    }
    let (connections, bytes_per_sec) = controller.take_cap_batch().expect("a batch at the cap");
    assert_eq!(connections, MAX_UPLOAD_CONNECTIONS);
    assert!((bytes_per_sec - 64.0 * 1024.0 * 1024.0).abs() < 1.0);
    assert!(controller.take_cap_batch().is_none());
}

#[test]
fn a_chunk_with_no_answer_parks_its_connection_like_a_connection_error() {
    let stall = TgError::Io(format!(
        "chunk 3 got no answer within {CHUNK_STALL_FLOOR:?}"
    ));
    assert_eq!(park_for(&stall), Some(Duration::from_secs(5)));
}

#[test]
fn an_initial_chunk_timeout_keeps_the_slow_path_bootstrap_limit() {
    let progress = Progress::default();
    assert_eq!(chunk_stall(&progress, 0), Duration::from_secs(23));
    assert_eq!(
        chunk_stall(&progress, 512 * 1024),
        Duration::from_millis(41_400)
    );
    let timeout = Duration::from_secs(30);
    assert!(scaled_for_chunk(timeout, 512 * 1024) > chunk_stall(&progress, 512 * 1024));
    assert_eq!(
        scaled_for_chunk(timeout, 1 << 30),
        scaled_for_chunk(timeout, 512 * 1024)
    );
}

#[test]
fn the_pool_does_not_grow_for_a_minute_after_a_reset_burst() {
    let controller = UploadController::default();
    let start = Instant::now();
    let bytes = 512 * 1024;
    assert_eq!(controller.failed(), Some((4, 2)));

    for _ in 0..2 * UPLOAD_CHUNKS_IN_FLIGHT_PER_PART {
        controller.succeeded(
            bytes,
            start + Duration::from_secs(29),
            start + Duration::from_secs(30),
        );
    }
    assert_eq!(controller.connections(), 2, "still cooling down");

    for _ in 0..2 * UPLOAD_CHUNKS_IN_FLIGHT_PER_PART {
        controller.succeeded(
            bytes,
            start + Duration::from_millis(61_500),
            start + Duration::from_secs(62),
        );
    }
    assert_eq!(
        controller.connections(),
        3,
        "growth resumes after the cool-down"
    );
}

#[test]
#[cfg(feature = "grammers")]
fn uploads_connections_do_not_retry_inside_the_library_so_resets_reach_the_controller() {
    use grammers_mtsender::{InvocationError, RetryContext};
    let params = crate::grammers_impl::upload_connection_params();
    let context = |error| RetryContext {
        fail_count: std::num::NonZeroU32::MIN,
        slept_so_far: Duration::ZERO,
        error,
    };
    let reset = InvocationError::Io(std::io::Error::from(std::io::ErrorKind::ConnectionReset));
    assert!(
        params.retry_policy.should_retry(&context(reset)).is_break(),
        "a reset swallowed by the library never lowers the pool"
    );
}

#[test]
fn one_reset_burst_halves_the_pool_once_and_never_below_two() {
    let controller = UploadController::default();
    controller.set_connections(8);
    let t0 = Instant::now();

    // eight connections die within 100 ms: one halving, not eight
    assert_eq!(controller.failed_at(t0), Some((8, 4)));
    for i in 1..8 {
        assert_eq!(
            controller.failed_at(t0 + Duration::from_millis(12 * i)),
            None
        );
    }
    assert_eq!(controller.connections(), 4);

    // a second burst after the window halves again, then the floor holds
    let t1 = t0 + Duration::from_secs(6);
    assert_eq!(controller.failed_at(t1), Some((4, 2)));
    assert_eq!(controller.failed_at(t1 + Duration::from_millis(50)), None);
    assert_eq!(controller.failed_at(t1 + Duration::from_secs(6)), None);
    assert_eq!(controller.connections(), 2);
    assert_eq!(controller.lowest_connections(), 2);
}

mod answers {
    use super::*;
    use tokio::time::sleep;

    const LIMIT: Duration = Duration::from_secs(10);

    #[tokio::test(start_paused = true)]
    async fn chunk_stall_tracks_the_observed_round_trip_with_floor_and_ceiling() {
        let fast = Progress::default();
        assert_eq!(
            chunk_stall(&fast, 512 * 1024),
            Duration::from_millis(41_400)
        );
        assert_eq!(
            answer_within(&fast, LIMIT, sleep(Duration::from_millis(500))).await,
            Some(())
        );
        assert_eq!(fast.round_trip_time(), Some(Duration::from_millis(500)));
        assert_eq!(chunk_stall(&fast, 512 * 1024), Duration::from_secs(9));

        let typical = Progress::default();
        assert_eq!(
            answer_within(&typical, LIMIT, sleep(Duration::from_secs(2))).await,
            Some(())
        );
        assert_eq!(
            chunk_stall(&typical, 512 * 1024),
            Duration::from_millis(14_400)
        );

        let slow = Progress::default();
        assert_eq!(
            answer_within(
                &slow,
                Duration::from_secs(301),
                sleep(Duration::from_secs(300)),
            )
            .await,
            Some(())
        );
        assert_eq!(chunk_stall(&slow, 512 * 1024), CHUNK_STALL_CEILING);
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_on_a_silent_path_stalls_after_the_limit() {
        let progress = Progress::default();
        let started = tokio::time::Instant::now();
        let result = answer_within(&progress, LIMIT, std::future::pending::<()>()).await;
        assert!(result.is_none());
        assert!(started.elapsed() >= LIMIT && started.elapsed() < LIMIT * 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_waiting_behind_answered_ones_is_slow_not_stalled() {
        let progress = Progress::default();
        // the path answers every 4 s; the last request answers after 30 s, three times the limit
        let slow = async {
            sleep(Duration::from_secs(30)).await;
            "answered"
        };
        let others = async {
            for _ in 0..7 {
                let _ = answer_within(&progress, LIMIT, sleep(Duration::from_secs(4))).await;
            }
        };
        let (result, ()) = tokio::join!(answer_within(&progress, LIMIT, slow), others);
        assert_eq!(result, Some("answered"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_lost_among_answered_ones_still_stalls_at_four_times_the_limit() {
        let progress = Progress::default();
        let started = tokio::time::Instant::now();
        let lost = answer_within(&progress, LIMIT, std::future::pending::<()>());
        let others = async {
            loop {
                let _ = answer_within(&progress, LIMIT, sleep(Duration::from_secs(2))).await;
            }
        };
        let result = tokio::select! { r = lost => r, () = others => unreachable!() };
        assert!(result.is_none());
        assert!(started.elapsed() >= LIMIT * 4 && started.elapsed() < LIMIT * 5);
    }
}

#[test]
fn a_flood_wait_longer_than_five_minutes_is_not_shortened() {
    assert_eq!(
        park_for(&TgError::rpc(420, "FLOOD_WAIT", Some(600))),
        Some(Duration::from_secs(600))
    );
}

#[test]
fn a_shared_pause_covers_the_whole_wait_on_every_connection() {
    let board = LaneBoard::new(7);
    let start = Instant::now();
    assert_eq!(board.pause_left(start), None);

    board.pause_all(start + Duration::from_secs(600));

    assert_eq!(
        board.pause_left(start + Duration::from_secs(300)),
        Some(Duration::from_secs(300)),
        "the old five-minute cap would have ended it here"
    );
    assert_eq!(
        board.pause_left(start + Duration::from_secs(599)),
        Some(Duration::from_secs(1))
    );
    assert_eq!(board.pause_left(start + Duration::from_secs(600)), None);
    // a later, shorter wait never shortens the pause
    board.pause_all(start + Duration::from_secs(10));
    assert_eq!(
        board.pause_left(start + Duration::from_secs(599)),
        Some(Duration::from_secs(1))
    );
}

#[tokio::test(start_paused = true)]
async fn a_600_second_flood_wait_lets_no_chunk_go_out_before_its_deadline() {
    let board = LaneBoard::new(7);
    let started = tokio::time::Instant::now();
    let flood = TgError::rpc(420, "FLOOD_WAIT", Some(600));
    board.pause_all(now() + park_for(&flood).unwrap());

    // The caller retries after every refusal; a refusal never reaches the network.
    let mut refusals = 0;
    let sent_after = loop {
        match board.pause_error(now()) {
            Some(TgError::Rpc { value, .. }) => {
                refusals += 1;
                // storage sleeps at most its flood cap before asking again
                let wait =
                    Duration::from_secs(u64::from(value.unwrap())).min(Duration::from_secs(120));
                tokio::time::sleep(wait).await;
            }
            Some(other) => panic!("{other:?}"),
            None => break started.elapsed(),
        }
    };

    assert!(sent_after >= Duration::from_secs(600), "{sent_after:?}");
    assert!(refusals >= 5, "{refusals}");
}

#[test]
fn a_chunk_that_fell_back_to_the_main_connection_is_handled_as_the_main_connections() {
    // a session without an auxiliary key has no upload senders at all
    assert_eq!(effective_lane(3, None), 0);
    assert_eq!(effective_lane(3, Some(0)), 0);
    assert_eq!(effective_lane(3, Some(7)), 3);
    assert_eq!(effective_lane(0, Some(7)), 0);
    assert_eq!(effective_lane(9, Some(7)), 0, "no such sender");

    // ... so its failure reaches the caller instead of parking a connection that does not exist
    let reset = TgError::Io("connection reset".into());
    assert_eq!(on_chunk_failure(effective_lane(3, None), &reset), None);
    // while a real upload sender is parked and the chunk moves on
    assert_eq!(
        on_chunk_failure(effective_lane(3, Some(7)), &reset),
        Some(Duration::from_secs(5))
    );
}

#[test]
fn hedge_deadline_is_four_peer_medians_with_a_five_second_floor() {
    let progress: Vec<_> = (0..8).map(|_| Progress::default()).collect();
    for (lane, sample) in progress.iter().enumerate() {
        sample.answered(if lane == 1 {
            Duration::from_secs(9)
        } else {
            Duration::from_millis(650)
        });
    }
    assert_eq!(
        slow_lane_hedge_delay(&progress, 1),
        Some(Duration::from_secs(5))
    );
    assert_eq!(
        slow_lane_hedge_delay(&progress, 0),
        Some(Duration::from_secs(5)),
        "the current request can become the tail even after a fast prior answer"
    );

    let uniformly_slow: Vec<_> = (0..8).map(|_| Progress::default()).collect();
    for lane in &uniformly_slow {
        lane.answered(Duration::from_secs(9));
    }
    assert_eq!(
        slow_lane_hedge_delay(&uniformly_slow, 1),
        Some(Duration::from_secs(36))
    );
    assert_eq!(
        slow_lane_hedge_delay(&progress_for_lanes(), 1),
        None,
        "without peer samples there is no deadline to compare with"
    );
}

#[tokio::test(start_paused = true)]
async fn a_single_slow_tail_chunk_is_hedged_after_the_peer_median_deadline() {
    let progress: Vec<_> = (0..8).map(|_| Progress::default()).collect();
    for lane in &progress {
        lane.answered(Duration::from_secs(10));
    }

    let delay = slow_lane_hedge_delay(&progress, 0)
        .expect("the peer RTT should provide a deadline before this request answers");
    assert_eq!(delay, Duration::from_secs(40));

    let result = tokio::time::timeout(
        Duration::from_secs(45),
        first_success_with_optional_hedge(
            async {
                tokio::time::sleep(Duration::from_secs(53)).await;
                Ok::<u32, &'static str>(1)
            },
            delay,
            |_| false,
            || Some(async { Ok::<u32, &'static str>(2) }),
        ),
    )
    .await;

    assert_eq!(result, Ok(Ok((2, Vec::new()))));
}

#[tokio::test(start_paused = true)]
async fn a_hedged_request_returns_the_first_successful_copy() {
    let result = first_success_with_optional_hedge(
        std::future::pending::<Result<u32, &'static str>>(),
        Duration::from_secs(5),
        |_| false,
        || Some(async { Ok(42) }),
    )
    .await;
    assert_eq!(result, Ok((42, Vec::new())));
}

#[tokio::test(start_paused = true)]
async fn a_hedged_flood_wait_is_not_hidden_behind_the_original_request() {
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        first_success_with_optional_hedge(
            std::future::pending::<Result<u32, &'static str>>(),
            Duration::from_secs(5),
            |error| *error == "flood wait",
            || Some(async { Err("flood wait") }),
        ),
    )
    .await;
    assert_eq!(result, Ok(Err(vec!["flood wait"])));
}

struct DroppedAttempt {
    lane: usize,
    dropped: Arc<Mutex<Vec<usize>>>,
}

impl Drop for DroppedAttempt {
    fn drop(&mut self) {
        self.dropped.lock().unwrap().push(self.lane);
    }
}

struct FailOnceThenPending {
    delay: Pin<Box<tokio::time::Sleep>>,
    error: Option<DroppedAttempt>,
}

impl Future for FailOnceThenPending {
    type Output = Result<u32, DroppedAttempt>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        if this.delay.as_mut().poll(cx).is_pending() {
            return Poll::Pending;
        }
        this.error
            .take()
            .map_or(Poll::Pending, |error| Poll::Ready(Err(error)))
    }
}

fn failing_once(lane: usize, dropped: Arc<Mutex<Vec<usize>>>) -> FailOnceThenPending {
    FailOnceThenPending {
        delay: Box::pin(tokio::time::sleep(Duration::from_secs(1))),
        error: Some(DroppedAttempt { lane, dropped }),
    }
}

#[tokio::test(start_paused = true)]
async fn all_failed_hedged_lanes_are_returned_after_both_copies_fail() {
    let dropped = Arc::new(Mutex::new(Vec::new()));
    let second_dropped = dropped.clone();
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        first_success_with_optional_hedge(
            failing_once(1, dropped.clone()),
            Duration::ZERO,
            |_| false,
            || {
                Some(async move {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    Err(DroppedAttempt {
                        lane: 2,
                        dropped: second_dropped,
                    })
                })
            },
        ),
    )
    .await;

    assert!(result.is_ok(), "both failed attempts must reach the caller");
    let result = result.unwrap();
    assert!(result.is_err());
    assert!(dropped.lock().unwrap().is_empty());
    drop(result);
    assert_eq!(dropped.lock().unwrap().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_failed_copy_is_returned_with_the_successful_hedge() {
    let dropped = Arc::new(Mutex::new(Vec::new()));
    let result = first_success_with_optional_hedge(
        failing_once(1, dropped.clone()),
        Duration::ZERO,
        |_| false,
        || {
            Some(async move {
                tokio::time::sleep(Duration::from_secs(2)).await;
                Ok(42)
            })
        },
    )
    .await;

    assert!(result.is_ok());
    assert!(dropped.lock().unwrap().is_empty());
    drop(result);
    assert_eq!(dropped.lock().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_flood_wait_keeps_the_prior_failure_and_stops_the_hedge() {
    let dropped = Arc::new(Mutex::new(Vec::new()));
    let flood_dropped = dropped.clone();
    let result = first_success_with_optional_hedge(
        failing_once(1, dropped.clone()),
        Duration::ZERO,
        |error| error.lane == 2,
        || {
            Some(async move {
                tokio::time::sleep(Duration::from_secs(2)).await;
                Err(DroppedAttempt {
                    lane: 2,
                    dropped: flood_dropped,
                })
            })
        },
    )
    .await;

    assert!(result.is_err());
    assert!(
        dropped.lock().unwrap().is_empty(),
        "the flood and prior error reach the caller"
    );
    drop(result);
    assert_eq!(dropped.lock().unwrap().len(), 2);
}

/// The chunks of one flood reach the controller together. At the floor no connection can be
/// dropped, and the held rate must still be lowered once for them, not once for each.
#[test]
fn a_burst_of_flood_waits_at_the_floor_lowers_the_held_rate_once() {
    let now = Instant::now();
    let bytes = 512 * 1024;
    // the time one chunk takes at the rate held after `floods` flood waits at the same instant
    let spacing = |floods: usize| {
        let controller = UploadController::default();
        controller.state.lock().unwrap().last_throughput = Some(8_000_000.0);
        assert_eq!(controller.connections(), INITIAL_UPLOAD_CONNECTIONS);
        for _ in 0..floods {
            controller.flooded_at(now);
        }
        assert_eq!(controller.pace(bytes, now), Duration::ZERO);
        controller.pace(bytes, now)
    };

    assert_eq!(spacing(8), spacing(1));
}
