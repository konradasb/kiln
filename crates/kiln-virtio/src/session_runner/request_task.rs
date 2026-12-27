//! The task of a device that answers each request on its own.

use std::fmt::{self, Debug, Formatter};
use std::io;
use std::sync::Arc;

use kiln_event_loop::{Progress, Source, Sources, Task, Token, Wakeup};
use kiln_memory::GuestMemory;
use vmm_sys_util::eventfd::EventFd;

use crate::{ActiveQueue, Chain, DeviceKind, DriverSignal, QueueError, Session};

/// Answers the requests in all queues of a session. See
/// [`SessionRunner::start_answering`](super::SessionRunner::start_answering).
pub(super) struct RequestTask<A> {
    /// The device type, for the log.
    kind: DeviceKind,
    /// The queues that the driver enabled.
    queues: Vec<ActiveQueue>,
    /// The number of requests of each queue that are answered before other tasks run.
    batch: usize,
    /// Answers a request, and returns the number of bytes that it wrote to the chain.
    answer: A,
    /// The notification events of the queues. Dropping a [`Source`] removes its event from the
    /// worker.
    _notifications: Vec<Source<Arc<EventFd>>>,
    /// Reports a protocol violation to the driver.
    signal: Arc<DriverSignal>,
    /// Whether the driver has violated the protocol. Its requests are then ignored until it resets
    /// the device.
    is_broken: bool,
}

impl<A> RequestTask<A>
where
    A: FnMut(&GuestMemory, &Chain) -> Result<u32, QueueError>,
{
    /// Returns a task for the queues of this session.
    pub(super) fn new(
        kind: DeviceKind,
        session: Session,
        batch: usize,
        answer: A,
        sources: &Sources,
    ) -> io::Result<Self> {
        let queues = session.queues.iter();
        let notifications =
            queues.map(|active| sources.add(Arc::clone(&active.notifications), Token(0)));
        Ok(Self {
            kind,
            _notifications: notifications.collect::<Result<_, _>>()?,
            queues: session.queues,
            batch,
            answer,
            signal: session.signal,
            is_broken: false,
        })
    }

    /// Answers a batch of requests from each queue. Returns whether more may be waiting.
    fn serve(&mut self) -> Result<bool, QueueError> {
        let mut has_more = false;
        for queue in &mut self.queues {
            has_more |= queue.serve(self.batch, &mut self.answer)?;
        }
        Ok(has_more)
    }
}

impl<A> Task for RequestTask<A>
where
    A: FnMut(&GuestMemory, &Chain) -> Result<u32, QueueError> + Send + 'static,
{
    type Output = Vec<ActiveQueue>;

    fn run(&mut self, _wakeup: Wakeup) -> Progress {
        if self.is_broken {
            return Progress::Waiting;
        }
        self.serve().map_or_else(
            |error| {
                let kind = self.kind;
                log::warn!("the {kind} driver of the guest violated the protocol: {error}");
                self.is_broken = true;
                self.signal.report_broken();
                Progress::Waiting
            },
            Progress::with,
        )
    }

    fn finish(self) -> Vec<ActiveQueue> {
        self.queues
    }
}

impl<A> Debug for RequestTask<A> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RequestTask")
            .field("kind", &self.kind)
            .field("queues", &self.queues)
            .field("is_broken", &self.is_broken)
            .finish_non_exhaustive()
    }
}
