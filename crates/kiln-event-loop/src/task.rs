//! The interface between a worker and its tasks.

use std::time::Instant;

use crate::Token;

/// Work that a worker runs in bounded steps.
///
/// No method may block, because it would delay the other tasks of the worker.
pub trait Task: Send + 'static {
    /// The result of a stopped task.
    type Output: Send + 'static;

    /// Does the pending work, up to a bounded amount.
    fn run(&mut self, wakeup: Wakeup) -> Progress;

    /// Asks the task to start no new operations. While operations are in flight, the task is still
    /// woken up. It also runs once soon after this call.
    fn begin_stop(&mut self) {}

    /// Reverts [`Self::begin_stop`]. The task runs soon afterwards, and must then check all its
    /// sources.
    fn cancel_stop(&mut self) {}

    /// Whether no operation is in flight. The worker finishes a stopping task once this is true.
    fn is_idle(&self) -> bool {
        true
    }

    /// Ends the task and returns its result.
    fn finish(self) -> Self::Output;
}

/// The reason for a run of a task.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Wakeup {
    /// The source with this token had an event since the last run.
    Ready(Token),
    /// The task is new, had more work, or reached the end of its pause, or another thread woke it
    /// up. It must check all its sources, because earlier events are not reported again.
    Continue,
}

/// The state of a task after a run.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Progress {
    /// The task has no more work, and waits for its sources.
    Waiting,
    /// The task has more work, but not before this time. An event of a source still wakes it up
    /// earlier, and the result of that run replaces this one.
    Paused(Instant),
    /// The task has more work, and yields to the other tasks.
    More,
}

impl Progress {
    /// Returns `More` if the task has more work, and `Waiting` otherwise.
    #[must_use]
    pub fn with(has_more: bool) -> Self {
        if has_more { Self::More } else { Self::Waiting }
    }

    /// Combines the states of two parts of a task. The part that continues first determines the
    /// result.
    #[must_use]
    pub fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::More, _) | (_, Self::More) => Self::More,
            (Self::Paused(one), Self::Paused(other)) => Self::Paused(one.min(other)),
            (Self::Paused(time), Self::Waiting) | (Self::Waiting, Self::Paused(time)) => {
                Self::Paused(time)
            }
            (Self::Waiting, Self::Waiting) => Self::Waiting,
        }
    }
}
