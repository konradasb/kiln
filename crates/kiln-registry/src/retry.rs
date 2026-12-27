//! Repetition of failed requests.

use std::thread;
use std::time::Duration;

use crate::error::{Cause, Failure};

/// The maximum number of attempts in a row that achieve nothing. Docker has the same limit.
const MAX_ATTEMPTS: u32 = 5;

/// The wait before the second attempt. Each further wait is twice as long.
const FIRST_WAIT: Duration = Duration::from_millis(500);

/// What a failed connection means.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Phase {
    /// Nothing has worked yet, so the user should learn of the error at once.
    Start,
    /// The registry has already responded, so the network has probably failed for a moment.
    Transfer,
}

/// The attempts of one request.
#[derive(Debug)]
pub(crate) struct Attempts {
    /// The meaning of a failed connection.
    phase: Phase,
    /// The number of failed attempts since the last progress.
    failed: u32,
}

impl Attempts {
    /// Returns the state before the first attempt.
    pub(crate) fn new(phase: Phase) -> Self {
        Self { phase, failed: 0 }
    }

    /// Records that the last attempt was useful, although it has failed.
    pub(crate) fn record_progress(&mut self) {
        self.failed = 0;
    }

    /// Returns the wait before the next attempt, or the failure if there should be none.
    fn next_wait(&mut self, failure: Failure) -> Result<Duration, Failure> {
        let can_help = match failure.cause {
            Cause::Connection => self.phase == Phase::Transfer,
            Cause::Interruption => true,
            Cause::Final => false,
        };
        self.failed = self.failed.saturating_add(1);
        if !can_help || self.failed >= MAX_ATTEMPTS {
            return Err(failure);
        }
        let factor = 1_u32 << self.failed.saturating_sub(1).min(MAX_ATTEMPTS);
        Ok(FIRST_WAIT.saturating_mul(factor))
    }

    /// Waits before the next attempt.
    ///
    /// # Errors
    ///
    /// Fails with `failure` if another attempt cannot help.
    pub(crate) fn wait(&mut self, failure: Failure) -> Result<(), Failure> {
        let reason = failure.error.to_string();
        let wait = self.next_wait(failure)?;
        log::debug!("{}; next attempt in {wait:?}", reason.escape_debug());
        thread::sleep(wait);
        Ok(())
    }
}

/// Repeats a request until it succeeds, or until another attempt cannot help.
pub(crate) fn repeat<T>(
    phase: Phase,
    mut request: impl FnMut() -> Result<T, Failure>,
) -> Result<T, Failure> {
    let mut attempts = Attempts::new(phase);
    loop {
        match request() {
            Ok(result) => return Ok(result),
            Err(failure) => attempts.wait(failure)?,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::*;

    /// Returns a failure with a cause.
    fn failure(cause: Cause) -> Failure {
        let failure = Failure::interruption("a", &io::Error::other("b"));
        Failure { cause, ..failure }
    }

    /// Returns the waits after failures with a cause, in milliseconds.
    fn waits(phase: Phase, cause: Cause) -> Vec<u128> {
        let mut attempts = Attempts::new(phase);
        let waits = std::iter::from_fn(|| attempts.next_wait(failure(cause)).ok());
        waits.map(|wait| wait.as_millis()).collect()
    }

    #[test]
    fn the_waits_become_longer() {
        let expected = [500, 1000, 2000, 4000];
        assert_eq!(waits(Phase::Start, Cause::Interruption), expected);
        assert_eq!(waits(Phase::Transfer, Cause::Connection), expected);
    }

    #[test]
    fn some_failures_are_reported_at_once() {
        assert_eq!(waits(Phase::Start, Cause::Connection), []);
        assert_eq!(waits(Phase::Transfer, Cause::Final), []);
    }

    #[test]
    fn progress_starts_the_count_again() {
        let mut attempts = Attempts::new(Phase::Transfer);
        for _ in 0..100 {
            let wait = attempts.next_wait(failure(Cause::Interruption)).unwrap();
            assert_eq!(wait, FIRST_WAIT);
            attempts.record_progress();
        }
    }
}
