//! Which upload connection carries which chunk, and which are parked after a flood wait.
//!
//! Telegram caps what one connection carries (about 1 MiB/s), so file chunks are spread over
//! several. Connection `0` is the main client and is never parked; `1..=extra` are upload-only
//! senders. A connection that is throttled (FLOOD_WAIT) or fails at the connection level is parked
//! for the wait and its chunks go to the next free one, so the upload never fails because one
//! extra connection is slow.

use crate::error::TgError;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Connections that carry file chunks, the main one included. A configuration constant, not a
/// setting. Telegram gives about 1 MiB/s per connection, so 16 connections fill a link of about
/// 140 Mbps. Chunks of every part are spread over all of them (chunk `n` goes to `n % 16`), and
/// a connection stays busy with about two chunks queued, so a part's window of 16 chunks of
/// 512 KiB over the 8 parts the volume sends at once (128 chunks, 64 MiB, on top of the volume's
/// RAM buffer) keeps all 16 connections full. Those 8 parts of at most 32 MiB are exactly what
/// a 256 MiB RAM buffer holds; more parts in flight would need a bigger buffer (16 parts of
/// 32 MiB: 512 MiB) or smaller parts, and would not add speed.
pub const UPLOAD_CONNECTIONS: usize = 16;

/// How long a connection-level error parks a connection.
const CONNECTION_ERROR_PARK: Duration = Duration::from_secs(5);

/// Longest a flood wait parks a connection (the wait itself is Telegram's).
const MAX_PARK: Duration = Duration::from_secs(300);

pub struct LaneBoard {
    /// `parked[lane]` is when the connection is free again; index 0 is never set.
    parked: Mutex<Vec<Option<Instant>>>,
}

impl LaneBoard {
    /// A board for the main connection plus `extra` upload senders.
    pub fn new(extra: usize) -> Self {
        Self {
            parked: Mutex::new(vec![None; extra + 1]),
        }
    }

    /// The connection for chunk `part`: its round-robin one, or the next free one after it.
    pub fn pick(&self, part: u32, now: Instant) -> usize {
        let parked = self.parked.lock().unwrap_or_else(PoisonError::into_inner);
        let lanes = parked.len();
        let first = part as usize % lanes;
        (0..lanes)
            .map(|step| (first + step) % lanes)
            .find(|&lane| parked[lane].is_none_or(|until| until <= now))
            .unwrap_or(0)
    }

    /// Park an upload sender until `until`. The main connection (`0`) cannot be parked.
    pub fn park(&self, lane: usize, until: Instant) {
        if lane == 0 {
            return;
        }
        let mut parked = self.parked.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(slot) = parked.get_mut(lane) {
            *slot = Some(slot.map_or(until, |old| old.max(until)));
        }
    }

    /// How many connections are parked at `now`.
    pub fn parked(&self, now: Instant) -> usize {
        let parked = self.parked.lock().unwrap_or_else(PoisonError::into_inner);
        parked
            .iter()
            .skip(1)
            .filter(|slot| slot.is_some_and(|until| until > now))
            .count()
    }
}

/// How long an error parks the connection it happened on, or `None` when it is not about the
/// connection (a rejected chunk, say) and must surface as usual.
pub fn park_for(error: &TgError) -> Option<Duration> {
    match error {
        TgError::Rpc {
            code: 420,
            name,
            value,
        } if name == "FLOOD_WAIT" => {
            Some(Duration::from_secs(u64::from(value.unwrap_or(5))).min(MAX_PARK))
        }
        TgError::Io(_) => Some(CONNECTION_ERROR_PARK),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
