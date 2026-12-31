//! The task that makes the writes of the guest durable.
//!
//! One sync of the host covers all writes that precede it. The task therefore first takes all
//! waiting requests, and then serves them with a single sync.

use std::io;
use std::sync::Arc;

use kiln_event::Event;
use kiln_event_loop::{Progress, Source, Sources, Task, Token, Wakeup};
use kiln_image::Image;
use kiln_rate_limit::RateLimits;
use kiln_units::ByteSize;
use kiln_virtio::{ActiveQueue, Chain, DriverSignal, QueueError, Session};

use crate::QUEUE_SIZE;
use crate::activity::PmemCounters;
use crate::request::{Answer, Request};

/// Serves the queue of a session.
#[derive(Debug)]
pub(crate) struct FlushTask {
    /// The queue, unless the driver has not enabled it.
    queues: Vec<ActiveQueue>,
    /// The file.
    image: Arc<Image>,
    /// Limits the number of syncs.
    limits: RateLimits,
    /// Counts the syncs.
    counters: Arc<PmemCounters>,
    /// The notification event of the queue. Dropping a [`Source`] removes its event from the
    /// worker.
    _notifications: Vec<Source<Arc<Event>>>,
    /// Reports a protocol violation to the driver.
    signal: Arc<DriverSignal>,
    /// Whether the driver has violated the protocol. Its requests are then ignored until it resets
    /// the device.
    is_broken: bool,
}

impl FlushTask {
    /// Returns a task for the queue of this session.
    pub(crate) fn new(
        session: Session,
        image: Arc<Image>,
        limits: RateLimits,
        counters: Arc<PmemCounters>,
        sources: &Sources,
    ) -> io::Result<Self> {
        let queues = session.queues.iter();
        let notifications =
            queues.map(|active| sources.add_event(Arc::clone(&active.notifications), Token(0)));
        Ok(Self {
            _notifications: notifications.collect::<Result<_, _>>()?,
            queues: session.queues,
            image,
            limits,
            counters,
            signal: session.signal,
            is_broken: false,
        })
    }

    /// Serves all waiting requests of the queue, unless the rate limit requires a pause.
    fn serve(&mut self) -> Result<Progress, QueueError> {
        let mut progress = Progress::Waiting;
        for active in &mut self.queues {
            if let Some(time) = self.limits.paused_until() {
                return Ok(Progress::Paused(time));
            }
            let (requests, has_more) = take_requests(active)?;
            progress = progress.and(Progress::with(has_more));
            if requests.is_empty() {
                continue;
            }
            let is_flush = |(_, request): &(Chain, Request)| *request == Request::Flush;
            let flushed = if requests.iter().any(is_flush) {
                self.limits.spend(ByteSize::ZERO);
                flush(&self.image, &self.counters)
            } else {
                Answer::Done
            };
            for (chain, request) in requests {
                let answer = match request {
                    Request::Flush => flushed,
                    Request::Unknown => Answer::Failed,
                };
                let written = answer.write(active.queue.memory(), &chain)?;
                active.queue.complete(chain, written)?;
            }
            active.publish()?;
        }
        Ok(progress)
    }
}

/// Takes the waiting requests from the queue. Returns also whether more may be waiting.
fn take_requests(active: &mut ActiveQueue) -> Result<(Vec<(Chain, Request)>, bool), QueueError> {
    let mut requests = Vec::new();
    // A driver cannot have more requests in flight, but could add new ones forever.
    for _ in 0..QUEUE_SIZE {
        let Some(chain) = active.queue.pop()? else {
            return Ok((requests, active.queue.resume_notifications()?));
        };
        let request = Request::read(active.queue.memory(), &chain)?;
        requests.push((chain, request));
    }
    Ok((requests, true))
}

/// Makes all writes of the guest durable. The pages of a read-only image have none.
fn flush(image: &Image, counters: &PmemCounters) -> Answer {
    if image.synced_file().is_none() {
        return Answer::Done;
    }
    let flushed = kiln_file_sync::sync_data(image.file());
    match flushed.and_then(|()| image.check_flush()) {
        Ok(()) => {
            counters.syncs.increment();
            Answer::Done
        }
        Err(error) => {
            counters.failures.increment();
            log::warn!("a flush of a pmem device failed: {error}");
            Answer::Failed
        }
    }
}

impl Task for FlushTask {
    type Output = Vec<ActiveQueue>;

    fn run(&mut self, _wakeup: Wakeup) -> Progress {
        if self.is_broken {
            return Progress::Waiting;
        }
        self.serve().unwrap_or_else(|error| {
            log::warn!("the virtio-pmem driver of the guest violated the protocol: {error}");
            self.is_broken = true;
            self.signal.report_broken();
            Progress::Waiting
        })
    }

    fn finish(self) -> Vec<ActiveQueue> {
        self.queues
    }
}
