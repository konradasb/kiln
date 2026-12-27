//! A worker without a thread, for deterministic tests.

use std::fmt::{self, Debug, Formatter};
use std::io;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use super::Worker;
use super::event_loop::{EventLoop, Turn};

/// The result of [`Worker::step`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Step {
    /// There was no work.
    Idle,
    /// A task ran, was started or was stopped. There may be more work.
    Busy,
}

impl Worker {
    /// Returns a worker that runs only in calls of [`Worker::step`]. It has no seccomp filter,
    /// because a filter would apply to the thread of the caller.
    ///
    /// # Errors
    ///
    /// Fails if this process has reached its limit of files.
    pub fn stepped() -> io::Result<Self> {
        let (mut worker, event_loop) = Self::without_thread()?;
        worker.stepped = Some(Box::new(Mutex::new(event_loop)));
        Ok(worker)
    }

    /// Runs one turn of the event loop, and waits for work for at most this timeout. A worker with
    /// a thread returns [`Step::Idle`].
    pub fn step(&self, timeout: Duration) -> Step {
        let Some(event_loop) = &self.stepped else {
            return Step::Idle;
        };
        let mut event_loop = event_loop.lock().unwrap_or_else(PoisonError::into_inner);
        match event_loop.turn(Some(timeout)) {
            Turn::Busy => Step::Busy,
            Turn::Idle | Turn::Over => Step::Idle,
        }
    }
}

impl Debug for EventLoop {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("EventLoop").finish_non_exhaustive()
    }
}
