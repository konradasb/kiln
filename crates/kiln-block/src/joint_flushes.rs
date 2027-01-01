//! The flushes of a disk without an overlay, with one sync at a time for all queues.
//!
//! Linux reports lost data to one sync for each open file, and the next sync succeeds. If two
//! flushes were in flight, only one of them would fail. The guest would take the success of the
//! other as the proof that its data is durable, although that data is lost.
//!
//! The task of one queue therefore executes a sync for the waiting flushes of all queues. Flushes
//! that arrive meanwhile wait for the next sync, and fail together with the current one. After a
//! failed sync, each queue also fails the flushes that it has not taken from the driver yet,
//! because the driver may have submitted them before it learned of the failure.
//!
//! A queue without flushes takes no lock.

use std::mem;
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use crate::durable_requests::DurableRequests;
use crate::request::{Request, Status};
use crate::synchronization::{AtomicU64, Event, Mutex, MutexGuard};

/// The flushes of all queues of a disk. It outlives a session, because flushes that were submitted
/// before a failure can stay in a queue during a stop of the device.
#[derive(Debug)]
pub(crate) struct SharedFlushes {
    /// The state that changes.
    state: Mutex<State>,
    /// The number of failed syncs.
    failures: AtomicU64,
    /// For each queue, the number of failed syncs that no longer affect its flushes.
    passed_failures: Vec<AtomicU64>,
}

/// The sync in flight and the requests.
#[derive(Debug)]
struct State {
    /// The queue whose task executes the current sync.
    leader: Option<usize>,
    /// The requests of each queue.
    queues: Vec<DurableRequests>,
}

/// The flushes of a disk, as one of its queues uses them.
pub(crate) struct JointFlushes {
    /// The state that all queues share.
    shared: Arc<SharedFlushes>,
    /// The position of the queue in the shared state.
    index: usize,
    /// Wakes the task of each queue when another task has ended a sync. Empty for a single queue.
    wakeups: Vec<Arc<Event>>,
    /// The number of requests of this queue in the shared state.
    open_count: usize,
}

impl SharedFlushes {
    /// Returns the state for a disk with `count` queues.
    pub(crate) fn for_queues(count: usize) -> Self {
        Self {
            state: Mutex::new(State {
                leader: None,
                queues: (0..count).map(|_| DurableRequests::default()).collect(),
            }),
            failures: AtomicU64::new(0),
            passed_failures: (0..count).map(|_| AtomicU64::new(0)).collect(),
        }
    }

    /// Forgets the failures, because a new driver has not submitted any flush yet.
    pub(crate) fn begin_driver(&self) {
        let failures = self.failures.load(Ordering::Acquire);
        for passed in &self.passed_failures {
            passed.store(failures, Ordering::Relaxed);
        }
    }

    /// Returns the state that changes.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns whether flushes of a queue fail because of an earlier sync.
    fn has_failure_for(&self, index: usize) -> bool {
        let passed = self.passed_failures.get(index);
        passed.is_some_and(|passed| {
            passed.load(Ordering::Relaxed) != self.failures.load(Ordering::Acquire)
        })
    }
}

impl State {
    /// Ends the current sync with this result. After a failure, the requests that wait for the next
    /// sync fail too, because that sync would not report the lost data.
    fn end_sync(&mut self, status: Status) {
        self.leader = None;
        for queue in &mut self.queues {
            if status == Status::Failed {
                queue.committing.append(&mut queue.waiting);
            }
            queue.end_commit(status);
        }
    }
}

impl JointFlushes {
    /// Returns the flushes for the queue at this position. `wakeups` contains an event for each
    /// queue, or none for a single one.
    pub(crate) fn new(shared: Arc<SharedFlushes>, index: usize, wakeups: &[Arc<Event>]) -> Self {
        Self {
            shared,
            index,
            wakeups: wakeups.to_vec(),
            open_count: 0,
        }
    }

    /// Returns the event that wakes the task of this queue, if there are others. Their commits and
    /// writes signal the same event.
    pub(crate) fn wakeup(&self) -> Option<Arc<Event>> {
        self.wakeups.get(self.index).cloned()
    }

    /// Queues a request until all earlier writes are durable. Returns the request if it must fail
    /// instead.
    pub(crate) fn wait(&mut self, request: Request) -> Option<Request> {
        let mut state = self.shared.state();
        if self.shared.has_failure_for(self.index) {
            return Some(request);
        }
        let Some(own) = state.queues.get_mut(self.index) else {
            return Some(request);
        };
        own.waiting.push(request);
        self.open_count = self.open_count.saturating_add(1);
        None
    }

    /// Returns whether the task of this queue must submit a sync now. It covers the waiting
    /// requests of all queues.
    pub(crate) fn begin_sync(&mut self) -> bool {
        if self.open_count == 0 {
            return false;
        }
        let mut state = self.shared.state();
        let own = state.queues.get(self.index);
        if state.leader.is_some() || own.is_none_or(|own| own.waiting.is_empty()) {
            return false;
        }
        for queue in &mut state.queues {
            queue.committing = mem::take(&mut queue.waiting);
        }
        state.leader = Some(self.index);
        true
    }

    /// Takes requests of this queue whose sync has ended, with its result.
    pub(crate) fn take_ended(&mut self) -> Option<(Vec<Request>, Status)> {
        if self.open_count == 0 {
            return None;
        }
        let (requests, status) = self.with_own(|own| own.ended.pop()).flatten()?;
        self.open_count = self.open_count.saturating_sub(requests.len());
        Some((requests, status))
    }

    /// Records that the sync of this queue has succeeded.
    pub(crate) fn end_sync(&self) {
        let mut state = self.shared.state();
        state.end_sync(Status::Done);
        self.wake_waiting(&state);
    }

    /// Takes the open requests of this queue, whose sync has failed. The driver must receive their
    /// answers before [`Self::end_failed_sync`]: until then, all new flushes of other queues fail
    /// too.
    pub(crate) fn take_failed(&mut self) -> Vec<Request> {
        self.open_count = 0;
        let own = self.with_own(mem::take);
        own.map_or_default(DurableRequests::into_requests)
    }

    /// Records that the sync of this queue has failed, for the other queues.
    pub(crate) fn end_failed_sync(&self) {
        let mut state = self.shared.state();
        state.end_sync(Status::Failed);
        self.shared.failures.fetch_add(1, Ordering::Release);
        // Every queue can have flushes that it has not taken from the driver yet.
        let others = self.wakeups.iter().enumerate();
        for (_, wakeup) in others.filter(|(other, _)| *other != self.index) {
            wakeup.signal();
        }
    }

    /// Returns the number of failures before the task takes requests from the queue, if flushes
    /// fail because of them. [`Self::pass_failures`] ends this.
    pub(crate) fn failures(&self) -> Option<u64> {
        let has_failure = self.shared.has_failure_for(self.index);
        has_failure.then(|| self.shared.failures.load(Ordering::Acquire))
    }

    /// Records that the queue has been empty after this number of failures. The driver has
    /// submitted all later flushes after it could learn of the failures.
    pub(crate) fn pass_failures(&self, failures: u64) {
        if let Some(passed) = self.shared.passed_failures.get(self.index) {
            passed.store(failures, Ordering::Relaxed);
        }
    }

    /// Returns whether no request of this queue waits.
    pub(crate) fn is_idle(&self) -> bool {
        self.open_count == 0
    }

    /// Drops the requests of this queue, which are never completed. If its task executes a sync,
    /// another queue begins a new one. No sync of this queue may be in flight.
    pub(crate) fn give_up(&mut self) {
        drop(self.take_failed());
        let mut state = self.shared.state();
        if state.leader == Some(self.index) {
            state.leader = None;
            for queue in &mut state.queues {
                queue.waiting.append(&mut queue.committing);
            }
            self.wake_waiting(&state);
        }
    }

    /// Calls `access` with the requests of this queue.
    fn with_own<T>(&self, access: impl FnOnce(&mut DurableRequests) -> T) -> Option<T> {
        self.shared.state().queues.get_mut(self.index).map(access)
    }

    /// Wakes the tasks of the other queues that have requests.
    fn wake_waiting(&self, state: &State) {
        let queues = self.wakeups.iter().zip(&state.queues).enumerate();
        for (other, (wakeup, queue)) in queues {
            if other != self.index && !queue.is_empty() {
                wakeup.signal();
            }
        }
    }
}
