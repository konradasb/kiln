//! Waits for conditions with one time limit, so that a test fails with the name of the condition
//! instead of hanging.

use std::thread;
use std::time::{Duration, Instant};

/// The time limit for a condition. A guest needs several seconds to boot under nested
/// virtualization, and longer during other tests.
const LIMIT: Duration = Duration::from_secs(60);

/// The time between two checks of a condition.
const INTERVAL: Duration = Duration::from_millis(5);

/// Waits until a condition is true. `what` names the condition in the message of a failed test.
///
/// # Panics
///
/// Panics if the condition is still false after 60 s.
#[track_caller]
pub fn wait_until(what: &str, condition: impl FnMut() -> bool) {
    assert!(is_met_within(LIMIT, condition), "not in time: {what}");
}

/// Waits until a condition is true, or until the end of the time limit. Returns whether the
/// condition is true.
pub fn is_met_within(limit: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    while !condition() {
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(INTERVAL);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_condition_is_checked_until_it_is_met() {
        let mut checks = 0;
        wait_until("the third check", || {
            checks += 1;
            checks == 3
        });
        assert_eq!(checks, 3);
    }

    #[test]
    fn a_condition_that_is_never_met_ends_the_wait() {
        assert!(!is_met_within(Duration::from_millis(20), || false));
        assert!(is_met_within(Duration::ZERO, || true));
    }
}
