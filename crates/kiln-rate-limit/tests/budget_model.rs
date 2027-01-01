//! A model of a change of a rate while queues use it, checked with loom.
//!
//! An operation that was charged at the old rate could take years to pay for, so no such charge may
//! remain after the change. The change clears all earlier charges. A queue that adds a charge at
//! the old rate afterwards must clear it itself.
//!
//! The model checks each queue, and not the usage at the end: loom does not know that a charge
//! directly follows the value that it was added to, so it also returns results that C11 forbids.
//!
//! ```bash
//! RUSTFLAGS="--cfg loom" cargo test -p kiln-rate-limit --test budget_model
//! ```
#![cfg(loom)]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

// `rustfmt` formats this file as a part of the library. From here, it would not find its tests.
#[rustfmt::skip]
#[path = "../src/budget.rs"]
#[expect(dead_code, reason = "the model uses only a part of the included file")]
mod budget;

use std::num::NonZeroU64;
use std::sync::Arc;
use std::time::Instant;

use kiln_model_checking::{Exploration, Mistake};
use kiln_rate_limit::Rate;
use loom::thread;

use crate::budget::Budget;
use crate::synchronization::Charge;

/// The primitives of loom, in place of `src/synchronization.rs`.
mod synchronization {
    use std::cell::Cell;
    use std::sync::atomic::Ordering;

    /// The charge of a queue.
    #[derive(Clone, Copy, Debug, Default)]
    pub(crate) struct Charge {
        /// The usage before the charge, in nanoseconds.
        pub(crate) before: u64,
        /// The cost, in nanoseconds.
        pub(crate) cost: u64,
        /// Whether the queue has cleared the usage afterwards.
        pub(crate) is_cleared: bool,
    }

    loom::thread_local! {
        /// The charge of this thread.
        static CHARGE: Cell<Charge> = Cell::new(Charge::default());
    }

    impl Charge {
        /// Returns the charge of this thread.
        pub(crate) fn of_this_thread() -> Self {
            CHARGE.with(Cell::get)
        }
    }

    /// An atomic that records the charge of each thread.
    #[derive(Debug)]
    pub(crate) struct AtomicU64(kiln_model_checking::AtomicU64);

    impl AtomicU64 {
        pub(crate) fn new(value: u64) -> Self {
            Self(kiln_model_checking::AtomicU64::new(value))
        }

        pub(crate) fn load(&self, ordering: Ordering) -> u64 {
            self.0.load(ordering)
        }

        pub(crate) fn store(&self, value: u64, ordering: Ordering) {
            self.0.store(value, ordering);
            CHARGE.with(|charge| {
                charge.set(Charge {
                    is_cleared: true,
                    ..charge.get()
                });
            });
        }

        pub(crate) fn update(
            &self,
            set_order: Ordering,
            fetch_order: Ordering,
            next: impl Fn(u64) -> u64,
        ) {
            let before = self.0.update(set_order, fetch_order, &next);
            let cost = next(before) - before;
            CHARGE.with(|charge| {
                charge.set(Charge {
                    before,
                    cost,
                    is_cleared: false,
                });
            });
        }
    }
}

/// The nanoseconds in a second.
const SECOND: u64 = 1_000_000_000;

/// The size of each operation, which costs 1000 s at the old rate, and 1 µs at the new one.
const SIZE: u64 = 1000;

/// Returns this rate with the default burst.
fn rate(per_second: u64) -> Rate {
    Rate {
        per_second: NonZeroU64::new(per_second).unwrap(),
        burst: None,
    }
}

/// Changes the rate while two queues charge an operation. Returns whether a charge at the old rate
/// remains.
fn keeps_old_charge() -> bool {
    let now = Instant::now();
    let budget = Arc::new(Budget::new(Some(rate(1))));
    // A usage that contains this second is from before the change.
    budget.spend(1, now);
    let queues = [(); 2].map(|()| {
        let budget = Arc::clone(&budget);
        thread::spawn(move || {
            budget.spend(SIZE, now);
            let charge = Charge::of_this_thread();
            let is_after_change = charge.before % (SIZE * SECOND) < SECOND;
            is_after_change && charge.cost == SIZE * SECOND && !charge.is_cleared
        })
    });
    budget.change(Some(rate(SECOND)));
    queues.map(|queue| queue.join().unwrap()).contains(&true)
}

#[test]
fn no_charge_at_the_old_rate_remains_after_a_change() {
    let executions = Exploration::with_preemptions(3);
    assert!(!executions.can_happen(keeps_old_charge));
    let relaxed = executions.with(Mistake::RelaxedOrderings);
    assert!(relaxed.can_happen(keeps_old_charge));
}
