use super::*;
use crate::error::TgError;
use std::time::{Duration, Instant};

#[test]
fn chunks_go_round_robin_over_all_the_connections() {
    let board = LaneBoard::new(7);
    let now = Instant::now();
    let mut per_lane = [0usize; 8];
    for part in 0..64 {
        per_lane[board.pick(part, now)] += 1;
    }
    assert_eq!(per_lane, [8; 8]);
}

#[test]
fn a_flood_wait_on_one_connection_parks_only_that_one() {
    let board = LaneBoard::new(7);
    let now = Instant::now();
    board.park(3, now + Duration::from_secs(30));
    assert_eq!(board.parked(now), 1);
    for part in 0..64u32 {
        let lane = board.pick(part, now);
        assert_ne!(lane, 3, "chunk {part} went to the parked connection");
        if part % 8 != 3 {
            assert_eq!(lane, (part % 8) as usize, "chunk {part} moved needlessly");
        }
    }
}

#[test]
fn a_parked_connection_comes_back_when_its_wait_is_over() {
    let board = LaneBoard::new(7);
    let now = Instant::now();
    board.park(5, now + Duration::from_secs(10));
    assert_ne!(board.pick(5, now), 5);
    let later = now + Duration::from_secs(11);
    assert_eq!(board.parked(later), 0);
    assert_eq!(board.pick(5, later), 5);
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
    for part in 0..16 {
        assert_eq!(board.pick(part, now), 0);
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
fn without_upload_senders_everything_goes_over_the_main_connection() {
    let board = LaneBoard::new(0);
    assert!((0..100).all(|part| board.pick(part, Instant::now()) == 0));
}
