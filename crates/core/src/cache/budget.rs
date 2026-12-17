//! The RAM that dirty write blocks may take together, shared by the volumes of one agent.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::watch;

/// RAM for dirty write blocks, shared by every volume that holds one. Each volume with RAM
/// staging charges its blocks here as well as against its own limit, so volumes mounted together
/// cannot hold more than `limit` together. Lowering the limit refuses new bytes; bytes already
/// held stay until they are uploaded or dropped.
#[derive(Debug)]
pub struct RamBudget {
    limit: AtomicU64,
    used: AtomicU64,
    released: watch::Sender<u64>,
}

impl RamBudget {
    pub fn new(limit: u64) -> Arc<Self> {
        let (released, _) = watch::channel(0);
        Arc::new(Self {
            limit: AtomicU64::new(limit),
            used: AtomicU64::new(0),
            released,
        })
    }

    /// Listen for released RAM. Subscribe before retrying a refused reservation so a release
    /// between the retry and its decision cannot be missed.
    pub(crate) fn releases(&self) -> watch::Receiver<u64> {
        self.released.subscribe()
    }

    pub fn limit(&self) -> u64 {
        self.limit.load(Ordering::Acquire)
    }

    /// Change the limit. Bytes already held are kept, whatever the new limit.
    pub fn set_limit(&self, limit: u64) {
        self.limit.store(limit, Ordering::Release);
    }

    /// The bytes held by every volume sharing this budget.
    pub fn used(&self) -> u64 {
        self.used.load(Ordering::Acquire)
    }

    /// Charge `bytes` if they fit under the limit, all or nothing. Reserving nothing always works.
    pub(crate) fn reserve(&self, bytes: u64) -> bool {
        if bytes == 0 {
            return true;
        }
        // A compare-and-swap loop: `fetch_update` is deprecated in newer toolchains, and CI denies
        // warnings.
        let mut used = self.used.load(Ordering::Acquire);
        loop {
            let Some(next) = used.checked_add(bytes).filter(|next| *next <= self.limit()) else {
                return false;
            };
            match self
                .used
                .compare_exchange_weak(used, next, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return true,
                Err(current) => used = current,
            }
        }
    }

    /// Check an all-or-nothing reservation without announcing a real release to waiters.
    pub(crate) fn probe_reservation(&self, bytes: u64) -> bool {
        if !self.reserve(bytes) {
            return false;
        }
        if bytes > 0 {
            let before = self.used.fetch_sub(bytes, Ordering::AcqRel);
            debug_assert!(
                before >= bytes,
                "the RAM budget probe released more than it held"
            );
        }
        true
    }

    /// Give back `bytes` that no volume holds any more.
    pub(crate) fn release(&self, bytes: u64) {
        if bytes > 0 {
            let mut before = self.used.load(Ordering::Acquire);
            loop {
                match self.used.compare_exchange_weak(
                    before,
                    before.saturating_sub(bytes),
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => break,
                    Err(current) => before = current,
                }
            }
            debug_assert!(before >= bytes, "the RAM budget released more than it held");
            self.released.send_modify(|generation| {
                *generation = generation.wrapping_add(1);
            });
        }
    }

    /// Bring the charge in line with the bytes a volume holds, when they moved by `diff` against
    /// what it reserved. The memory is already held, so growth beyond the reservation is charged
    /// without the limit check: an allocation came out larger than it was reserved for.
    pub(crate) fn settle(&self, diff: i64) {
        if diff < 0 {
            self.release(diff.unsigned_abs());
        } else if diff > 0 {
            self.used.fetch_add(diff as u64, Ordering::AcqRel);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reservation_is_all_or_nothing() {
        let budget = RamBudget::new(10);
        assert!(budget.reserve(6));
        assert!(!budget.reserve(5), "6 + 5 is over the limit of 10");
        assert_eq!(budget.used(), 6, "a refused reservation takes nothing");
        assert!(budget.reserve(4));
        assert_eq!(budget.used(), 10);
    }

    #[test]
    fn lowering_the_limit_refuses_new_bytes_but_keeps_the_held_ones() {
        let budget = RamBudget::new(10);
        assert!(budget.reserve(8));
        budget.set_limit(4);
        assert_eq!(budget.used(), 8);
        assert!(!budget.reserve(1));
        assert!(budget.reserve(0), "reserving nothing still goes through");
    }

    #[test]
    fn releasing_and_settling_move_the_charge_both_ways() {
        let budget = RamBudget::new(100);
        assert!(budget.reserve(40));
        budget.release(15);
        assert_eq!(budget.used(), 25);
        budget.settle(-5);
        assert_eq!(budget.used(), 20);
        budget.settle(3);
        assert_eq!(budget.used(), 23);
    }
}
