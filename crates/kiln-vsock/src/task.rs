//! The task that serves the queues of the device.

use std::io;
use std::os::unix::net::UnixListener;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use kiln_event::Event;
use kiln_event_loop::{Progress, Source, Sources, Task, Token, Wakeup};
use kiln_memory::IoBuffers;
use kiln_virtio::{ActiveQueue, DriverSignal, QueueError, Session, SessionOrigin};

use crate::VsockSettings;
use crate::activity::VsockCounters;
use crate::arrivals::Arrivals;
use crate::connections::Connections;

/// The maximum number of packets per direction and of accepted host programs in one turn. Other
/// tasks can run between the turns.
const PACKETS_AT_ONCE: usize = 64;

/// The delay before another attempt to accept host programs, if the host lacks resources for a
/// connection.
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);

/// The event token of the listening socket. The lower tokens are the indices of the queues.
const LISTENER: Token = Token(3);

/// The event token of the [`Arrivals`].
const ARRIVALS: Token = Token(4);

/// The event that ends all connections of the guest. Its CID may have changed.
const TRANSPORT_RESET: u32 = 0;

/// The size of an event.
const EVENT_SIZE: u32 = 4;

/// The state of the device that is independent of a session.
#[derive(Debug)]
pub(crate) struct HostSide {
    /// The settings.
    pub(crate) settings: VsockSettings,
    /// The listening socket for host programs.
    pub(crate) listener: Arc<UnixListener>,
    /// The host programs whose connections another thread has accepted.
    pub(crate) arrivals: Arrivals,
    /// The connections during a pause of the VM.
    pub(crate) connections: Mutex<Option<Connections>>,
    /// The counters of the device.
    pub(crate) counters: Arc<VsockCounters>,
}

impl HostSide {
    /// Takes the connections from before a pause, if there are any.
    pub(crate) fn take_connections(&self) -> Option<Connections> {
        self.kept_connections().take()
    }

    /// Locks the kept connections. The lock cannot be poisoned with an inconsistent value, because
    /// no thread panics during a change.
    fn kept_connections(&self) -> MutexGuard<'_, Option<Connections>> {
        self.connections
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// The state of the reset event after a restore.
///
/// The driver processes the event asynchronously, and then ends all its connections, including new
/// ones. Host programs are therefore accepted, and packets of the guest processed, only after the
/// driver has processed the event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TransportReset {
    /// The event was not sent yet.
    Owed,
    /// The event was sent. The driver has processed it when it provides a buffer for another event
    /// at this position in the queue.
    Announced(u16),
    /// The driver has processed the event, or no event is necessary.
    Handled,
}

/// Returns the connections for a session of this origin, with their event sources. After an error,
/// the connections of the previous session are available to the next one.
fn attached_connections(
    host_side: &HostSide,
    origin: SessionOrigin,
    sources: &Sources,
) -> io::Result<(Connections, TransportReset)> {
    let counters = Arc::clone(&host_side.counters);
    let (mut connections, reset) = match host_side.take_connections() {
        Some(connections) => (connections, TransportReset::Handled),
        None if origin == SessionOrigin::Resumed => {
            return Ok((Connections::after_restore(counters), TransportReset::Owed));
        }
        None => (Connections::new(counters), TransportReset::Handled),
    };
    if let Err(error) = connections.attach(sources) {
        connections.detach();
        *host_side.kept_connections() = Some(connections);
        return Err(error);
    }
    Ok((connections, reset))
}

/// Transfers packets between the driver and the host sockets.
pub(crate) struct VsockTask {
    /// The state that is independent of the session.
    host_side: Arc<HostSide>,
    /// The queue of packets to the guest, if the driver enabled it.
    receive: Option<ActiveQueue>,
    /// The queue of packets from the guest, if the driver enabled it.
    transmit: Option<ActiveQueue>,
    /// The queue of events, if the driver enabled it.
    events: Option<ActiveQueue>,
    /// The connections.
    connections: Connections,
    /// The event sources of the worker, to which new connections are added.
    sources: Sources,
    /// The listening socket for host programs.
    listener: Source<Arc<UnixListener>>,
    /// The event sources of the queues and the arrivals, which remain registered until they are
    /// dropped.
    _notifications: Vec<Source<Arc<Event>>>,
    /// A reusable buffer list for system calls.
    list: IoBuffers,
    /// Whether connections of host programs may be pending.
    has_pending_programs: bool,
    /// The time of the next attempt to accept host programs, if the last one has failed. The
    /// listening socket causes no further event for the programs that already wait.
    next_attempt: Option<Instant>,
    /// The state of the reset event.
    reset: TransportReset,
    /// Whether the task has run. The first run checks all connections.
    has_run: bool,
    /// Reports a protocol violation to the driver.
    signal: Arc<DriverSignal>,
    /// Whether the driver violated the protocol. The task then does nothing until the driver resets
    /// the device.
    is_broken: bool,
}

impl VsockTask {
    /// Creates the task for a session.
    pub(crate) fn new(
        session: Session,
        host_side: Arc<HostSide>,
        sources: &Sources,
    ) -> io::Result<Self> {
        let Some(memory) = session.queues.first().map(|active| active.queue.memory()) else {
            return Err(io::Error::other("the driver enabled no queue"));
        };
        let list = IoBuffers::new(memory.clone());
        // The queues, by index.
        let mut queues = [None, None, None];
        let arrivals = sources.add_event(Arc::clone(&host_side.arrivals.event), ARRIVALS)?;
        let mut notifications = vec![arrivals];
        for active in session.queues {
            let token = Token(u16::try_from(active.index).unwrap_or(u16::MAX));
            notifications.push(sources.add_event(Arc::clone(&active.notifications), token)?);
            if let Some(queue) = queues.get_mut(active.index) {
                *queue = Some(active);
            }
        }
        let listener = sources.add(Arc::clone(&host_side.listener), LISTENER)?;
        // This is the last step that can fail, because only `attached_connections` puts the
        // connections back.
        let (connections, reset) = attached_connections(&host_side, session.origin, sources)?;
        let [receive, transmit, events] = queues;
        Ok(Self {
            listener,
            host_side,
            receive,
            transmit,
            events,
            connections,
            sources: sources.clone(),
            _notifications: notifications,
            list,
            has_pending_programs: true,
            next_attempt: None,
            reset,
            has_run: false,
            signal: session.signal,
            is_broken: false,
        })
    }

    /// Performs one turn, and returns when the task must continue.
    fn serve(&mut self) -> Result<Progress, QueueError> {
        self.reset = self.advance_reset()?;
        let is_reset = self.reset == TransportReset::Handled;
        if is_reset {
            self.accept_host_programs();
        }
        let has_more_from_guest = is_reset && self.serve_transmit_queue()?;
        let was_congested = self.connections.is_congested();
        let has_more_to_guest = self.serve_receive_queue()?;
        // Packets of the guest were not processed because of queued resets, and can be processed
        // now.
        let is_relieved = was_congested && !self.connections.is_congested();
        let has_more = has_more_from_guest || has_more_to_guest || is_relieved;
        let programs = match self.next_attempt {
            _ if !self.has_pending_programs || !is_reset => Progress::Waiting,
            Some(time) => Progress::Paused(time),
            None => Progress::More,
        };
        Ok(Progress::with(has_more).and(programs))
    }

    /// Sends the reset event if the guest provides a buffer, or checks whether the driver has
    /// processed it. Returns the new state.
    fn advance_reset(&mut self) -> Result<TransportReset, QueueError> {
        let Some(active) = &mut self.events else {
            return Ok(TransportReset::Handled);
        };
        let mut reset = self.reset;
        if reset == TransportReset::Owed {
            let Some(chain) = active.queue.pop()? else {
                // A buffer that arrived in the meantime causes no notification.
                if active.queue.resume_notifications()? {
                    return self.advance_reset();
                }
                return Ok(TransportReset::Owed);
            };
            let memory = active.queue.memory();
            chain.writable().write(memory, &TRANSPORT_RESET)?;
            active.queue.complete(chain, EVENT_SIZE)?;
            reset = TransportReset::Announced(active.queue.end()?);
            active.publish()?;
        }
        if let TransportReset::Announced(next_buffer) = reset
            && active.queue.ask_for_chain(next_buffer)?
        {
            reset = TransportReset::Handled;
        }
        Ok(reset)
    }

    /// Accepts pending connections of host programs.
    fn accept_host_programs(&mut self) {
        if self.has_pending_programs {
            for stream in self.host_side.arrivals.take() {
                self.connections
                    .add_host_program(stream, &self.host_side.settings, &self.sources);
            }
        }
        if self.next_attempt.is_some_and(|time| Instant::now() < time) {
            return;
        }
        for _ in 0..PACKETS_AT_ONCE {
            if !self.has_pending_programs {
                return;
            }
            match self.listener.accept() {
                Ok((stream, _)) => {
                    self.next_attempt = None;
                    self.connections.add_host_program(
                        stream,
                        &self.host_side.settings,
                        &self.sources,
                    );
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    self.next_attempt = None;
                    self.has_pending_programs = false;
                }
                Err(error) => {
                    // Only the first failure of a series is logged.
                    if self.next_attempt.is_none() {
                        log::warn!("cannot accept a vsock connection of a host program: {error}");
                    }
                    self.next_attempt = Instant::now().checked_add(ACCEPT_PAUSE);
                    return;
                }
            }
        }
    }

    /// Processes packets from the guest. Returns whether more packets may be available.
    fn serve_transmit_queue(&mut self) -> Result<bool, QueueError> {
        let Some(active) = &mut self.transmit else {
            return Ok(false);
        };
        if self.connections.is_congested() {
            return Ok(false);
        }
        let settings = &self.host_side.settings;
        let (connections, list, sources) = (&mut self.connections, &mut self.list, &self.sources);
        active.serve(PACKETS_AT_ONCE, |memory, chain| {
            connections.take_packet(chain, memory, list, settings, sources)?;
            Ok(0)
        })
    }

    /// Sends packets to the guest. Returns whether more packets and buffers may be available.
    fn serve_receive_queue(&mut self) -> Result<bool, QueueError> {
        let Some(active) = &mut self.receive else {
            return Ok(false);
        };
        let guest_cid = self.host_side.settings.guest_cid.0;
        for _ in 0..PACKETS_AT_ONCE {
            if !self.connections.has_packets() {
                active.publish()?;
                return Ok(false);
            }
            let Some(chain) = active.queue.pop()? else {
                active.publish()?;
                return active.queue.resume_notifications();
            };
            let memory = active.queue.memory();
            let written =
                self.connections
                    .next_packet(&chain, memory, &mut self.list, guest_cid)?;
            match written {
                Some(written) => active.queue.complete(chain, written)?,
                None => active.queue.put_back(chain),
            }
        }
        active.publish()?;
        Ok(true)
    }
}

impl Task for VsockTask {
    type Output = Vec<ActiveQueue>;

    fn run(&mut self, wakeup: Wakeup) -> Progress {
        if self.is_broken {
            return Progress::Waiting;
        }
        if !self.has_run {
            self.has_run = true;
            self.connections.wake_all();
        }
        if let Wakeup::Ready(token) = wakeup {
            self.has_pending_programs |= token == LISTENER || token == ARRIVALS;
            self.connections.wake_by_token(token);
        }
        let progress = match self.serve() {
            Ok(progress) => progress,
            Err(error) => {
                log::warn!("the vsock driver of the guest violated the protocol: {error}");
                self.is_broken = true;
                let counters = Arc::clone(&self.host_side.counters);
                self.connections = Connections::new(counters);
                self.signal.report_broken();
                Progress::Waiting
            }
        };
        let counters = &self.host_side.counters;
        counters.connections.set(self.connections.count());
        progress
    }

    fn finish(mut self) -> Vec<ActiveQueue> {
        self.connections.detach();
        // If the driver has not processed the reset event yet, the next session sends it again. The
        // driver then ends all connections, including new ones.
        if self.reset == TransportReset::Handled {
            let connections = std::mem::take(&mut self.connections);
            *self.host_side.kept_connections() = Some(connections);
        } else {
            self.host_side.counters.connections.set(0);
        }
        [self.receive, self.transmit, self.events]
            .into_iter()
            .flatten()
            .collect()
    }
}
