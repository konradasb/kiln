//! The common end of all tasks of a session.
//!
//! A stop can be cancelled only until a task has returned its queues. If each task did so on its
//! own, a device with one slow request could neither stop nor continue: the tasks of its other
//! queues would have ended already. A task without requests in flight therefore waits for the
//! others, and the last one wakes them. A cancelled stop then finds either all tasks or none.

use std::sync::{Arc, OnceLock, PoisonError};

use kiln_event_loop::{Progress, Task, Wakeup};

use crate::synchronization::{Mutex, MutexGuard, TaskWaker};

/// The state that all tasks of a session share.
#[derive(Debug, Default)]
pub(super) struct CommonEnd {
    /// The state of the stop.
    state: Mutex<EndState>,
    /// Wakes each task, in the order of the members.
    wakers: OnceLock<Vec<TaskWaker>>,
}

/// The state of a stop.
#[derive(Debug, Default)]
struct EndState {
    /// The current phase.
    phase: EndPhase,
    /// The state of each task.
    members: Vec<MemberState>,
    /// The number of calls of [`CommonEnd::begin`].
    stop_count: u64,
}

/// The phase of a session.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum EndPhase {
    /// The tasks serve the driver.
    #[default]
    Serving,
    /// The tasks complete their requests in flight.
    Stopping,
    /// No task has requests in flight, and each returns its queues when its worker runs.
    Over,
}

/// The state of a task, as the others need it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MemberState {
    /// The task can have requests in flight.
    Busy,
    /// The task has no requests in flight, and begins none.
    Idle,
    /// The task returns its queues now, or does not exist any more.
    Gone,
}

impl CommonEnd {
    /// Adds a task to the session.
    pub(super) fn add<T: Task>(self: &Arc<Self>, task: T) -> Member<T> {
        let mut state = self.lock();
        let index = state.members.len();
        state.members.push(MemberState::Busy);
        drop(state);
        Member {
            task,
            membership: Membership {
                end: Arc::clone(self),
                index,
                stop_count: 0,
            },
        }
    }

    /// Sets the wakers of all tasks, before the first stop.
    pub(super) fn set_wakers(&self, wakers: Vec<TaskWaker>) {
        // Each session sets them only once.
        let _ = self.wakers.set(wakers);
    }

    /// Permits the end of the session. The caller must then stop each task.
    pub(super) fn begin(&self) {
        let mut state = self.lock();
        state.stop_count = state.stop_count.saturating_add(1);
        if state.phase == EndPhase::Serving {
            state.phase = EndPhase::Stopping;
            for member in &mut state.members {
                if *member == MemberState::Idle {
                    *member = MemberState::Busy;
                }
            }
        }
    }

    /// Reverts [`Self::begin`]. Returns `false` if a task has already ended.
    pub(super) fn cancel(&self) -> bool {
        let mut state = self.lock();
        // The tasks end one after the other, and another task can block a worker until then.
        if state.phase == EndPhase::Over && state.members.contains(&MemberState::Gone) {
            return false;
        }
        state.phase = EndPhase::Serving;
        true
    }

    /// Lets each stopping task end on its own, because the stop will not be cancelled.
    pub(super) fn release(&self) {
        let previous = std::mem::replace(&mut self.lock().phase, EndPhase::Over);
        if previous == EndPhase::Stopping {
            self.wake_all_except(None);
        }
    }

    /// Records the state of a task that is to stop. `stop_count` is the number of stops that the
    /// task knows. Returns whether the task must end now.
    fn record(&self, index: usize, stop_count: u64, new: MemberState) -> bool {
        let mut state = self.lock();
        if stop_count < state.stop_count && new == MemberState::Idle {
            // The worker executes an earlier stop, which was cancelled. The task can still begin
            // requests before it receives the current one.
            return false;
        }
        if let Some(member) = state.members.get_mut(index) {
            *member = new;
        }
        let is_waiting = state.members.contains(&MemberState::Busy);
        let is_last = state.phase == EndPhase::Stopping && !is_waiting;
        if is_last {
            state.phase = EndPhase::Over;
        }
        let must_end = state.phase == EndPhase::Over && new != MemberState::Busy;
        if must_end && let Some(member) = state.members.get_mut(index) {
            *member = MemberState::Gone;
        }
        drop(state);
        if is_last {
            self.wake_all_except(Some(index));
        }
        must_end
    }

    /// Wakes the tasks, so that their workers check whether they can end.
    fn wake_all_except(&self, index: Option<usize>) {
        let wakers = self.wakers.get().into_iter().flatten().enumerate();
        for (_, waker) in wakers.filter(|(other, _)| Some(*other) != index) {
            waker.wake();
        }
    }

    /// Returns the state of the stop. No thread panics while it holds the lock.
    fn lock(&self) -> MutexGuard<'_, EndState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A task that ends together with the others of its session.
pub(super) struct Member<T> {
    /// The task.
    task: T,
    /// The relation to the other tasks. This field is dropped after the task.
    membership: Membership,
}

/// The place of a task in its session, which others do not wait for after this is dropped.
struct Membership {
    /// The state that all tasks share.
    end: Arc<CommonEnd>,
    /// The index of the task.
    index: usize,
    /// The number of stops that the task has received.
    stop_count: u64,
}

impl Drop for Membership {
    fn drop(&mut self) {
        self.end
            .record(self.index, self.stop_count, MemberState::Gone);
    }
}

impl<T: Task> Task for Member<T> {
    type Output = T::Output;

    fn run(&mut self, wakeup: Wakeup) -> Progress {
        self.task.run(wakeup)
    }

    fn begin_stop(&mut self) {
        let stop_count = &mut self.membership.stop_count;
        *stop_count = stop_count.saturating_add(1);
        self.task.begin_stop();
    }

    fn cancel_stop(&mut self) {
        self.task.cancel_stop();
    }

    fn is_idle(&self) -> bool {
        let is_idle = self.task.is_idle();
        let state = if is_idle {
            MemberState::Idle
        } else {
            MemberState::Busy
        };
        let Membership {
            end,
            index,
            stop_count,
        } = &self.membership;
        end.record(*index, *stop_count, state)
    }

    fn finish(self) -> T::Output {
        self.task.finish()
    }
}
