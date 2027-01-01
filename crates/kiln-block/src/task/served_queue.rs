//! A queue of a disk, with its requests in flight.

use std::io;
use std::mem;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::time::Instant;

use kiln_event_loop::{Progress, Source};
use kiln_overlay::{Step, StepOutcome};
use kiln_rate_limit::RateLimits;
use kiln_served_image::Outcome;
use kiln_units::ByteSize;
use kiln_virtio::{ActiveQueue, AdaptivePolling, Coalescing, Hold, QueueError};

use super::queue_sources::QueueSources;
use crate::activity::DiskCounters;
use crate::disk::Disk;
use crate::disk_file::DiskFile;
use crate::fetching::Fetching;
use crate::formatted_reads::{FormattedReads, Redirected};
use crate::joint_flushes::JointFlushes;
use crate::overlaid::{Next, Overlaid};
use crate::request::{Advance, Answer, Demand, Located, Request, Status};
use crate::ring::{Operation, Ring, Submission};
use crate::system_calls::is_temporary;

/// The maximum number of new requests in one turn, so that other tasks of the worker are not
/// delayed.
const REQUESTS_AT_ONCE: usize = 64;

/// A queue with its requests in flight.
pub(super) struct ServedQueue {
    /// The queue.
    pub(super) active: ActiveQueue,
    /// The requests to the kernel.
    pub(super) ring: Ring<Work>,
    /// The I/O statistics.
    pub(super) counters: Arc<DiskCounters>,
    /// The overlay, if the disk has one.
    pub(super) overlaid: Option<Overlaid>,
    /// The flushes, if the disk has no overlay.
    pub(super) flushes: JointFlushes,
    /// Whether the sync of this queue for flushes has succeeded, but a sync by the VMM may have
    /// consumed its error. The queue waits for the end of that sync.
    pub(super) has_unconfirmed_flush: bool,
    /// The processing of reads from the base, if it is not raw.
    pub(super) formatted: Option<FormattedReads>,
    /// The reads that wait for a disk server, if there is one.
    pub(super) fetching: Option<Fetching>,
    /// Decides whether the task polls the queue.
    pub(super) polling: AdaptivePolling,
    /// Decides whether the task holds completed requests, to save interrupts.
    pub(super) coalescing: Coalescing,
    /// The number of bytes that the task itself can still write to buffers in this turn.
    pub(super) bytes_left: ByteSize,
    /// The requests that continue in the next turn, because of this limit.
    pub(super) postponed: Vec<Request>,
    /// The event sources of the task, except the ring.
    pub(super) _sources: QueueSources,
    /// The kernel has completed requests in the ring.
    pub(super) _completions: Option<Source<OwnedFd>>,
}

/// The time at which the kernel has completed operations.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Timing {
    /// The operations were submitted in this turn, so their data was in the page cache.
    Immediate,
    /// The operations were submitted in an earlier turn, and have waited for the storage.
    Delayed,
}

/// Work in flight.
pub(super) enum Work {
    /// A request of the driver.
    Request(Request),
    /// A step of an overlay commit.
    Step(Step),
    /// A sync for the flushes of a disk without an overlay.
    Flush,
    /// A sync of the overlay for a commit of an earlier session, which nothing waits for. Its
    /// result still counts, because Linux reports a write error only once.
    EarlierSync,
}

impl Submission for Work {
    fn operation(&self) -> Result<Operation<'_>, QueueError> {
        match self {
            Self::Request(request) => request.operation(),
            Self::Flush => Ok(Operation::Flush {
                file: DiskFile::Base,
            }),
            Self::Step(Step::Sync) | Self::EarlierSync => Ok(Operation::Flush {
                file: DiskFile::Overlay,
            }),
            Self::Step(Step::WritePage { position, page }) => Ok(Operation::WritePage {
                file: DiskFile::Overlay,
                position: *position,
                page,
            }),
        }
    }

    fn may_outlive_session(&self) -> bool {
        matches!(self, Self::Step(Step::Sync) | Self::EarlierSync)
    }
}

impl ServedQueue {
    /// Takes requests from the queue and submits them to the kernel, within the rate limits. The
    /// others stay in the queue.
    pub(super) fn begin_requests(
        &mut self,
        disk: &Disk,
        is_write_through: bool,
        limits: &RateLimits,
    ) -> Result<Progress, QueueError> {
        let failures = self.passable_failures(is_write_through);
        for number in 0..REQUESTS_AT_ONCE {
            if let Some(time) = limits.paused_until() {
                return Ok(Progress::Paused(time));
            }
            let Some(chain) = self.active.queue.pop()? else {
                self.end_failures(failures, number > 0, is_write_through);
                return Ok(Progress::Waiting);
            };
            if number == 0 {
                self.polling.record_requests(Instant::now());
            }
            let memory = self.active.queue.memory();
            match Demand::new(memory, chain, disk, is_write_through)? {
                Demand::Submit(request) => {
                    limits.spend(request.charged_size());
                    self.submit(request)?;
                }
                Demand::Answer(answer) => {
                    limits.spend(ByteSize::ZERO);
                    self.answer(answer)?;
                }
            }
        }
        Ok(Progress::More)
    }

    /// Completes the requests that the kernel has processed.
    pub(super) fn answer_completed(
        &mut self,
        disk: &Disk,
        timing: Timing,
    ) -> Result<(), QueueError> {
        while let Some((work, result)) = self.ring.take_completed() {
            match work {
                Work::Request(request) => self.end_request(request, result, disk, timing)?,
                Work::Flush => self.end_flush(result, disk)?,
                Work::Step(step) => self.end_step(step, &result, disk)?,
                Work::EarlierSync => self.end_earlier_sync(&result, disk),
            }
        }
        Ok(())
    }

    /// Completes a request after this result of the kernel, or submits the rest of it.
    pub(super) fn end_request(
        &mut self,
        mut request: Request,
        result: io::Result<u32>,
        disk: &Disk,
        timing: Timing,
    ) -> Result<(), QueueError> {
        let status = match result.map(|count| request.end_part(count)) {
            Ok(Advance::Complete) => return self.finish(request),
            Ok(Advance::Partial) => {
                if timing == Timing::Delayed {
                    request.note_wait();
                }
                return self.submit(request);
            }
            Ok(Advance::Nothing) => {
                log::warn!(
                    "a request to disk {} failed: another process has truncated its file",
                    disk.id()
                );
                Status::Failed
            }
            Err(error) if is_temporary(&error) => return self.submit(request),
            Err(error) => {
                let status = request.status_of(&error);
                if status == Status::Failed {
                    log::warn!("a request to disk {} failed: {error}", disk.id());
                }
                status
            }
        };
        if let Some(overlaid) = &mut self.overlaid {
            overlaid.note_failure(&request);
        }
        self.answer(request.into_answer(status))
    }

    /// Publishes the completed requests, unless the task holds them for a moment to save
    /// interrupts.
    pub(super) fn publish(&mut self, may_hold: bool, now: Instant) -> Result<Hold, QueueError> {
        let count = self.active.queue.unpublished_count();
        if may_hold {
            let hold = self.coalescing.hold(count, now);
            if hold != Hold::Publish {
                return Ok(hold);
            }
        }
        self.coalescing.end_batch();
        self.active.publish()?;
        Ok(Hold::Publish)
    }

    /// Continues the requests that exceeded the limit of the last turn.
    pub(super) fn submit_postponed(&mut self) -> Result<(), QueueError> {
        let mut postponed = mem::take(&mut self.postponed).into_iter();
        postponed.try_for_each(|request| self.submit(request))
    }

    /// Submits held writes whose sectors a snapshot has copied.
    pub(super) fn submit_held(&mut self) -> Result<(), QueueError> {
        let held = self.overlaid.as_mut().map(Overlaid::take_held);
        let mut held = held.unwrap_or_default().into_iter();
        held.try_for_each(|request| self.submit(request))
    }

    /// Continues the reads whose pieces a disk server has provided, or cannot provide.
    pub(super) fn submit_fetched(&mut self) -> Result<(), QueueError> {
        let ended = self.fetching.as_mut().map(Fetching::take_ended);
        for (request, outcome) in ended.unwrap_or_default() {
            match outcome {
                Outcome::Ready => self.submit(request)?,
                Outcome::Failed => self.answer(request.into_answer(Status::Failed))?,
            }
        }
        Ok(())
    }

    /// Submits a request to the kernel. A flush waits until the overlay is durable, and a snapshot
    /// can hold a write. A read can wait for a disk server.
    fn submit(&mut self, mut request: Request) -> Result<(), QueueError> {
        if request.is_flush() {
            return self.wait_until_durable(request);
        }
        if let Some(overlaid) = &mut self.overlaid {
            match overlaid.admit(request) {
                Some(admitted) => request = admitted,
                None => return Ok(()),
            }
        }
        let Some(mut request) = self.locate(request)? else {
            return Ok(());
        };
        self.announce_parts_ahead(&mut request);
        let changed = request.changed_sectors();
        let pushed = self.ring.push(Work::Request(request));
        // The worker writes a large request in steps, so earlier steps may have changed sectors.
        if pushed.is_err()
            && let Some((overlaid, sectors)) = self.overlaid.as_mut().zip(changed)
        {
            overlaid.note_failed_write(sectors);
        }
        match pushed? {
            // The ring has a slot for every entry of the queue, so the cause is lost data.
            Err(Work::Request(request)) => self.answer(request.into_answer(Status::Failed)),
            _ => Ok(()),
        }
    }

    /// Tells the kernel of the parts after the located one, so that it reads them at the same time.
    fn announce_parts_ahead(&mut self, request: &mut Request) {
        let Some(overlaid) = &self.overlaid else {
            return;
        };
        // A disk server may not have provided the later parts yet.
        if self.fetching.is_some() || !request.has_parts_ahead() {
            return;
        }
        for (file, positions) in overlaid.parts_ahead(request) {
            // The positions in an image of another format are not those in its file.
            if file != DiskFile::Base || self.formatted.is_none() {
                self.ring.announce(file, &positions);
            }
        }
    }

    /// Determines the location of the next part of a request. Returns the request if the kernel has
    /// to process this part. Otherwise, the request is complete or waits.
    fn locate(&mut self, mut request: Request) -> Result<Option<Request>, QueueError> {
        let (memory, bytes_left) = (self.active.queue.memory(), &mut self.bytes_left);
        let located = loop {
            let located = match &self.overlaid {
                Some(overlaid) => overlaid.locate(&mut request, memory, bytes_left),
                None => request.locate(None, memory, bytes_left),
            }?;
            if located != Located::InFile {
                break located;
            }
            let redirected = match &mut self.formatted {
                Some(reads) => reads.redirect(&mut request, memory, bytes_left)?,
                None => Redirected::To(Located::InFile),
            };
            match redirected {
                Redirected::To(located) => break located,
                Redirected::Advanced => {}
                Redirected::Failed => {
                    self.answer(request.into_answer(Status::Failed))?;
                    return Ok(None);
                }
            }
        };
        match located {
            Located::InFile => {
                return Ok(match &mut self.fetching {
                    Some(fetching) => fetching.admit(request),
                    None => Some(request),
                });
            }
            Located::Postponed => self.postponed.push(request),
            Located::Complete => self.finish(request)?,
        }
        Ok(None)
    }

    /// Completes a request, unless it must wait until the overlay is durable.
    fn finish(&mut self, request: Request) -> Result<(), QueueError> {
        if let Some(overlaid) = &mut self.overlaid {
            overlaid.note_completion(&request);
        }
        if request.is_durable_write() {
            return self.wait_until_durable(request);
        }
        self.answer(request.into_answer(Status::Done))
    }

    /// Submits the possible steps of a commit, if a request waits for it. If `may_submit` is false,
    /// this method only completes the requests of an ended commit.
    pub(super) fn proceed_with_commit(&mut self, may_submit: bool) -> Result<(), QueueError> {
        while let Some(overlaid) = &mut self.overlaid {
            let next = if may_submit {
                overlaid.next()
            } else {
                overlaid.next_ended()
            };
            match next {
                Next::Step(step) => self.submit_step(step)?,
                Next::Answer(requests, status) => self.answer_all(requests, status)?,
                Next::Nothing => break,
            }
        }
        Ok(())
    }

    /// Submits a step to the kernel.
    fn submit_step(&mut self, step: Step) -> Result<(), QueueError> {
        if self.ring.push(Work::Step(step))?.is_ok() {
            return Ok(());
        }
        // The ring reserves slots for all concurrent steps of a commit.
        self.record_outcome(StepOutcome::Failed);
        Ok(())
    }

    /// Records the outcome of a step.
    fn end_step(
        &mut self,
        step: Step,
        result: &io::Result<u32>,
        disk: &Disk,
    ) -> Result<(), QueueError> {
        let Some(outcome) = outcome_of(&step, result) else {
            return self.submit_step(step);
        };
        if let Err(error) = result {
            log::warn!("cannot write the overlay of disk {}: {error}", disk.id());
        }
        self.record_outcome(outcome);
        Ok(())
    }

    /// Records the result of a sync that an earlier session has left in flight.
    pub(super) fn end_earlier_sync(&mut self, result: &io::Result<u32>, disk: &Disk) {
        // A temporary error is not one of the storage, and the next commit begins with a sync.
        let failure = result.as_ref().err().filter(|error| !is_temporary(error));
        if let Some(error) = failure {
            log::warn!("cannot write the overlay of disk {}: {error}", disk.id());
        }
        if let Some(overlaid) = &mut self.overlaid {
            overlaid.end_earlier_sync(failure.is_none());
        }
    }

    /// Returns the requests that wait for a commit to the queue, so that the next session repeats
    /// them. The guest does not learn of this. A sync in flight continues.
    pub(super) fn withdraw_durable_requests(&mut self) {
        let Some(overlaid) = &mut self.overlaid else {
            return;
        };
        let requests = overlaid.withdraw(self.ring.outliving().is_some());
        let chains = requests.into_iter().map(Request::into_chain).collect();
        if let Err(error) = self.active.queue.put_back_all(chains) {
            // The queue is not at rest, so the device needs a reset.
            log::warn!("cannot return the open flushes of a disk to its queue: {error}");
        }
    }

    /// Records the outcome of a step of a commit.
    fn record_outcome(&mut self, outcome: StepOutcome) {
        if let Some(overlaid) = &mut self.overlaid {
            overlaid.end_step(outcome);
        }
    }

    /// Returns the chains of completed requests to the driver.
    pub(super) fn answer_all(
        &mut self,
        requests: Vec<Request>,
        status: Status,
    ) -> Result<(), QueueError> {
        let mut requests = requests.into_iter();
        requests.try_for_each(|request| self.answer(request.into_answer(status)))
    }

    /// Returns a chain to the driver.
    pub(super) fn answer(&mut self, answer: Answer) -> Result<(), QueueError> {
        self.counters.record(answer.operation, answer.status);
        let (chain, written) = answer.write_status(self.active.queue.memory())?;
        self.active.queue.complete(chain, written)
    }
}

/// Returns the outcome of a completed step. There is none after a temporary error, which is not one
/// of the storage: the step must be repeated, or its commit given up.
pub(super) fn outcome_of(step: &Step, result: &io::Result<u32>) -> Option<StepOutcome> {
    let is_done = match (step, result) {
        (Step::Sync, Ok(_)) => true,
        // A short write occurs only if the storage is full.
        (Step::WritePage { page, .. }, Ok(count)) => {
            usize::try_from(*count) == Ok(size_of_val(&**page))
        }
        (_, Err(error)) if is_temporary(error) => return None,
        (_, Err(_)) => false,
    };
    Some(if is_done {
        StepOutcome::Done
    } else {
        StepOutcome::Failed
    })
}

#[cfg(test)]
mod tests {
    use rustix::io::Errno;

    use super::*;

    #[test]
    fn a_temporary_error_is_no_failure_of_the_storage() {
        let outcome_after = |error: Errno| outcome_of(&Step::Sync, &Err(error.into()));
        assert_eq!(outcome_after(Errno::INTR), None);
        assert_eq!(outcome_after(Errno::AGAIN), None);
        assert_eq!(outcome_after(Errno::IO), Some(StepOutcome::Failed));
        assert_eq!(outcome_of(&Step::Sync, &Ok(0)), Some(StepOutcome::Done));
    }
}
