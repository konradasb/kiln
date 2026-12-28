//! The task that requests missing pieces from the server, and connects to it again after a loss.
//!
//! ```text
//!               welcome
//!   Greeting ------------> Serving
//!      ^  |                   |
//!      |  | the connection    | the connection
//!      |  v fails             v fails
//!      +------------------- Lost
//!         after 100 ms
//! ```
//!
//! The wants of the guest are independent of the connection. Each has its own deadline, and is sent
//! again over a new connection.

use std::io::{self, ErrorKind};
use std::mem;
use std::ops::Range;
use std::os::fd::{AsFd, OwnedFd};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kiln_disk_protocol::{Failure, KilnMessage, Part, ServerMessage};
use kiln_event_loop::{Progress, Source, Sources, Task, Token, Wakeup};
use kiln_message_socket::{connect_now, displayable};
use kiln_units::ByteSize;

use crate::connection::{Connection, greet, report, welcome};
use crate::piece_set::PieceSet;
use crate::want::{Outcome, Want};
use crate::{OnTimeout, ServerError, Shared, SocketConnector, StopRequest, lock};

/// The time between two attempts to connect.
const RETRY_INTERVAL: Duration = Duration::from_millis(100);

/// The maximum number of messages in one turn, so that a server cannot delay the deadlines.
const MESSAGES_AT_ONCE: usize = 256;

/// The server has sent a message, or accepts more messages.
const CONNECTION: Token = Token(0);

/// The task that maintains the connection.
pub(crate) struct FetchTask {
    /// The state that the disk shares.
    shared: Arc<Shared>,
    /// Tells the VMM to stop the VM, unless it was called.
    stop_vm: Option<StopRequest>,
    /// Connects to the server if this thread may not do so.
    connector: SocketConnector,
    /// The registration of the socket.
    sources: Sources,
    /// The state of the connection.
    link: Link,
    /// The missing pieces that were requested over the current connection.
    asked: PieceSet,
    /// The number of the current connection, from 1.
    connection_number: u64,
    /// Whether the current loss of the server was logged.
    is_loss_logged: bool,
}

/// The state of the connection.
#[derive(Debug)]
enum Link {
    /// The server has not answered `hello` yet.
    Greeting(Socket, Instant),
    /// The server provides pieces.
    Serving(Socket),
    /// There is no connection until this time.
    Lost(Instant),
}

/// A connection with its registration, which ends first.
#[derive(Debug)]
struct Socket {
    /// The registration of the socket.
    _source: Source<Arc<OwnedFd>>,
    /// The connection.
    connection: Connection,
}

impl Socket {
    /// Registers a connection.
    fn new(connection: Connection, sources: &Sources) -> io::Result<Self> {
        Ok(Self {
            _source: sources.add_duplex(connection.socket(), CONNECTION)?,
            connection,
        })
    }
}

impl FetchTask {
    /// Returns a task that continues this connection, or establishes one.
    pub(crate) fn new(
        shared: Arc<Shared>,
        connection: Option<Connection>,
        stop_vm: StopRequest,
        connector: SocketConnector,
        sources: Sources,
    ) -> io::Result<Self> {
        let link = match connection {
            Some(connection) => Link::Serving(Socket::new(connection, &sources)?),
            None => Link::Lost(Instant::now()),
        };
        Ok(Self {
            asked: PieceSet::new(shared.pieces.count()),
            shared,
            stop_vm: Some(stop_vm),
            connector,
            sources,
            link,
            connection_number: 1,
            is_loss_logged: false,
        })
    }

    /// Advances the connection. Returns whether the server may have sent more messages. After an
    /// error, there is no connection.
    fn proceed(&mut self) -> Result<bool, ServerError> {
        let now = Instant::now();
        match mem::replace(&mut self.link, Link::Lost(now)) {
            Link::Lost(until) if until > now || self.is_complete() => {
                self.link = Link::Lost(until);
                Ok(false)
            }
            Link::Lost(_) => {
                self.link = Link::Greeting(self.connect()?, now);
                Ok(true)
            }
            Link::Greeting(mut socket, since) => {
                let is_welcome = self.has_welcomed(&mut socket, since)?;
                self.link = if is_welcome {
                    Link::Serving(socket)
                } else {
                    Link::Greeting(socket, since)
                };
                Ok(is_welcome)
            }
            Link::Serving(mut socket) => {
                let has_more = self.serve(&mut socket.connection)?;
                self.link = Link::Serving(socket);
                Ok(has_more)
            }
        }
    }

    /// Connects to the server.
    fn connect(&mut self) -> Result<Socket, ServerError> {
        self.connection_number = self.connection_number.saturating_add(1);
        let connection = greet(&self.shared.settings, |path| match &self.shared.directory {
            Some(directory) => {
                let name = path.file_name().ok_or(ErrorKind::InvalidInput)?;
                (self.connector)(directory.as_fd(), name)
            }
            None => connect_now(path),
        })?;
        Socket::new(connection, &self.sources).map_err(|source| ServerError::Connect {
            path: self.shared.settings.socket.clone(),
            source,
        })
    }

    /// Returns whether the server has offered the same image again.
    fn has_welcomed(&mut self, socket: &mut Socket, since: Instant) -> Result<bool, ServerError> {
        let Some(offered) = welcome(&mut socket.connection)? else {
            let timeout = self.shared.settings.timeout;
            if since.elapsed() >= timeout {
                return Err(ServerError::Silent { timeout });
            }
            return Ok(false);
        };
        if (offered.identity, offered.pieces) != (self.shared.identity, self.shared.pieces) {
            let error = ServerError::OtherFile;
            report(&mut socket.connection, &error);
            return Err(error);
        }
        if self.is_loss_logged {
            let image = displayable(&self.shared.settings.image);
            log::info!("connected to the disk server of the image `{image}` again");
            self.is_loss_logged = false;
        }
        Ok(true)
    }

    /// Returns whether no piece is missing, so that no server is needed.
    fn is_complete(&self) -> bool {
        self.shared.ready.contains(&(0..self.shared.pieces.count()))
    }

    /// Processes the messages of the server. Returns whether more may have arrived.
    fn serve(&self, connection: &mut Connection) -> Result<bool, ServerError> {
        for _ in 0..MESSAGES_AT_ONCE {
            let Some((message, file)) = connection.receive()? else {
                return Ok(false);
            };
            let result = if file.is_some() {
                Err(ServerError::Rule("a file in a message without one"))
            } else {
                self.obey(message)
            };
            result.inspect_err(|error| report(connection, error))?;
        }
        Ok(true)
    }

    /// Processes a message of the server.
    fn obey(&self, message: ServerMessage) -> Result<(), ServerError> {
        match message {
            ServerMessage::Ready(part) => {
                let numbers = self.numbers(part)?;
                self.shared.ready.insert(&numbers);
                self.asked.remove(&numbers);
                Ok(())
            }
            ServerMessage::Unavailable {
                position,
                size,
                message,
            } => {
                let numbers = self.numbers(Part { position, size })?;
                self.asked.remove(&numbers);
                let ready = &self.shared.ready;
                let is_affected = |want: &Want| {
                    let start = want.numbers.start.max(numbers.start);
                    let end = want.numbers.end.min(numbers.end);
                    start < end && !ready.contains(&(start..end))
                };
                lock(&self.shared.wants)
                    .settle(|want| is_affected(want).then_some(Outcome::Failed));
                log::warn!(
                    "the disk server cannot provide {} at position {position} of the image `{}`: \
                     {}",
                    ByteSize::from_bytes(size),
                    displayable(&self.shared.settings.image),
                    displayable(&message)
                );
                Ok(())
            }
            ServerMessage::Welcome { .. } => Err(ServerError::Rule("unexpected second `welcome`")),
            ServerMessage::Failed(Failure { message }) => Err(ServerError::failed(&message)),
        }
    }

    /// Returns the pieces in the range of a message.
    fn numbers(&self, part: Part) -> Result<Range<u64>, ServerError> {
        let numbers = self.shared.pieces.numbers(part);
        numbers.ok_or(ServerError::Rule(
            "a range is outside the disk or does not consist of whole pieces",
        ))
    }

    /// Ends the wants whose pieces are ready, or that have exceeded the timeout.
    fn settle(&mut self) {
        let ready = &self.shared.ready;
        let mut wants = lock(&self.shared.wants);
        wants.settle(|want| ready.contains(&want.numbers).then_some(Outcome::Ready));
        let timeout = self.shared.settings.timeout;
        let oldest = wants.waiting().next();
        let Some(late) = oldest.filter(|want| want.since.elapsed() >= timeout) else {
            return;
        };
        let part = self.shared.pieces.part(&late.numbers);
        let error = ServerError::Late {
            position: part.position,
            size: ByteSize::from_bytes(part.size),
            timeout,
        };
        match self.shared.settings.on_timeout {
            OnTimeout::FailRead => {
                log::warn!("a read fails: {error}");
                let is_late = |want: &Want| want.since.elapsed() >= timeout;
                wants.settle(|want| is_late(want).then_some(Outcome::Failed));
            }
            OnTimeout::StopVm => {
                if let Some(stop_vm) = self.stop_vm.take() {
                    stop_vm(error);
                }
            }
        }
    }

    /// Requests the missing pieces of the waiting reads that were not requested over this
    /// connection. One message covers all pieces of a read, so it can include ready ones.
    fn ask(&mut self) -> Result<(), ServerError> {
        let Link::Serving(Socket { connection, .. }) = &mut self.link else {
            return Ok(());
        };
        let waiting: Vec<_> = lock(&self.shared.wants).waiting().collect();
        for want in waiting {
            if !want.is_first_look(self.connection_number) {
                continue;
            }
            let is_new = |number: &u64| {
                let piece = *number..number.saturating_add(1);
                !self.shared.ready.contains(&piece) && !self.asked.contains(&piece)
            };
            let Some(first) = want.numbers.clone().find(is_new) else {
                continue;
            };
            let last = want.numbers.clone().rev().find(is_new).unwrap_or(first);
            let numbers = first..last.saturating_add(1);
            self.asked.insert(&numbers);
            connection.queue(KilnMessage::Want(self.shared.pieces.part(&numbers)));
        }
        Ok(connection.flush()?)
    }

    /// Ends the connection. The next attempt takes place later.
    fn lose(&mut self, error: &ServerError) {
        self.asked.clear();
        let now = Instant::now();
        self.link = Link::Lost(now.checked_add(RETRY_INTERVAL).unwrap_or(now));
        if !self.is_complete() && !self.is_loss_logged {
            log::warn!(
                "the image `{}` has no disk server: {error}",
                displayable(&self.shared.settings.image)
            );
            self.is_loss_logged = true;
        }
    }

    /// Returns when the task has to run again without an event.
    fn next_deadline(&self) -> Progress {
        let timeout = self.shared.settings.timeout;
        let at = |time: Option<Instant>| time.map_or(Progress::Waiting, Progress::Paused);
        let retry = match &self.link {
            Link::Lost(_) if self.is_complete() => Progress::Waiting,
            Link::Lost(until) => Progress::Paused(*until),
            Link::Greeting(_, since) => at(since.checked_add(timeout)),
            Link::Serving(_) => Progress::Waiting,
        };
        if self.stop_vm.is_none() {
            return retry;
        }
        let oldest = lock(&self.shared.wants).waiting().next();
        retry.and(at(oldest.and_then(|want| want.since.checked_add(timeout))))
    }
}

impl Task for FetchTask {
    type Output = ();

    fn run(&mut self, _wakeup: Wakeup) -> Progress {
        let proceeded = self.proceed();
        let result = proceeded.and_then(|has_more| self.ask().map(|()| has_more));
        let has_more = result.unwrap_or_else(|error| {
            self.lose(&error);
            false
        });
        self.settle();
        self.next_deadline().and(Progress::with(has_more))
    }

    fn finish(self) {}
}
