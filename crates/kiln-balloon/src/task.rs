//! The task that serves the queues of the device.

use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::sync::Arc;

use kiln_event_loop::{Progress, Source, Sources, Task, Token, Wakeup};
use kiln_memory::{GuestMemory, RamRange};
use kiln_virtio::{ActiveQueue, Chain, DriverSignal, QueueError, Session};
use vmm_sys_util::eventfd::EventFd;

use crate::hinting::HintingRuns;
use crate::statistics::{Exchange, StatisticsRequests};
use crate::{FEATURE_HINTING, FEATURE_REPORTING, FEATURE_STATISTICS, page_list};

/// The number of requests per queue before other tasks run. Each request can free much host memory.
const REQUESTS_AT_ONCE: usize = 2;

/// The same limit for hints, which cost the host little time.
const HINTS_AT_ONCE: usize = 64;

/// The token of a queue notification.
const QUEUES: Token = Token(0);

/// The token of a request for statistics.
const STATISTICS_EVENT: Token = Token(1);

/// The purpose of a queue.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Purpose {
    /// Inflate: the guest gives pages to the balloon.
    Inflate,
    /// Deflate: the guest takes pages back.
    Deflate,
    /// Memory statistics.
    Statistics,
    /// Free page hinting.
    Hinting,
    /// Free page reporting.
    Reporting,
}

/// Returns the purposes of the queues in the order of their indices. Queues of features that the
/// driver has not accepted have no index.
fn purposes(features: u64) -> impl Iterator<Item = Purpose> {
    let optional = [
        (FEATURE_STATISTICS, Purpose::Statistics),
        (FEATURE_HINTING, Purpose::Hinting),
        (FEATURE_REPORTING, Purpose::Reporting),
    ];
    let accepted = optional
        .into_iter()
        .filter(move |(feature, _)| features & feature != 0);
    [Purpose::Inflate, Purpose::Deflate]
        .into_iter()
        .chain(accepted.map(|(_, purpose)| purpose))
}

/// The task for the queues of an active driver.
#[derive(Debug)]
pub(crate) struct BalloonTask {
    /// The enabled queues, with their purposes. A queue without an accepted feature has no purpose.
    queues: Vec<(Option<Purpose>, ActiveQueue)>,
    /// The exchange of the statistics buffer.
    exchange: Exchange,
    /// The requests for statistics.
    statistics: Arc<StatisticsRequests>,
    /// The hinting runs.
    hinting: Arc<HintingRuns>,
    /// The events of the queues, which stay registered as long as they exist.
    _notifications: Vec<Source<Arc<EventFd>>>,
    /// The event for statistics requests, which stays registered as long as it exists.
    _statistics_event: Source<StatisticsEvent>,
    /// The signal to the driver after a protocol violation.
    signal: Arc<DriverSignal>,
    /// Whether the driver has violated the protocol. It is not served again until it resets the
    /// device.
    is_broken: bool,
}

/// The event for statistics requests.
#[derive(Debug)]
struct StatisticsEvent(Arc<StatisticsRequests>);

impl AsRawFd for StatisticsEvent {
    fn as_raw_fd(&self) -> RawFd {
        self.0.event().as_raw_fd()
    }
}

impl BalloonTask {
    /// Returns a task that serves the queues of this session.
    pub(crate) fn new(
        session: Session,
        statistics: Arc<StatisticsRequests>,
        hinting: Arc<HintingRuns>,
        sources: &Sources,
    ) -> io::Result<Self> {
        let notifications = session
            .queues
            .iter()
            .map(|active| sources.add(Arc::clone(&active.notifications), QUEUES));
        let notifications = notifications.collect::<Result<_, _>>()?;
        let purposes: Vec<_> = purposes(session.features).collect();
        let with_purpose = |active: ActiveQueue| (purposes.get(active.index).copied(), active);
        Ok(Self {
            queues: session.queues.into_iter().map(with_purpose).collect(),
            exchange: Exchange::default(),
            _notifications: notifications,
            _statistics_event: sources
                .add(StatisticsEvent(Arc::clone(&statistics)), STATISTICS_EVENT)?,
            statistics,
            hinting,
            signal: session.signal,
            is_broken: false,
        })
    }

    /// Serves requests, and returns whether more may be available.
    fn serve(&mut self) -> Result<bool, QueueError> {
        let mut has_more = false;
        for (purpose, queue) in &mut self.queues {
            has_more |= match purpose {
                Some(Purpose::Inflate) => queue.serve(REQUESTS_AT_ONCE, inflate)?,
                Some(Purpose::Deflate) => queue.serve(REQUESTS_AT_ONCE, |_, _| Ok(0))?,
                Some(Purpose::Hinting) => queue.serve(HINTS_AT_ONCE, |memory, chain| {
                    self.hinting.receive(memory, chain)
                })?,
                Some(Purpose::Reporting) => queue.serve(REQUESTS_AT_ONCE, take_reported)?,
                Some(Purpose::Statistics) => self.exchange.advance(queue, &self.statistics)?,
                None => false,
            };
        }
        Ok(has_more)
    }
}

impl Task for BalloonTask {
    type Output = Vec<ActiveQueue>;

    fn run(&mut self, wakeup: Wakeup) -> Progress {
        // A request can precede the first run of the task without a wakeup. The read fails if there
        // is none.
        if wakeup != Wakeup::Ready(QUEUES) && self.statistics.event().read().is_ok() {
            self.exchange.request();
        }
        if self.is_broken {
            return Progress::Waiting;
        }
        match self.serve() {
            Ok(has_more) => Progress::with(has_more),
            Err(error) => {
                log::warn!("the balloon driver violated the virtio protocol: {error}");
                self.is_broken = true;
                self.signal.report_broken();
                Progress::Waiting
            }
        }
    }

    fn finish(self) -> Vec<ActiveQueue> {
        let mut exchange = Some(self.exchange);
        let queues = self.queues.into_iter().map(|(purpose, mut active)| {
            if purpose == Some(Purpose::Statistics)
                && let Some(exchange) = exchange.take()
            {
                exchange.end(&mut active.queue);
            }
            active
        });
        queues.collect()
    }
}

/// Discards the pages that the guest has given to the balloon.
fn inflate(memory: &GuestMemory, chain: &Chain) -> Result<u32, QueueError> {
    for pages in page_list::read(memory, chain)? {
        memory.forget(pages)?;
    }
    Ok(0)
}

/// Discards the reported memory, which is the buffers of the request.
fn take_reported(memory: &GuestMemory, chain: &Chain) -> Result<u32, QueueError> {
    for buffer in chain.writable().parts() {
        memory.forget(RamRange {
            start: buffer.address,
            size: buffer.size,
        })?;
    }
    Ok(0)
}
