//! A condition variable, which [`Mistake::NoWakeups`] makes useless.

use std::sync::{LockResult, PoisonError};
use std::time::Duration;

use loom::sync::MutexGuard;

use crate::exploration::Mistake;

/// A condition variable with the methods of the standard library.
#[derive(Debug, Default)]
pub struct Condvar(loom::sync::Condvar);

impl Condvar {
    /// Returns a condition variable for which no thread waits.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Releases the lock, waits for a notification, and takes the lock again.
    ///
    /// # Errors
    ///
    /// Fails if the lock is poisoned.
    ///
    /// # Panics
    ///
    /// Panics with [`Mistake::NoWakeups`], because the wait would never end. Loom itself would find
    /// this deadlock only after it has lost the state that the drop of the guard needs.
    #[track_caller]
    pub fn wait<'lock, T>(&self, guard: MutexGuard<'lock, T>) -> LockResult<MutexGuard<'lock, T>> {
        assert!(
            !Mistake::NoWakeups.is_made(),
            "deadlock: no notification ends the wait"
        );
        self.0.wait(guard)
    }

    /// Does the same as [`Self::wait`]. The time never ends, so a lost notification is a deadlock.
    ///
    /// # Errors
    ///
    /// Fails if the lock is poisoned.
    ///
    /// # Panics
    ///
    /// Panics like [`Self::wait`].
    #[track_caller]
    pub fn wait_timeout<'lock, T>(
        &self,
        guard: MutexGuard<'lock, T>,
        _time: Duration,
    ) -> LockResult<(MutexGuard<'lock, T>, ())> {
        match self.wait(guard) {
            Ok(guard) => Ok((guard, ())),
            Err(error) => Err(PoisonError::new((error.into_inner(), ()))),
        }
    }

    /// Wakes all waiting threads.
    #[track_caller]
    pub fn notify_all(&self) {
        self.0.notify_all();
    }
}
