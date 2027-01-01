//! Counters of the states that the targets reach.
//!
//! A target that stops testing does not fail: its inputs are all refused, or a change of a library
//! makes a state unreachable. Targets with states that only a sequence of valid actions reaches
//! therefore count these states. A test runs generated inputs, and fails if a counter remains zero.

#[cfg(test)]
use std::cell::RefCell;
#[cfg(test)]
use std::collections::BTreeMap;

#[cfg(test)]
thread_local! {
    /// The number of times that this thread has reached each state.
    static COUNTS: RefCell<BTreeMap<&'static str, u64>> = RefCell::default();
}

/// Counts a state that the target of this thread has reached. When fuzzing, this does nothing.
#[cfg_attr(
    not(test),
    expect(clippy::missing_const_for_fn, reason = "tests count")
)]
pub(crate) fn reached(state: &'static str) {
    #[cfg(test)]
    COUNTS.with_borrow_mut(|counts| *counts.entry(state).or_default() += 1);
    #[cfg(not(test))]
    let _ = state;
}

/// Returns the counters of this thread, and resets them.
#[cfg(test)]
pub(crate) fn take_counts() -> BTreeMap<&'static str, u64> {
    COUNTS.take()
}
