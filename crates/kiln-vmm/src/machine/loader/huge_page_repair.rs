//! Repair of huge pages after a fork, in the free time of the loader thread.
//!
//! When the parent of a fork writes to shared memory, Linux splits its huge pages. A piece can be
//! repaired once the children no longer share it. Nothing reports this event, so the thread checks
//! repeatedly, at increasing intervals.
//!
//! The thread uses about a tenth of a CPU for this work, because each repair copies 2 MiB and
//! blocks the page faults of the guest for this time. Requests to the thread have priority.

use std::collections::BTreeSet;
use std::mem;
use std::time::{Duration, Instant};

use kiln_memory::{GuestMemory, Repair};
use kiln_units::GuestAddress;

/// The time from a fork to the first check.
const FIRST_DELAY: Duration = Duration::from_millis(100);

/// The longest time between two checks of the same piece.
const LONGEST_DELAY: Duration = Duration::from_mins(1);

/// The duration of a step. A repair that has begun is always completed.
const STEP: Duration = Duration::from_micros(500);

/// The ratio of the pause after a step to the duration of the step.
const PAUSE_RATIO: u32 = 9;

/// The pieces of memory that were huge pages at a fork.
#[derive(Debug)]
pub(super) struct HugePageRepair {
    /// The pieces to check in this round.
    round: BTreeSet<GuestAddress>,
    /// The pieces to check in the next round.
    later: BTreeSet<GuestAddress>,
    /// The time from the end of this round to the next one.
    delay: Duration,
    /// The time of the next step, or `None` during a fork.
    next_step: Option<Instant>,
}

impl HugePageRepair {
    /// Returns the repair after a fork with these huge pages. `previous` is the unfinished repair
    /// after an earlier fork. Returns `None` if there is nothing to do.
    pub(super) fn after_fork(
        huge_pages: Vec<GuestAddress>,
        previous: Option<Self>,
    ) -> Option<Self> {
        let mut round = BTreeSet::from_iter(huge_pages);
        if let Some(previous) = previous {
            round.extend(previous.round);
            round.extend(previous.later);
        }
        (!round.is_empty()).then(|| Self {
            round,
            later: BTreeSet::new(),
            delay: FIRST_DELAY,
            next_step: Some(Instant::now() + FIRST_DELAY),
        })
    }

    /// Returns the time of the next step, or `None` if the repair is suspended.
    pub(super) fn next_step(&self) -> Option<Instant> {
        self.next_step
    }

    /// Returns whether the time of the next step has come. A suspended repair is never due.
    pub(super) fn is_due(&self, now: Instant) -> bool {
        self.next_step.is_some_and(|time| time <= now)
    }

    /// Performs no more steps. The pieces are kept for the repair after the fork.
    pub(super) fn suspend(&mut self) {
        self.next_step = None;
    }

    /// Checks and repairs pieces for a short time. Returns `None` once all pieces are finished.
    pub(super) fn step(mut self, memory: &GuestMemory) -> Option<Self> {
        let began = Instant::now();
        while began.elapsed() < STEP
            && let Some(piece) = self.round.pop_first()
        {
            if memory.repair_huge_page(piece) == Repair::NotYet {
                self.later.insert(piece);
            }
        }
        let ended = Instant::now();
        if !self.round.is_empty() {
            self.next_step = Some(ended + (ended - began) * PAUSE_RATIO);
            return Some(self);
        }
        if self.later.is_empty() {
            log::debug!("all huge pages have been repaired after a fork");
            return None;
        }
        self.round = mem::take(&mut self.later);
        self.delay = (self.delay * 2).min(LONGEST_DELAY);
        self.next_step = Some(ended + self.delay);
        Some(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_suspended_repair_is_never_due() {
        let pieces = vec![GuestAddress::new(0)];
        let mut repair = HugePageRepair::after_fork(pieces, None).unwrap();
        let later = Instant::now() + LONGEST_DELAY;
        assert!(!repair.is_due(Instant::now()));
        assert!(repair.is_due(later));
        repair.suspend();
        assert!(!repair.is_due(later));
    }
}
