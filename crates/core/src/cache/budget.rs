//! Aggregate RAM for dirty write blocks and upload payloads, shared by an agent's volumes.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::watch;

/// RAM for dirty write blocks, shared by every volume that holds one. Each volume with RAM
/// staging charges its blocks here as well as against its own limit, so volumes mounted together
/// cannot hold more than `limit` together. Lowering the limit refuses new bytes; bytes already
/// held stay until they are uploaded or dropped.
#[derive(Debug)]
pub struct RamBudget {
    /// Aggregate cap for dirty staging plus upload payloads.
    limit: AtomicU64,
    /// Portion of the aggregate cap available to dirty staging blocks.
    staging_limit: AtomicU64,
    used: AtomicU64,
    staging_used: AtomicU64,
    upload_headroom: u64,
    /// Largest bundle buffer to keep room for; 0 without bundling.
    bundle_max: AtomicU64,
    /// Held by bundle buffers, all of them together.
    bundle_used: AtomicU64,
    peak_upload_used: AtomicU64,
    released: watch::Sender<u64>,
    /// Pauses the next successful probe until the test lets it go.
    #[cfg(test)]
    probe_gate: std::sync::Mutex<Option<ProbeGate>>,
}

#[cfg(test)]
type ProbeGate = (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);

impl RamBudget {
    pub fn new(limit: u64) -> Arc<Self> {
        Self::with_upload_headroom(limit, 0)
    }

    /// Keep `staging_limit` available for dirty blocks while reserving additional aggregate RAM
    /// for at least one upload payload. Upload payloads still consume the same total budget.
    pub fn with_upload_headroom(staging_limit: u64, upload_headroom: u64) -> Arc<Self> {
        let (released, _) = watch::channel(0);
        Arc::new(Self {
            limit: AtomicU64::new(staging_limit.saturating_add(upload_headroom)),
            staging_limit: AtomicU64::new(staging_limit),
            used: AtomicU64::new(0),
            staging_used: AtomicU64::new(0),
            upload_headroom,
            bundle_max: AtomicU64::new(0),
            bundle_used: AtomicU64::new(0),
            peak_upload_used: AtomicU64::new(0),
            released,
            #[cfg(test)]
            probe_gate: Default::default(),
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

    /// Change the write staging limit. Existing charges stay held; upload headroom is preserved.
    pub fn set_limit(&self, staging_limit: u64) {
        self.staging_limit.store(staging_limit, Ordering::Release);
        self.limit.store(
            staging_limit.saturating_add(self.upload_headroom),
            Ordering::Release,
        );
    }

    /// The portion of the aggregate budget reserved for dirty write blocks.
    pub fn staging_limit(&self) -> u64 {
        let buffer = self.staging_limit.load(Ordering::Acquire);
        buffer - self.bundle_share_for(buffer)
    }

    /// Keep room for a bundle buffer of up to `max` bytes inside the write buffer.
    pub(crate) fn set_bundle_max(&self, max: u64) {
        self.bundle_max.store(max, Ordering::Release);
    }

    /// What writers leave free so that small files can be copied into a bundle even when the
    /// buffer is full of them: at most an eighth of the buffer.
    pub(crate) fn bundle_share(&self) -> u64 {
        let buffer = self.staging_limit.load(Ordering::Acquire);
        self.bundle_share_for(buffer)
    }

    fn bundle_share_for(&self, buffer: u64) -> u64 {
        self.bundle_max.load(Ordering::Acquire).min(buffer / 8)
    }

    /// How much of [`Self::bundle_share`] no bundle buffer holds.
    pub(crate) fn bundle_room(&self) -> u64 {
        self.bundle_share()
            .saturating_sub(self.bundle_used.load(Ordering::Acquire))
    }

    /// Like [`Self::try_reserve_owned`], for a bundle buffer: together they stay within the
    /// share writers leave free, so the upload headroom stays for the chunks.
    pub(crate) fn try_reserve_bundle(self: &Arc<Self>, bytes: u64) -> Option<RamBudgetReservation> {
        let before = self.bundle_used.fetch_add(bytes, Ordering::AcqRel);
        let reservation = (before.saturating_add(bytes) <= self.bundle_share())
            .then(|| self.try_reserve_owned(bytes))
            .flatten();
        match reservation {
            Some(mut reservation) => {
                reservation.bundle = true;
                Some(reservation)
            }
            None => {
                self.bundle_used.fetch_sub(bytes, Ordering::AcqRel);
                None
            }
        }
    }

    /// All charged RAM, including dirty staging and transient upload payloads.
    pub fn used(&self) -> u64 {
        self.used.load(Ordering::Acquire)
    }

    /// Dirty staging bytes across all volumes; excludes transient upload payloads.
    pub fn staging_used(&self) -> u64 {
        self.staging_used.load(Ordering::Acquire)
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
            bundle: false,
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

    /// Charge resident dirty blocks against both the shared staging allowance and aggregate RAM.
    pub(crate) fn reserve_staging(&self, bytes: u64) -> bool {
        if bytes == 0 {
            return true;
        }
        let mut staging = self.staging_used.load(Ordering::Acquire);
        loop {
            let Some(next) = staging
                .checked_add(bytes)
                .filter(|next| *next <= self.staging_limit())
            else {
                return false;
            };
            match self.staging_used.compare_exchange_weak(
                staging,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(current) => staging = current,
            }
        }
        if self.reserve(bytes) {
            true
        } else {
            self.staging_used.fetch_sub(bytes, Ordering::AcqRel);
            false
        }
    }

    /// Return the shared staging allowance and aggregate RAM charge for dirty blocks.
    pub(crate) fn release_staging(&self, bytes: u64) {
        if bytes > 0 {
            let before = self.staging_used.fetch_sub(bytes, Ordering::AcqRel);
            debug_assert!(
                before >= bytes,
                "the staging budget released more than it held"
            );
            self.release(bytes);
        }
    }

    /// Adjust staging charges after allocator capacity differs from its reservation.
    pub(crate) fn settle_staging(&self, diff: i64) {
        if diff < 0 {
            let bytes = diff.unsigned_abs();
            let before = self.staging_used.fetch_sub(bytes, Ordering::AcqRel);
            debug_assert!(
                before >= bytes,
                "the staging budget settled more than it held"
            );
        } else if diff > 0 {
            self.staging_used.fetch_add(diff as u64, Ordering::AcqRel);
        }
        self.settle(diff);
    }

    /// Whether `bytes` would fit, without charging them: a charge held even for a moment could
    /// refuse another volume's reservation.
    pub(crate) fn probe_reservation(&self, bytes: u64) -> bool {
        let fits = bytes == 0
            || self
                .used()
                .checked_add(bytes)
                .is_some_and(|next| next <= self.limit());
        #[cfg(test)]
        if fits {
            self.pause_probe();
        }
        fits
    }

    #[cfg(test)]
    pub(crate) fn gate_next_probe(&self, gate: ProbeGate) {
        *self.probe_gate.lock().unwrap() = Some(gate);
    }

    #[cfg(test)]
    fn pause_probe(&self) {
        let gate = self.probe_gate.lock().unwrap().take();
        if let Some((paused, resume)) = gate {
            paused.send(()).unwrap();
            resume.recv().unwrap();
        }
    }

    /// Probe the staging allowance and aggregate budget without retaining either charge.
    pub(crate) fn probe_staging_reservation(&self, bytes: u64) -> bool {
        self.staging_used()
            .checked_add(bytes)
            .is_some_and(|next| next <= self.staging_limit())
            && self.probe_reservation(bytes)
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
    bundle: bool,
}

impl Drop for RamBudgetReservation {
    fn drop(&mut self) {
        // before the release, which wakes whoever waits for room
        if self.bundle {
            self.budget
                .bundle_used
                .fetch_sub(self.bytes, Ordering::AcqRel);
        }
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

    #[test]
    fn changing_bundle_budget_never_mixes_staging_limit_snapshots() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        use std::sync::Barrier;
        use std::thread;

        let low = 8 << 20;
        let high = 256 << 20;
        let budget = RamBudget::new(low);
        budget.set_bundle_max(high);
        let start = Barrier::new(2);
        let reader_ok = thread::scope(|scope| {
            let writer = scope.spawn(|| {
                start.wait();
                for i in 0..2_000_000 {
                    budget.set_limit(if i % 2 == 0 { high } else { low });
                }
            });
            let reader = scope.spawn(|| {
                start.wait();
                (0..2_000_000).all(|_| {
                    catch_unwind(AssertUnwindSafe(|| budget.staging_limit()))
                        .is_ok_and(|limit| limit == low - low / 8 || limit == high - high / 8)
                })
            });
            writer.join().unwrap();
            reader.join().unwrap()
        });
        assert!(
            reader_ok,
            "staging limit used mismatched bundle budget snapshots"
        );
    }
}
