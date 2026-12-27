//! The reads that wait for missing pieces.

use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Instant;

use vmm_sys_util::eventfd::EventFd;

/// A read that waits for missing pieces.
#[derive(Debug)]
pub struct Want {
    /// The numbers of the pieces.
    pub(crate) numbers: Range<u64>,
    /// The time of the read.
    pub(crate) since: Instant,
    /// The number of the last connection over which the task has requested the missing pieces.
    asked_over: AtomicU64,
    /// The result, once it is known.
    outcome: OnceLock<Outcome>,
    /// Wakes the task that waits.
    event: Arc<EventFd>,
}

/// The result of a [`Want`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    /// The file contains all pieces.
    Ready,
    /// The server cannot provide a piece, or did not do so in time.
    Failed,
}

/// The registered reads.
#[derive(Debug, Default)]
pub(crate) struct Wants {
    /// The reads that still wait, oldest first. The task that waits owns each of them, so a
    /// cancelled one disappears.
    waiting: Vec<Weak<Want>>,
}

impl Want {
    /// Returns a read of these pieces that begins now.
    pub(crate) fn new(numbers: Range<u64>, event: Arc<EventFd>) -> Self {
        Self {
            numbers,
            since: Instant::now(),
            asked_over: AtomicU64::new(0),
            outcome: OnceLock::new(),
            event,
        }
    }

    /// Returns the result, or `None` if the read still has to wait.
    #[must_use]
    pub fn outcome(&self) -> Option<Outcome> {
        self.outcome.get().copied()
    }
}

impl Want {
    /// Records that the pieces are requested over the connection with this number. Returns whether
    /// this was the first call for the connection. Only one thread calls this method.
    pub(crate) fn is_first_look(&self, connection_number: u64) -> bool {
        self.asked_over.swap(connection_number, Ordering::Relaxed) != connection_number
    }
}

impl Wants {
    /// Adds a read.
    pub(crate) fn add(&mut self, want: &Arc<Want>) {
        self.waiting.push(Arc::downgrade(want));
    }

    /// Ends the waiting reads for which `outcome_of` returns a result, and wakes their tasks.
    pub(crate) fn settle(&mut self, outcome_of: impl Fn(&Want) -> Option<Outcome>) {
        self.waiting.retain(|want| {
            let Some(want) = want.upgrade() else {
                return false;
            };
            let Some(outcome) = outcome_of(&want) else {
                return true;
            };
            // Only this method sets the outcome, and only once.
            let _ = want.outcome.set(outcome);
            // The write fails only if 2^64 - 1 signals are pending.
            let _ = want.event.write(1);
            false
        });
    }

    /// Returns the waiting reads, oldest first.
    pub(crate) fn waiting(&self) -> impl Iterator<Item = Arc<Want>> {
        self.waiting.iter().filter_map(Weak::upgrade)
    }
}
