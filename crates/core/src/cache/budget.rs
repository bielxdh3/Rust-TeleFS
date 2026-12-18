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
    peak_upload_used: AtomicU64,
    released: watch::Sender<u64>,
}

impl RamBudget {
    pub fn new(limit: u64) -> Arc<Self> {
        let (released, _) = watch::channel(0);
        Arc::new(Self {
            limit: AtomicU64::new(limit),
            used: AtomicU64::new(0),
            peak_upload_used: AtomicU64::new(0),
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

    /// Highest shared-RAM usage observed when an upload payload reservation was admitted.
    pub fn peak_upload_used(&self) -> u64 {
        self.peak_upload_used.load(Ordering::Acquire)
    }

    /// Reserve bytes for a short lived payload and return a guard that releases them on drop.
    /// The peak includes already charged staging bytes, so diagnostics can verify the total.
    pub fn try_reserve_owned(self: &Arc<Self>, bytes: u64) -> Option<RamBudgetReservation> {
        if !self.reserve(bytes) {
            return None;
        }
        self.peak_upload_used
            .fetch_max(self.used(), Ordering::AcqRel);
        Some(RamBudgetReservation {
            budget: self.clone(),
            bytes,
        })
    }

    /// Wait for enough shared RAM to be released, then reserve `bytes` atomically. A reservation
    /// larger than the current limit can never succeed and returns `None` immediately.
    pub async fn reserve_owned_wait(self: &Arc<Self>, bytes: u64) -> Option<RamBudgetReservation> {
        let mut released = self.releases();
        loop {
            if let Some(reservation) = self.try_reserve_owned(bytes) {
                return Some(reservation);
            }
            if bytes > self.limit() || released.changed().await.is_err() {
                return None;
            }
        }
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

/// An all-or-nothing shared RAM charge that lasts as long as one upload payload is held.
#[derive(Debug)]
pub struct RamBudgetReservation {
    budget: Arc<RamBudget>,
    bytes: u64,
}

impl Drop for RamBudgetReservation {
    fn drop(&mut self) {
        self.budget.release(self.bytes);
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

    #[tokio::test]
    async fn an_upload_payload_waits_for_shared_ram_and_releases_its_charge_on_drop() {
        let budget = RamBudget::new(10);
        let staging = budget.try_reserve_owned(6).unwrap();
        let waiting_budget = budget.clone();
        let waiting = tokio::spawn(async move { waiting_budget.reserve_owned_wait(5).await });

        tokio::task::yield_now().await;
        assert_eq!(
            budget.used(),
            6,
            "a refused payload reservation takes no bytes"
        );
        drop(staging);
        let payload = waiting.await.unwrap().expect("the released bytes fit");
        assert_eq!(budget.used(), 5);

        drop(payload);
        assert_eq!(
            budget.used(),
            0,
            "dropping a chunk returns its shared charge"
        );
    }
}
