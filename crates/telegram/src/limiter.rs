//! Speed limits chosen by the person: one pace for each direction, shared by every drive.
//!
//! Each grant sets the earliest time of the next one from its own size, so an idle time earns
//! no burst and a rate below one chunk per second is just a long wait. The wait belongs outside
//! every timeout and measurement: it is the person's choice, not a slow connection.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::{Semaphore, watch};
use tokio::time::Instant;

/// How late a timer may wake and still not slow the rate down: Windows ticks about every 15 ms.
const TIMER_SLACK: Duration = Duration::from_millis(20);

/// One direction's pace. A rate of 0 is no limit.
#[derive(Debug)]
pub struct RateLimiter {
    rate: watch::Sender<u64>,
    /// When the latest grant was made, and its size.
    last: Mutex<Option<(Instant, u64)>>,
    /// The line of waiting chunks, served in order. Only the first one watches the clock.
    turn: Semaphore,
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self {
            rate: watch::Sender::new(0),
            last: Mutex::default(),
            turn: Semaphore::new(1),
        }
    }
}

impl RateLimiter {
    /// Takes effect at once, also for a chunk already waiting.
    pub fn set_bytes_per_sec(&self, rate: u64) {
        self.rate.send_replace(rate);
    }

    pub fn bytes_per_sec(&self) -> u64 {
        *self.rate.borrow()
    }

    /// Wait until `bytes` may be moved. Dropping the future gives the place in line up and
    /// charges nothing, which is how a cancel ends the wait.
    pub async fn take(&self, bytes: u64) {
        if *self.rate.borrow() == 0 {
            return;
        }
        // never closed, so this is only ever a permit
        let _turn = self.turn.acquire().await;
        let mut rate = self.rate.subscribe();
        let granted = loop {
            let limit = *rate.borrow_and_update();
            if limit == 0 {
                return;
            }
            let last = *self.last.lock().unwrap_or_else(PoisonError::into_inner);
            let now = Instant::now();
            let due = last.map_or(now, |(at, size)| {
                at + Duration::from_secs_f64(size as f64 / limit as f64)
            });
            if due <= now {
                // counted from when it was due; after an idle time from now, so no burst
                break if now - due <= TIMER_SLACK { due } else { now };
            }
            tokio::select! {
                () = tokio::time::sleep_until(due) => {}
                // the sender lives in `self`, so this is always a new rate
                _ = rate.changed() => {}
            }
        };
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = Some((granted, bytes));
    }
}

/// The app's two limits; hand the same value to every drive's [`StorageConfig`].
///
/// [`StorageConfig`]: crate::storage::StorageConfig
#[derive(Debug, Default)]
pub struct SpeedLimits {
    pub upload: RateLimiter,
    pub download: RateLimiter,
}
