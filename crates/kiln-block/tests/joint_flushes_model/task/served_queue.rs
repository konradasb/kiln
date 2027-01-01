//! A queue of the device with its two sides, in place of `src/task/served_queue.rs`.
//!
//! The order of the steps in [`ServedQueue::serve`] and [`ServedQueue::discard`] is that of
//! `src/task.rs`, which also serves reads, overlays and disk servers.

use std::collections::VecDeque;
use std::io;
use std::mem;
use std::sync::Arc;
use std::time::Instant;

use kiln_virtio::QueueError;
use loom::sync::Mutex;
use loom::sync::atomic::{AtomicBool, Ordering};

use crate::disk::Disk;
use crate::joint_flushes::{JointFlushes, SharedFlushes};
use crate::request::{Answer, Request, Status};
use crate::synchronization::Event;

/// A queue as its driver sees it.
#[derive(Debug)]
pub(crate) struct DriverQueue {
    /// The requests that the device has not taken yet.
    available: Mutex<VecDeque<Request>>,
    /// Wakes the task of the queue: for new requests, for a stop, and for the end of a sync of
    /// another queue.
    pub(crate) event: Arc<Event>,
    /// Whether the device is about to stop.
    is_stopping: AtomicBool,
}

impl DriverQueue {
    /// Returns an empty queue.
    pub(crate) fn new() -> Self {
        Self {
            available: Mutex::new(VecDeque::new()),
            event: Arc::new(Event::new().unwrap()),
            is_stopping: AtomicBool::new(false),
        }
    }

    /// Submits a request. The lock makes its order with the failure definite.
    pub(crate) fn submit(&self, disk: &Disk) {
        let mut available = self.available.lock().unwrap();
        available.push_back(Request {
            knows_of_failure: disk.has_reported.load(Ordering::Acquire),
        });
        drop(available);
        self.event.signal_always();
    }

    /// Requests the task to end as soon as it has no request in flight.
    pub(crate) fn begin_stop(&self) {
        self.is_stopping.store(true, Ordering::Release);
        self.event.signal_always();
    }

    /// Allows a new session.
    pub(crate) fn end_stop(&self) {
        self.is_stopping.store(false, Ordering::Release);
    }

    /// Removes the requests that the device has not taken, as a reset does.
    pub(crate) fn clear(&self) {
        self.available.lock().unwrap().clear();
    }
}

/// Work in flight.
#[derive(Debug)]
pub(super) enum Work {
    /// A durable write of a driver without flushes.
    Write(Request),
    /// A sync for the flushes.
    Flush,
}

/// The requests to the host, in place of `src/ring.rs`.
pub(super) struct Ring {
    /// The disk.
    disk: Arc<Disk>,
    /// The work in flight.
    in_flight: Vec<Work>,
}

impl Ring {
    pub(super) fn is_idle(&self) -> bool {
        self.in_flight.is_empty()
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "the signature is that of the production code"
    )]
    pub(super) fn push(&mut self, work: Work) -> Result<Result<(), Work>, QueueError> {
        if matches!(work, Work::Flush) {
            self.disk.begin_sync();
        }
        self.in_flight.push(work);
        Ok(Ok(()))
    }

    /// Completes the oldest work.
    fn take_completed(&mut self) -> Option<(Work, io::Result<u32>)> {
        if self.in_flight.is_empty() {
            return None;
        }
        let work = self.in_flight.remove(0);
        let result = match work {
            Work::Write(_) => Ok(0),
            Work::Flush => self.disk.end_sync(),
        };
        Some((work, result))
    }
}

/// An overlay, which the disk does not have.
pub(super) enum Overlaid {}

impl Overlaid {
    pub(super) fn wait(&mut self, _request: Request) -> Option<Request> {
        match *self {}
    }
}

/// When the driver receives the answers to requests that fail together.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FailedAnswers {
    /// Before the other queues learn of the failure.
    First,
    /// Afterwards, which is a mistake.
    Last,
}

/// How the driver makes its data durable.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Durability {
    /// With flushes.
    Flushes,
    /// With each write, because it does not use `VIRTIO_BLK_F_FLUSH`.
    Writes,
}

/// A queue with its requests in flight.
pub(crate) struct ServedQueue {
    /// The side of the driver.
    driver: Arc<DriverQueue>,
    /// The disk.
    disk: Arc<Disk>,
    /// How the driver makes its data durable.
    durability: Durability,
    /// When the driver receives the answers to requests that fail together.
    failed_answers: FailedAnswers,
    /// The requests to the host.
    pub(super) ring: Ring,
    /// The overlay.
    pub(super) overlaid: Option<Overlaid>,
    /// The flushes.
    pub(super) flushes: JointFlushes,
    /// Whether a sync by the VMM may have consumed the error of a successful sync.
    pub(super) has_unconfirmed_flush: bool,
    /// The completed requests that the driver does not see yet.
    unpublished: Vec<Answer>,
    /// All results that the driver has received.
    pub(crate) results: Vec<Status>,
    /// Whether the driver received a success that it must not trust.
    pub(crate) has_wrong_success: bool,
}

impl ServedQueue {
    /// Returns the queue at this position for a new session.
    pub(crate) fn new(
        index: usize,
        queues: &[Arc<DriverQueue>],
        shared: &Arc<SharedFlushes>,
        disk: &Arc<Disk>,
        durability: Durability,
        failed_answers: FailedAnswers,
    ) -> Self {
        let wakeups: Vec<_> = queues
            .iter()
            .map(|queue| Arc::clone(&queue.event))
            .collect();
        Self {
            driver: Arc::clone(&queues[index]),
            disk: Arc::clone(disk),
            durability,
            failed_answers,
            ring: Ring {
                disk: Arc::clone(disk),
                in_flight: Vec::new(),
            },
            overlaid: None,
            flushes: JointFlushes::new(Arc::clone(shared), index, &wakeups),
            has_unconfirmed_flush: false,
            unpublished: Vec::new(),
            results: Vec::new(),
            has_wrong_success: false,
        }
    }

    /// Serves the queue until the driver has received this number of results.
    pub(crate) fn serve_requests(&mut self, count: usize) {
        while self.results.len() < count {
            if !self.serve(true).unwrap() && self.results.len() < count {
                self.driver.event.wait();
            }
        }
    }

    /// Serves the queue until the task would sleep.
    pub(crate) fn serve_all(&mut self) {
        while self.serve(true).unwrap() {}
    }

    /// Serves the queue until the device stops.
    pub(crate) fn serve_until_stop(&mut self) {
        loop {
            let is_stopping = self.driver.is_stopping.load(Ordering::Acquire);
            let has_more = self.serve(!is_stopping).unwrap();
            if is_stopping && self.ring.is_idle() && self.flushes.is_idle() {
                return;
            }
            if !has_more {
                self.driver.event.wait();
            }
        }
    }

    /// Serves the queue for one turn, in which its task may begin a sync. The driver then violates
    /// the protocol, and the task discards all requests.
    pub(crate) fn serve_until_violation(&mut self) {
        self.serve(true).unwrap();
        self.unpublished.clear();
        while !self.discard() {}
    }

    /// Completes and begins requests. Returns whether the next turn must follow without a wakeup.
    fn serve(&mut self, takes_requests: bool) -> Result<bool, QueueError> {
        let disk = Arc::clone(&self.disk);
        while let Some((work, result)) = self.ring.take_completed() {
            match work {
                Work::Write(request) => self.wait_until_durable(request)?,
                Work::Flush => self.end_flush(result, &disk)?,
            }
        }
        if takes_requests {
            self.begin_requests()?;
        }
        self.proceed_with_flushes(&disk)?;
        self.show_answers();
        let has_failure = self.passable_failures(self.is_write_through()).is_some();
        // The host completes all work by itself.
        Ok(!self.ring.is_idle() || has_failure && takes_requests)
    }

    /// Takes all requests from the queue.
    fn begin_requests(&mut self) -> Result<(), QueueError> {
        let is_write_through = self.is_write_through();
        let failures = self.passable_failures(is_write_through);
        let mut has_taken = false;
        loop {
            let next = self.driver.available.lock().unwrap().pop_front();
            let Some(request) = next else {
                self.end_failures(failures, has_taken, is_write_through);
                return Ok(());
            };
            has_taken = true;
            match self.durability {
                Durability::Flushes => self.wait_until_durable(request)?,
                Durability::Writes => _ = self.ring.push(Work::Write(request))?,
            }
        }
    }

    /// Discards completed requests. Returns whether none is left.
    fn discard(&mut self) -> bool {
        let disk = Arc::clone(&self.disk);
        while let Some((work, result)) = self.ring.take_completed() {
            if matches!(work, Work::Flush) {
                self.end_unanswered_flush(result, &disk);
            }
        }
        if self.ring.is_idle() {
            self.flushes.give_up();
        }
        self.ring.is_idle() && self.flushes.is_idle()
    }

    /// Returns whether every write must be durable at completion.
    fn is_write_through(&self) -> bool {
        self.durability == Durability::Writes
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "the signature is that of the production code"
    )]
    pub(super) fn answer(&mut self, answer: Answer) -> Result<(), QueueError> {
        self.unpublished.push(answer);
        Ok(())
    }

    pub(super) fn answer_all(
        &mut self,
        requests: Vec<Request>,
        status: Status,
    ) -> Result<(), QueueError> {
        let mut requests = requests.into_iter();
        requests.try_for_each(|request| self.answer(request.into_answer(status)))
    }

    /// Shows the completed requests to the driver after a failure.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the signature is that of the production code"
    )]
    pub(super) fn publish(&mut self, _may_hold: bool, _now: Instant) -> Result<(), QueueError> {
        // With the mistake, the driver receives them at the end of the turn.
        if self.failed_answers == FailedAnswers::First {
            self.show_answers();
        }
        Ok(())
    }

    /// Shows the completed requests to the driver.
    fn show_answers(&mut self) {
        for answer in mem::take(&mut self.unpublished) {
            self.results.push(answer.status);
            match answer.status {
                Status::Failed => self.disk.has_reported.store(true, Ordering::Release),
                // The data was lost before the driver submitted its first request.
                Status::Done => self.has_wrong_success |= !answer.request.knows_of_failure,
            }
        }
    }
}
