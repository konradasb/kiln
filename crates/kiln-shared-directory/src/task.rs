//! The task that serves the queues of the device.

use std::io;
use std::sync::Arc;
use std::time::Instant;

use kiln_event::Event;
use kiln_event_loop::{Progress, Source, Sources, Task, Token, Wakeup};
use kiln_file_server::Connection;
use kiln_units::ByteSize;
use kiln_virtio::{
    ActiveQueue, AdaptivePolling, Coalescing, DriverSignal, Hold, QueueError, Session,
};

use crate::activity::ShareCounters;
use crate::exchange::{Exchange, Reply, Request, Transfer, WantedFile, fail};
use crate::open_files::{OpenFiles, Route};

/// The number of requests that are sent or handled before other tasks run.
const REQUESTS_AT_ONCE: usize = 32;

/// The minimum buffer size of a request that the task publishes immediately. The next transfer of
/// this size would take longer than an interrupt.
const LARGE: ByteSize = ByteSize::from_kib(64);

/// The token of a queue notification.
const NOTIFICATION: Token = Token(0);

/// The token of the socket, which has replies or room for requests.
const SOCKET: Token = Token(1);

/// The task that exchanges requests and replies between the driver and the file server.
#[derive(Debug)]
pub(crate) struct ShareTask {
    /// The enabled queues.
    queues: Vec<ActiveQueue>,
    /// The connection to the file server.
    connection: Source<SharedConnection>,
    /// Whether the task wakes up when the socket has room again.
    awaits_room: bool,
    /// The requests in flight.
    exchange: Exchange,
    /// The files whose content the device transfers itself.
    files: OpenFiles,
    /// Decides whether the task polls the queues.
    polling: AdaptivePolling,
    /// Decides whether the task holds completed requests, to save interrupts.
    coalescing: Coalescing,
    /// The counters of the device.
    counters: Arc<ShareCounters>,
    /// The requests that the task accepts.
    phase: Phase,
    /// The signal to the driver after a protocol violation.
    signal: Arc<DriverSignal>,
    /// The events of the queues, which stay registered as long as they exist.
    _notifications: Vec<Source<Arc<Event>>>,
}

/// A connection as an event source.
#[derive(Debug)]
struct SharedConnection(Arc<Connection>);

impl std::os::fd::AsRawFd for SharedConnection {
    fn as_raw_fd(&self) -> std::os::fd::RawFd {
        self.0.socket().as_raw_fd()
    }
}

/// The requests that a task accepts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    /// All requests.
    Serving,
    /// None, because the device is stopping.
    Stopping,
    /// None, because the driver violated the protocol. The file server still replies to the
    /// requests in flight, and the next driver must not receive these replies.
    Broken,
}

/// The reason for which the task stops handling requests for the moment.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Pause {
    /// The driver has no further request, or the device is stopping.
    NoRequest,
    /// The socket has no room.
    Blocked,
    /// Other tasks must run.
    Limit,
}

/// The result of an attempt to take a request from a queue.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Next {
    /// The device has handled a request.
    Completed,
    /// A request is being sent to the file server.
    Sending,
    /// No request is available.
    Nothing,
}

impl ShareTask {
    /// Returns a task that serves the queues of this session.
    pub(crate) fn new(
        session: Session,
        connection: Arc<Connection>,
        files: OpenFiles,
        counters: Arc<ShareCounters>,
        sources: &Sources,
    ) -> io::Result<Self> {
        let queues = session.queues.iter();
        let notifications =
            queues.map(|queue| sources.add_event(Arc::clone(&queue.notifications), NOTIFICATION));
        Ok(Self {
            _notifications: notifications.collect::<Result<_, _>>()?,
            queues: session.queues,
            connection: sources.add(SharedConnection(connection), SOCKET)?,
            awaits_room: false,
            exchange: Exchange::new(),
            files,
            polling: AdaptivePolling::new(Instant::now()),
            coalescing: Coalescing::default(),
            counters,
            phase: Phase::Serving,
            signal: session.signal,
        })
    }

    /// Handles requests, and decides when the task continues.
    fn serve(&mut self) -> Result<Progress, QueueError> {
        let pause = self.handle_requests()?;
        if self.phase != Phase::Serving || pause == Pause::Blocked {
            self.publish()?;
            let may_send = pause != Pause::Blocked && self.exchange.is_sending();
            return Ok(Progress::with(may_send));
        }
        let now = Instant::now();
        let hold = self.hold(now)?;
        if pause == Pause::Limit {
            return Ok(Progress::More);
        }
        match hold {
            Hold::Poll => return Ok(Progress::More),
            Hold::Sleep(end) => return Ok(Progress::Paused(end)),
            Hold::Publish => {}
        }
        // The file server needs the CPU more than a poll while it handles requests.
        if self.exchange.is_idle() && self.polling.continues(now) {
            return Ok(Progress::More);
        }
        let mut has_more = false;
        for queue in &mut self.queues {
            has_more |= queue.queue.resume_notifications()?;
        }
        Ok(Progress::with(has_more))
    }

    /// Handles or sends requests, and completes those with a reply, until neither is possible or
    /// other tasks must run.
    fn handle_requests(&mut self) -> Result<Pause, QueueError> {
        // The socket wakes up this task when further replies arrive.
        self.receive()?;
        for number in 0..REQUESTS_AT_ONCE {
            if self.phase == Phase::Serving
                && !self.exchange.is_sending()
                && self.begin_next()? == Next::Completed
            {
                if number == 0 {
                    self.polling.record_requests(Instant::now());
                }
                continue;
            }
            if !self.exchange.is_sending() {
                return Ok(Pause::NoRequest);
            }
            let transfer = self.send()?;
            self.await_room(transfer == Transfer::Blocked)?;
            if transfer == Transfer::Blocked {
                return Ok(Pause::Blocked);
            }
        }
        Ok(Pause::Limit)
    }

    /// Publishes all completed requests, unless the task holds them for a moment to save
    /// interrupts. It holds none while the file server handles requests, because their replies take
    /// longer than a poll.
    fn hold(&mut self, now: Instant) -> Result<Hold, QueueError> {
        if self.exchange.is_idle() {
            let hold = self.coalescing.hold(self.unpublished_count(), now);
            if hold != Hold::Publish {
                return Ok(hold);
            }
        }
        self.publish()?;
        Ok(Hold::Publish)
    }

    /// Returns the number of completed requests that are not published yet.
    fn unpublished_count(&self) -> u16 {
        let queues = self.queues.iter();
        let counts = queues.map(|queue| queue.queue.unpublished_count());
        counts.fold(0, u16::saturating_add)
    }

    /// Takes a request from the first queue with an available chain, and handles it or starts to
    /// send it.
    fn begin_next(&mut self) -> Result<Next, QueueError> {
        for (index, active) in self.queues.iter_mut().enumerate() {
            let Some(chain) = active.queue.pop()? else {
                continue;
            };
            let memory = active.queue.memory();
            let wanted_file = match self.files.handle(memory, &chain)? {
                Route::Completed(size) => {
                    self.counters.count(&chain, size);
                    let is_large = chain.readable().size().max(chain.writable().size()) >= LARGE;
                    active.queue.complete(chain, size)?;
                    if is_large {
                        self.publish()?;
                    }
                    return Ok(Next::Completed);
                }
                Route::Server => None,
                Route::ServerWithFile(handle) => Some(WantedFile {
                    handle,
                    is_closed: false,
                }),
                Route::ServerCloses(closed) => {
                    self.exchange.close_files(closed);
                    None
                }
            };
            let request = Request {
                queue: index,
                chain,
                wanted_file,
            };
            self.exchange.begin(memory, request)?;
            return Ok(Next::Sending);
        }
        Ok(Next::Nothing)
    }

    /// Sends more of the current request.
    fn send(&mut self) -> Result<Transfer, QueueError> {
        let Some(queue) = self.queues.first() else {
            return Ok(Transfer::Done);
        };
        if !self.connection.0.is_lost() {
            let socket = self.connection.0.socket();
            match self.exchange.send(queue.queue.memory(), socket) {
                Ok(transfer) => return Ok(transfer),
                Err(error) => self.connection.0.lose(&error),
            }
        }
        self.abandon_all()?;
        Ok(Transfer::Done)
    }

    /// Selects whether the task wakes up when the socket has room again. The task does not wake up
    /// each time that the server receives a request, because it would take the CPU from the server.
    fn await_room(&mut self, is_awaited: bool) -> Result<(), QueueError> {
        if self.awaits_room == is_awaited {
            return Ok(());
        }
        self.awaits_room = is_awaited;
        let Err(error) = self.connection.await_room(is_awaited) else {
            return Ok(());
        };
        self.connection.0.lose(&error);
        self.abandon_all()
    }

    /// Completes all requests whose replies have arrived.
    fn receive(&mut self) -> Result<(), QueueError> {
        let Some(queue) = self.queues.first() else {
            return Ok(());
        };
        let memory = queue.queue.memory().clone();
        while !self.connection.0.is_lost() {
            match self.exchange.receive(&memory, self.connection.0.socket()) {
                Ok(Some(reply)) => {
                    let Reply {
                        request,
                        size,
                        file,
                    } = reply;
                    if let Some((wanted, file)) = request.wanted_file.zip(file)
                        && !wanted.is_closed
                    {
                        self.files.add(wanted.handle, file);
                    }
                    self.counters.count(&request.chain, size);
                    self.complete(request, size)?;
                }
                Ok(None) => return Ok(()),
                Err(error) => self.connection.0.lose(&error),
            }
        }
        self.abandon_all()
    }

    /// Completes all requests with an error, because the file server has exited.
    fn abandon_all(&mut self) -> Result<(), QueueError> {
        self.files.clear();
        while let Some(request) = self.exchange.abandon() {
            self.counters.failures.increment();
            let Some(queue) = self.queues.get(request.queue) else {
                continue;
            };
            let size = fail(queue.queue.memory(), &request.chain)?;
            self.complete(request, size)?;
        }
        Ok(())
    }

    /// Completes a request with a reply of this size.
    fn complete(&mut self, request: Request, size: u32) -> Result<(), QueueError> {
        match self.queues.get_mut(request.queue) {
            Some(queue) => queue.queue.complete(request.chain, size),
            None => Ok(()),
        }
    }

    /// Publishes all completed requests to the driver.
    fn publish(&mut self) -> Result<(), QueueError> {
        self.coalescing.end_batch();
        self.queues.iter_mut().try_for_each(ActiveQueue::publish)
    }
}

impl Task for ShareTask {
    type Output = Vec<ActiveQueue>;

    fn run(&mut self, _wakeup: Wakeup) -> Progress {
        self.serve().unwrap_or_else(|error| {
            if self.phase != Phase::Broken {
                log::warn!(
                    "the driver of a shared directory violated the virtio protocol: {error}"
                );
                self.phase = Phase::Broken;
                self.signal.report_broken();
            }
            // Some requests can still be in flight.
            Progress::with(!self.exchange.is_idle())
        })
    }

    fn begin_stop(&mut self) {
        if self.phase == Phase::Serving {
            self.phase = Phase::Stopping;
        }
    }

    fn cancel_stop(&mut self) {
        if self.phase == Phase::Stopping {
            self.phase = Phase::Serving;
        }
    }

    fn is_idle(&self) -> bool {
        // After a violation of the protocol, completed requests are not published.
        let is_published = self.phase == Phase::Broken || self.unpublished_count() == 0;
        self.exchange.is_idle() && is_published
    }

    fn finish(self) -> Vec<ActiveQueue> {
        self.queues
    }
}
