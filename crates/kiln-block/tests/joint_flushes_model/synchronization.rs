//! The primitives of loom, in place of `src/synchronization.rs`.

use std::cell::Cell;
use std::sync::atomic::Ordering;

use loom::sync::Notify;

pub(crate) use loom::sync::{Mutex, MutexGuard};

/// A mistake in the production code, to show that a model finds it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Mistake {
    /// A task does not wake the tasks of other queues.
    NoWakeup,
    /// The number of failures has no ordering with the answers to the driver.
    RelaxedFailures,
    /// The driver receives its answers only after the failure is recorded.
    LateAnswers,
}

loom::thread_local! {
    /// The mistake in the code that this thread runs.
    static MISTAKE: Cell<Option<Mistake>> = Cell::new(None);
}

/// Adds a mistake to the code that this thread runs from now on.
pub(crate) fn make(mistake: Option<Mistake>) {
    MISTAKE.with(|current| current.set(mistake));
}

/// Returns whether this thread makes this mistake.
pub(crate) fn makes(mistake: Mistake) -> bool {
    MISTAKE.with(Cell::get) == Some(mistake)
}

/// Wakes a task. A signal before the wait is not lost, and a wait can end without a signal.
#[derive(Debug)]
pub(crate) struct Event(Notify);

impl Event {
    /// Returns an event without a signal.
    pub(crate) fn new() -> Self {
        Self(Notify::new())
    }

    /// Wakes a task on behalf of another one.
    pub(crate) fn signal(&self) {
        if !makes(Mistake::NoWakeup) {
            self.ring();
        }
    }

    /// Wakes a task on behalf of the driver or the device.
    pub(crate) fn ring(&self) {
        self.0.notify();
    }

    /// Waits for a signal.
    pub(crate) fn wait(&self) {
        self.0.wait();
    }
}

/// A counter, which the production code uses only for failures.
#[derive(Debug)]
pub(crate) struct AtomicU64(loom::sync::atomic::AtomicU64);

impl AtomicU64 {
    pub(crate) fn new(value: u64) -> Self {
        Self(loom::sync::atomic::AtomicU64::new(value))
    }

    pub(crate) fn load(&self, ordering: Ordering) -> u64 {
        self.0.load(weakened(ordering))
    }

    pub(crate) fn store(&self, value: u64, ordering: Ordering) {
        self.0.store(value, weakened(ordering));
    }

    pub(crate) fn fetch_add(&self, value: u64, ordering: Ordering) -> u64 {
        self.0.fetch_add(value, weakened(ordering))
    }
}

/// Returns the ordering of an access, with [`Mistake::RelaxedFailures`].
fn weakened(ordering: Ordering) -> Ordering {
    if makes(Mistake::RelaxedFailures) {
        Ordering::Relaxed
    } else {
        ordering
    }
}
