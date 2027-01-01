//! A drive whose file list a newer TeleFS saved: nothing is added to its channels or taken from
//! them until this build reads the list again. What is there is still read.

use super::TelegramStorage;
use crate::error::{Action, TgError, classify};
use crate::snapshot::NEWER_DRIVE;
use crate::transport::Transport;
use std::sync::PoisonError;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use telefs_core::error::StorageError;

const UNKNOWN: u8 = 0;
const READABLE: u8 = 1;
const NEWER: u8 = 2;

/// What a held send or deletion waits before it is tried again. A wait that was asked for is not
/// counted as a failed attempt.
const HOLD: Duration = Duration::from_secs(60);

impl<T: Transport> TelegramStorage<T> {
    /// Whether the last look at the file list found a format newer than this build's; `None`: it
    /// was not looked at yet.
    pub fn newer_list(&self) -> Option<bool> {
        match self.inner.newer_list.load(Ordering::SeqCst) {
            UNKNOWN => None,
            seen => Some(seen == NEWER),
        }
    }

    pub(crate) fn set_newer_list(&self, newer: bool) {
        let seen = if newer { NEWER } else { READABLE };
        self.inner.newer_list.store(seen, Ordering::SeqCst);
    }

    /// Whether a wait Telegram asked for still runs: the loops that look at the channel on
    /// their own ask nothing until it is over.
    pub fn looks_held(&self) -> bool {
        let from = *(self.inner.looks_from.lock()).unwrap_or_else(PoisonError::into_inner);
        from.is_some_and(|from| Instant::now() < from)
    }

    /// Keeps the wait `error` asks for, for [`TelegramStorage::looks_held`]; `false`: it asks
    /// for none.
    pub fn hold_looks(&self, error: &TgError) -> bool {
        let Action::Flood(seconds) = classify(error) else {
            return false;
        };
        let from = Instant::now() + Duration::from_secs(seconds.into());
        *(self.inner.looks_from.lock()).unwrap_or_else(PoisonError::into_inner) = Some(from);
        true
    }

    pub(super) fn check_newer(&self) -> Result<(), StorageError> {
        if self.newer_list() == Some(true) {
            let mut held = StorageError::transient(NEWER_DRIVE);
            held.retry_after = Some(HOLD);
            return Err(held);
        }
        Ok(())
    }
}
