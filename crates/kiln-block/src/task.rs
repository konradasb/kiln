//! The task that serves one queue of a disk.

use std::io;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::time::Instant;

use kiln_event_loop::{Progress, Source, Sources, Task, Wakeup};
use kiln_memory::GuestMemory;
use kiln_rate_limit::RateLimits;
use kiln_units::ByteSize;
use kiln_virtio::{
    ActiveQueue, AdaptivePolling, Coalescing, DriverSignal, Hold, QueueError, Session,
};

use crate::FEATURE_FLUSH;
use crate::activity::DiskCounters;
use crate::block_order::QueueClaims;
use crate::fetching::Fetching;
use crate::formatted_reads::FormattedReads;
use crate::joint_flushes::JointFlushes;
use crate::overlaid::Overlaid;
use crate::ring::Ring;
use crate::storage::Storage;
use queue_sources::{COMPLETION, QueueSources};
use served_queue::{ServedQueue, Timing, Work, outcome_of};

mod flushes;
mod queue_sources;
mod served_queue;
#[cfg(test)]
mod tests;

/// The maximum number of bytes that the worker itself writes to buffers in one turn: zeros, and the
/// content of compressed clusters. More would delay its other tasks.
const WRITTEN_AT_ONCE: ByteSize = ByteSize::from_mib(4);

/// The state of a queue that the device provides.
pub(crate) struct QueueResources {
    /// The overlay, if the disk has one.
    pub(crate) overlaid: Option<Overlaid>,
    /// The order of writes to the same block, if the disk needs it.
    pub(crate) claims: Option<QueueClaims>,
    /// The flushes, if the disk has no overlay.
    pub(crate) flushes: JointFlushes,
    /// The processing of reads from the base, if it is not raw.
    pub(crate) formatted: Option<FormattedReads>,
    /// The reads that wait for a disk server, if there is one.
    pub(crate) fetching: Option<Fetching>,
    /// The I/O statistics.
    pub(crate) counters: Arc<DiskCounters>,
}

/// Serves the requests of a driver in one queue.
pub(crate) struct BlockTask {
    /// The disk, which receives the rings at the end.
    storage: Arc<Storage>,
    /// The queue.
    queue: ServedQueue,
    /// Reports a violation of the protocol to the driver.
    signal: Arc<DriverSignal>,
    /// Whether every write must be durable at completion.
    is_write_through: bool,
    /// The rate limits.
    limits: RateLimits,
    /// The current phase.
    phase: Phase,
}

/// The phase of a task.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    /// The task accepts new requests and completes those in flight.
    Serving,
    /// The task only completes requests in flight, because the device is about to stop. The next
    /// session repeats those that wait for a commit of the overlay.
    Stopping,
    /// The task only waits for requests in flight, because the driver violated the protocol.
    Broken,
}

impl BlockTask {
    /// Returns a task that serves the queue of this session.
    pub(crate) fn new(
        session: Session,
        storage: Arc<Storage>,
        resources: QueueResources,
        limits: RateLimits,
        sources: &Sources,
    ) -> io::Result<Self> {
        let active = session.queues.into_iter().next();
        let active = active.ok_or_else(|| io::Error::other("the session has no queue"))?;
        let queue_sources = QueueSources::register(&active, &resources, sources)?;
        let QueueResources {
            overlaid,
            flushes,
            claims,
            formatted,
            fetching,
            counters,
        } = resources;
        let memory = active.queue.memory();
        // This is the last step that can fail, because only `take_ring` puts the ring back.
        let (ring, completions) = take_ring(&storage, memory, claims, sources)?;
        let queue = ServedQueue {
            _sources: queue_sources,
            _completions: completions,
            active,
            ring,
            counters,
            overlaid,
            flushes,
            has_unconfirmed_flush: false,
            formatted,
            fetching,
            polling: AdaptivePolling::new(Instant::now()),
            coalescing: Coalescing::default(),
            bytes_left: WRITTEN_AT_ONCE,
            postponed: Vec::new(),
        };
        Ok(Self {
            storage,
            queue,
            signal: session.signal,
            is_write_through: session.features & FEATURE_FLUSH == 0,
            limits,
            phase: Phase::Serving,
        })
    }

    /// Processes completions and new requests.
    fn serve(&mut self) -> Result<Progress, QueueError> {
        let queue = &mut self.queue;
        queue.bytes_left = WRITTEN_AT_ONCE;
        queue.ring.begin_turn();
        queue.submit_postponed()?;
        queue.answer_completed(&self.storage.disk, Timing::Delayed)?;
        queue.submit_held()?;
        queue.submit_fetched()?;
        let mut progress = Progress::Waiting;
        if self.phase == Phase::Serving {
            let (disk, limits) = (&self.storage.disk, &self.limits);
            progress = queue.begin_requests(disk, self.is_write_through, limits)?;
        }
        // A stopping task leaves the rest of a commit to the next session.
        let may_commit = self.phase == Phase::Serving;
        queue.proceed_with_commit(may_commit)?;
        queue.proceed_with_flushes(&self.storage.disk)?;
        queue.ring.submit();
        // Data in the page cache is available immediately.
        queue.answer_completed(&self.storage.disk, Timing::Immediate)?;
        queue.proceed_with_commit(may_commit)?;
        queue.proceed_with_flushes(&self.storage.disk)?;
        let is_paused = matches!(progress, Progress::Paused(_));
        let now = Instant::now();
        let hold = queue.publish(self.phase == Phase::Serving && !is_paused, now)?;
        // The driver sends no notifications while the task polls or holds requests.
        let has_more = match hold {
            Hold::Poll => true,
            Hold::Sleep(end) => {
                progress = progress.and(Progress::Paused(end));
                false
            }
            Hold::Publish => {
                self.phase == Phase::Serving
                    && progress == Progress::Waiting
                    && (queue.polling.continues(now)
                        || queue.active.queue.resume_notifications()?)
            }
        };
        // The driver may have submitted flushes before it could learn of a failed one.
        let has_failure = queue.passable_failures(self.is_write_through).is_some();
        if has_more
            || queue.ring.has_unsubmitted()
            || !queue.postponed.is_empty()
            || has_failure && progress == Progress::Waiting && self.phase == Phase::Serving
        {
            progress = Progress::More;
        }
        Ok(progress)
    }

    /// Drops the reads that wait for a disk server, if the driver has abandoned them.
    fn drop_abandoned(&mut self) {
        if let Some(fetching) = &mut self.queue.fetching {
            fetching.drop_abandoned();
        }
    }

    /// Discards completed requests without a response. More work remains if the kernel has not
    /// accepted all requests.
    fn discard(&mut self) -> Progress {
        let queue = &mut self.queue;
        queue.ring.begin_turn();
        queue.ring.submit();
        while let Some((work, result)) = queue.ring.take_completed() {
            // A failed sync must be recorded, because the host does not report the error again. The
            // overlay must also record the sectors that a write has replaced: the next snapshot and
            // a migration must include them.
            match (work, &mut queue.overlaid) {
                (Work::Request(request), Some(overlaid)) => overlaid.note_failure(&request),
                (Work::Step(step), Some(overlaid)) => {
                    // Without an outcome, the end of the queue gives the commit up.
                    if let Some(outcome) = outcome_of(&step, &result) {
                        overlaid.end_step(outcome);
                    }
                }
                (Work::EarlierSync, _) => queue.end_earlier_sync(&result, &self.storage.disk),
                (Work::Flush, _) => queue.end_unanswered_flush(result, &self.storage.disk),
                (Work::Request(_) | Work::Step(_), None) => {}
            }
        }
        if let Some(fetching) = &mut queue.fetching {
            fetching.give_up();
        }
        if queue.ring.is_idle() {
            // The other queues of the disk continue until the driver resets the device.
            queue.flushes.give_up();
            if let Some(overlaid) = &mut queue.overlaid {
                overlaid.give_up();
            }
        }
        Progress::with(queue.ring.has_unsubmitted())
    }
}

/// Takes the ring of a queue, and registers its completions. After an error, the ring is available
/// to the next session.
fn take_ring(
    storage: &Arc<Storage>,
    memory: &GuestMemory,
    claims: Option<QueueClaims>,
    sources: &Sources,
) -> io::Result<(Ring<Work>, Option<Source<OwnedFd>>)> {
    let ring = Ring::new(Arc::clone(storage), memory, Work::EarlierSync, claims)?;
    let completions = ring.completions().and_then(|descriptor| {
        let source = descriptor.map(|descriptor| sources.add(descriptor, COMPLETION));
        source.transpose()
    });
    match completions {
        Ok(completions) => Ok((ring, completions)),
        Err(error) => {
            storage.spare_queues.put_back(ring.into_spare());
            Err(error)
        }
    }
}

impl Task for BlockTask {
    type Output = Vec<ActiveQueue>;

    fn run(&mut self, _wakeup: Wakeup) -> Progress {
        match self.phase {
            Phase::Broken => return self.discard(),
            Phase::Stopping => self.drop_abandoned(),
            Phase::Serving => {}
        }
        self.serve().unwrap_or_else(|error| {
            log::warn!(
                "the driver of disk {} violated the virtio protocol: {error}",
                self.storage.disk.id()
            );
            self.phase = Phase::Broken;
            self.signal.report_broken();
            self.discard()
        })
    }

    fn begin_stop(&mut self) {
        if self.phase == Phase::Serving {
            self.phase = Phase::Stopping;
            self.drop_abandoned();
        }
    }

    fn cancel_stop(&mut self) {
        if self.phase == Phase::Stopping {
            self.phase = Phase::Serving;
        }
    }

    fn is_idle(&self) -> bool {
        let queue = &self.queue;
        let is_broken = self.phase == Phase::Broken;
        // After a violation of the protocol, requests that wait for zeros are never completed, and
        // completed requests are not published.
        let is_settled =
            is_broken || queue.postponed.is_empty() && queue.active.queue.unpublished_count() == 0;
        let overlaid = queue.overlaid.as_ref();
        let (is_ring_idle, is_overlay_idle) = if is_broken {
            // Nobody repeats the requests of a broken queue.
            let is_idle = overlaid.is_none_or(Overlaid::is_idle);
            (queue.ring.is_idle(), is_idle)
        } else {
            let can_withdraw = overlaid.is_none_or(Overlaid::can_withdraw);
            (queue.ring.can_rest(), can_withdraw)
        };
        let fetching = queue.fetching.as_ref();
        let is_fetching = fetching.is_some_and(|fetching| !fetching.is_idle());
        is_ring_idle && is_settled && is_overlay_idle && queue.flushes.is_idle() && !is_fetching
    }

    fn finish(self) -> Vec<ActiveQueue> {
        let mut queue = self.queue;
        queue.withdraw_durable_requests();
        self.storage.spare_queues.put_back(queue.ring.into_spare());
        if let (Some(file), Some(overlaid)) = (self.storage.disk.overlay(), queue.overlaid) {
            overlaid.put_back(file);
        }
        vec![queue.active]
    }
}
