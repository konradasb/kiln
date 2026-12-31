//! The worker task that serves a queue pair of a network device.

use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use kiln_event::Event;
use kiln_event_loop::{Progress, Source, Sources, Task, Token, Wakeup};
use kiln_memory::MemoryState;
use kiln_metadata::MetadataService;
use kiln_packet_filter::PacketFilter;
use kiln_vhost::{PairPositions, StartError};
use kiln_virtio::network_queues::{CommandQueue, QueueRole, QueueRoles};
use kiln_virtio::{ActiveQueue, AdaptivePolling, DriverSignal, QueueError, Session};

use crate::activity::NetworkCounters;
use crate::announcement::Announcer;
use crate::kernel_service::KernelService;
use crate::link::{Link, LinkQueue};
use crate::offered_lease::OfferedLease;
use crate::queue_pairs::QueuePairs;
use crate::receiver::{FrameLayout, Receiver};
use crate::transmitter::Transmitter;
use crate::{FEATURE_MERGEABLE_BUFFERS, NetworkLimits};

/// The driver has added receive buffers.
const ROOM: Token = Token(0);

/// The driver has added frames to send.
const OUTGOING: Token = Token(1);

/// The link has frames for the guest, or accepts frames again.
const LINK: Token = Token(2);

/// The driver has added commands.
const COMMANDS: Token = Token(3);

/// The kernel has found a protocol violation of the driver.
const KERNEL_ERROR: Token = Token(4);

/// The interval at which the task checks whether the memory of a restored guest is complete. Only
/// then can the kernel serve the pair.
const MEMORY_CHECK_INTERVAL: Duration = Duration::from_millis(100);

/// The parts of a device that the task of a queue pair uses.
pub(crate) struct PairParts {
    /// The roles of the queues.
    pub(crate) roles: QueueRoles,
    /// The queue pairs of the device.
    pub(crate) pairs: Arc<QueuePairs>,
    /// The queue of the link for this pair.
    pub(crate) link: LinkQueue,
    /// Announces the MAC address, if this pair does so for the device.
    pub(crate) announcer: Option<Announcer>,
    /// The rate limits of both directions, which all pairs share.
    pub(crate) limits: NetworkLimits,
    /// The egress filter, if there is one.
    pub(crate) filter: Option<Arc<PacketFilter>>,
    /// The metadata service, if it is enabled. The service consumes the frames that are addressed
    /// to it.
    pub(crate) metadata: Option<Arc<Mutex<MetadataService>>>,
    /// The configuration that the guest can request by DHCP.
    pub(crate) lease: Option<OfferedLease>,
    /// The traffic counters of this pair.
    pub(crate) counters: Arc<NetworkCounters>,
    /// The kernel service for this pair, if it is enabled.
    pub(crate) kernel: Option<Arc<KernelService>>,
}

/// The sources of frames. They are registered only while the task serves the pair, because each
/// event would wake it up. Dropping a [`Source`] removes it from the worker.
struct FrameSources {
    /// The queue of the link.
    _link: Source<LinkQueue>,
    /// The notification events of the receive queue and the transmit queue.
    _notifications: Vec<Source<Arc<Event>>>,
}

/// Transfers frames between a driver and a queue of a link, or lets the kernel do so.
pub(crate) struct NetworkTask {
    /// The host side of the device.
    link: LinkQueue,
    /// Announces the MAC address, if this task does so for the device.
    announcer: Option<Announcer>,
    /// Serves the receive queue, if the driver enabled it.
    receiver: Option<Receiver>,
    /// Serves the transmit queue, if the driver enabled it.
    transmitter: Option<Transmitter>,
    /// Executes the commands of the driver, if this task serves the control queue.
    commands: Option<CommandQueue>,
    /// The queues without a role, which the task only returns.
    unused: Vec<ActiveQueue>,
    /// The rate limits of both directions.
    limits: NetworkLimits,
    /// The egress filter, if there is one.
    filter: Option<Arc<PacketFilter>>,
    /// The metadata service, if it is enabled.
    metadata: Option<Arc<Mutex<MetadataService>>>,
    /// The progress of the last pass over the receive queue. A wakeup can serve only one queue, and
    /// a pause of the other one must not be forgotten.
    received: Progress,
    /// The progress of the last pass over the transmit queue, kept for the same reason.
    sent: Progress,
    /// Whether the task polls after a frame of either direction. The next frame of a request and
    /// its response is usually in the other direction.
    polling: AdaptivePolling,
    /// The progress of the last pass over the control queue, kept for the same reason.
    commanded: Progress,
    /// Registers the sources of the task.
    sources: Sources,
    /// The sources of frames. `None` while the kernel serves the pair.
    frame_sources: Option<FrameSources>,
    /// The other sources: the control queue, and the errors of the kernel.
    other_sources: Vec<Source<Arc<Event>>>,
    /// The kernel service, if it is enabled and usable.
    kernel: Option<Arc<KernelService>>,
    /// The queue pairs of the device.
    pairs: Arc<QueuePairs>,
    /// The features that the driver accepted.
    features: u64,
    /// Reports a protocol violation to the driver.
    signal: Arc<DriverSignal>,
    /// Whether the driver has violated the protocol. The task then transfers no frames until the
    /// driver resets the device.
    is_broken: bool,
}

impl NetworkTask {
    /// Returns a task that serves the queues of this session, which are those of one pair, and
    /// possibly the control queue.
    pub(crate) fn new(session: Session, parts: PairParts, sources: &Sources) -> io::Result<Self> {
        let link = parts.link;
        link.link().accept_features(session.features)?;
        let layout = if session.features & FEATURE_MERGEABLE_BUFFERS == 0 {
            FrameLayout::OneChain
        } else {
            FrameLayout::ManyChains
        };
        let mut other_sources = Vec::new();
        if let Some(kernel) = &parts.kernel {
            kernel.release()?;
            other_sources.push(sources.add_event(Arc::clone(kernel.errors()), KERNEL_ERROR)?);
        }
        let mut task = Self {
            link,
            announcer: parts.announcer,
            receiver: None,
            transmitter: None,
            commands: None,
            unused: Vec::new(),
            limits: parts.limits,
            filter: parts.filter,
            metadata: parts.metadata,
            received: Progress::Waiting,
            sent: Progress::Waiting,
            polling: AdaptivePolling::new(Instant::now()),
            commanded: Progress::Waiting,
            sources: sources.clone(),
            frame_sources: None,
            other_sources,
            kernel: parts.kernel,
            pairs: parts.pairs,
            features: session.features,
            signal: session.signal,
            is_broken: false,
        };
        for active in session.queues {
            let role = parts.roles.role_of(active.index);
            let (filter, counters) = (task.filter.clone(), Arc::clone(&parts.counters));
            match role {
                QueueRole::Receive => {
                    task.receiver = Some(Receiver::new(active, layout, filter, counters));
                }
                QueueRole::Transmit => {
                    task.transmitter =
                        Some(Transmitter::new(active, filter, parts.lease, counters));
                }
                QueueRole::Control => {
                    let notifications = Arc::clone(&active.notifications);
                    task.other_sources
                        .push(sources.add_event(notifications, COMMANDS)?);
                    task.commands = Some(CommandQueue::new(active));
                }
                QueueRole::Unused => task.unused.push(active),
            }
        }
        task.frame_sources = Some(task.add_frame_sources()?);
        Ok(task)
    }

    /// Registers the sources of frames.
    fn add_frame_sources(&self) -> io::Result<FrameSources> {
        let link = self.link.clone();
        let receive = self.receiver.as_ref().map(Receiver::active);
        let transmit = self.transmitter.as_ref().map(Transmitter::active);
        let queues = [(receive, ROOM), (transmit, OUTGOING)].into_iter();
        let notifications = queues.filter_map(|(active, token)| {
            let notifications = Arc::clone(&active?.notifications);
            Some(self.sources.add_event(notifications, token))
        });
        Ok(FrameSources {
            // A tap device is always writable, because it drops the frames that it has no room for.
            _link: match link.link() {
                Link::Tap(_) => self.sources.add(link, LINK)?,
                Link::Stream(_) => self.sources.add_duplex(link, LINK)?,
            },
            _notifications: notifications.collect::<Result<_, _>>()?,
        })
    }

    /// Passes the pair to the kernel, if the kernel can serve it now. Otherwise, returns when the
    /// task must continue, if no event announces it.
    fn pass_to_kernel(&mut self) -> Progress {
        let (Some(kernel), Some(receiver), Some(transmitter)) =
            (&self.kernel, &mut self.receiver, &self.transmitter)
        else {
            return Progress::Waiting;
        };
        // The tap device rejects requests for a queue that does not take part.
        if !kernel.is_permitted() || !self.pairs.is_selected(self.link.index()) {
            return Progress::Waiting;
        }
        let transmit = transmitter.active();
        match transmit.queue.memory().state() {
            MemoryState::Resident => {}
            // The files of mapped memory can become unreadable at any time.
            MemoryState::Mapped => return Progress::Waiting,
            MemoryState::Restoring { .. } => {
                let time = Instant::now().checked_add(MEMORY_CHECK_INTERVAL);
                return time.map_or(Progress::Waiting, Progress::Paused);
            }
        }
        let Some(receive) = receiver.rest() else {
            return Progress::Waiting;
        };
        let started = kernel.start(self.features, receive, transmit, &self.link);
        match started {
            Ok(true) => self.frame_sources = None,
            Ok(false) => {}
            Err(StartError::Refused(error)) => {
                log::warn!("vhost-net cannot serve a network, so Kiln serves it: {error}");
                self.kernel = None;
            }
            Err(StartError::Returned { source, positions }) => {
                log::warn!("vhost-net cannot serve a network, so Kiln serves it: {source}");
                self.kernel = None;
                self.continue_at(positions);
                // The kernel may have handled notifications of either queue, so the next pass must
                // serve both.
                return Progress::More;
            }
            // The kernel and Kiln must not serve the same queues.
            Err(error) => {
                log::error!("vhost-net cannot serve a network: {error}");
                self.frame_sources = None;
                self.break_off();
            }
        }
        Progress::Waiting
    }

    /// Takes the queues back if the kernel has stopped. Returns whether it has.
    fn take_back(&mut self) -> io::Result<bool> {
        let kernel = self.kernel.as_ref();
        let Some(positions) = kernel.and_then(|kernel| kernel.take_back()) else {
            return Ok(false);
        };
        self.continue_at(positions?);
        Ok(true)
    }

    /// Continues both queues at the positions that the kernel has reached.
    fn continue_at(&mut self, positions: PairPositions) {
        if let (Some(receiver), Some(transmitter)) = (&mut self.receiver, &mut self.transmitter) {
            receiver.continue_at(positions.receive);
            transmitter.continue_at(positions.transmit);
        }
    }

    /// Continues to serve the pair after the kernel. Returns whether the kernel had stopped.
    fn replace_kernel(&mut self) -> io::Result<bool> {
        let has_stopped = self.take_back()?;
        if has_stopped {
            self.frame_sources = Some(self.add_frame_sources()?);
        }
        Ok(has_stopped)
    }

    /// Stops all work until the driver resets the device.
    fn break_off(&mut self) {
        self.is_broken = true;
        if let Some(kernel) = &self.kernel {
            kernel.stop();
        }
        self.signal.report_broken();
    }

    /// Executes commands and transfers a bounded number of frames.
    fn serve(&mut self, wakeup: Wakeup) -> Result<Progress, QueueError> {
        if matches!(wakeup, Wakeup::Ready(COMMANDS) | Wakeup::Continue)
            && let Some(commands) = &mut self.commands
        {
            let pairs = &self.pairs;
            let has_more = commands.serve(|count| match pairs.select(count) {
                Ok(()) => true,
                Err(error) => {
                    log::warn!("cannot select the queue pairs of a network: {error}");
                    false
                }
            });
            self.commanded = Progress::with(has_more?);
        }
        if matches!(wakeup, Wakeup::Ready(COMMANDS | KERNEL_ERROR)) || self.frame_sources.is_none()
        {
            return Ok(self.commanded.and(self.received).and(self.sent));
        }
        let next_attempt = self.pass_to_kernel();
        if self.frame_sources.is_none() {
            (self.received, self.sent) = (Progress::Waiting, Progress::Waiting);
            return Ok(self.commanded);
        }
        self.transfer(wakeup)?;
        let transferred = self.received.and(self.sent);
        Ok(self.commanded.and(transferred).and(next_attempt))
    }

    /// Transfers a bounded number of frames.
    fn transfer(&mut self, wakeup: Wakeup) -> Result<(), QueueError> {
        let service = self.metadata.as_deref();
        let mut link = self.link.access();
        let may_send = match wakeup {
            Wakeup::Ready(LINK) => link.is_stream(),
            wakeup => wakeup != Wakeup::Ready(ROOM),
        };
        if may_send && let Some(transmitter) = &mut self.transmitter {
            self.sent =
                transmitter.serve(&mut link, &self.limits.send, service, &mut self.polling)?;
        }
        let answer = self.transmitter.as_mut().and_then(Transmitter::take_answer);
        if let (Some(answer), Some(receiver)) = (answer, &mut self.receiver) {
            receiver.deliver_next(answer);
        }
        // The guest may just have sent a request to the metadata service or for a DHCP lease, or a
        // question that the filter refuses. The reply is delivered in the same pass.
        let filter = self.filter.as_ref();
        let is_busy = |service: &Mutex<MetadataService>| {
            let service = service.lock();
            service.unwrap_or_else(PoisonError::into_inner).is_busy()
        };
        let is_answered = service.is_some_and(is_busy)
            || filter.is_some_and(|filter| filter.has_denial())
            || self.receiver.as_ref().is_some_and(Receiver::has_answer);
        if (wakeup != Wakeup::Ready(OUTGOING) || is_answered)
            && let Some(receiver) = &mut self.receiver
        {
            self.received =
                receiver.serve(&mut link, &self.limits.receive, service, &mut self.polling)?;
        }
        Ok(())
    }

    /// Serves the driver, or lets the kernel do so.
    fn serve_driver(&mut self, wakeup: Wakeup) -> Progress {
        if self.is_broken {
            return Progress::Waiting;
        }
        let mut wakeup = wakeup;
        if self.frame_sources.is_none() {
            match self.replace_kernel() {
                Ok(true) => wakeup = Wakeup::Continue,
                Ok(false) => {}
                Err(error) => {
                    log::error!("cannot take a network back from vhost-net: {error}");
                    self.break_off();
                    return Progress::Waiting;
                }
            }
        }
        let kernel = self.kernel.as_ref();
        if wakeup == Wakeup::Ready(KERNEL_ERROR) && kernel.is_some_and(|kernel| kernel.has_failed())
        {
            log::warn!("the driver of a network violated the virtio protocol");
            self.break_off();
            return Progress::Waiting;
        }
        self.serve(wakeup).unwrap_or_else(|error| {
            log::warn!("the driver of a network violated the virtio protocol: {error}");
            self.break_off();
            Progress::Waiting
        })
    }
}

impl Task for NetworkTask {
    type Output = Vec<ActiveQueue>;

    fn run(&mut self, wakeup: Wakeup) -> Progress {
        let announced = self.announcer.as_mut().map(Announcer::serve);
        let progress = self.serve_driver(wakeup);
        announced.map_or(progress, |announced| progress.and(announced))
    }

    fn finish(mut self) -> Vec<ActiveQueue> {
        if let Some(kernel) = &self.kernel {
            kernel.stop();
        }
        if let Err(error) = self.take_back() {
            log::error!("cannot take a network back from vhost-net: {error}");
            self.signal.report_broken();
        }
        let receive_queue = self.receiver.map(Receiver::into_queue);
        let transmit_queue = self.transmitter.map(Transmitter::into_queue);
        let commands = self.commands.map(CommandQueue::into_queue);
        let queues = receive_queue.into_iter().chain(transmit_queue);
        queues.chain(commands).chain(self.unused).collect()
    }
}
