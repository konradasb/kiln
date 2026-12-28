//! The connection to a memory server, which survives a restart of the server.
//!
//! ```text
//!                same memory
//!   Greeting ------------------> Serving
//!     ^  |                          |
//!     |  | the server closes        | the server closes
//!     |  v the connection           v the connection
//!     +--------------------------- Lost
//!        after a short time
//! ```
//!
//! Only the end of a connection leads to another one. An invalid message or a failure that the
//! server reports is final, because the next server would do the same.
//!
//! The first connection waits for the server. All later operations return immediately, because the
//! pager must also react to the end of the VM.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use kiln_memory_protocol::{
    FIRST_VERSION, Failure, KilnMessage, MemoryIdentity, PAGE_SIZE, PIECE_SIZE,
    RECONNECTION_VERSION, ServerMessage, VERSIONS, WINDOW,
};
use kiln_message_socket::{MessageSocket, adopt, connect, connect_now};
use rustix::event::{PollFd, Timespec, poll};
use rustix::io::Errno;

use super::{Received, ServerError, ServerSocket};

/// The maximum value of [`Link::retry_interval`].
const MAX_RETRY_INTERVAL: Duration = Duration::from_millis(100);

/// The minimum number of attempts to connect again within the time limit of a waiting thread.
const MIN_ATTEMPTS: u32 = 10;

/// A connection to a memory server.
type Connection = MessageSocket<KilnMessage, ServerMessage>;

/// The connection to the servers of one memory, of which one runs at a time.
#[derive(Debug)]
pub(super) struct Link {
    /// The state of the connection.
    state: State,
    /// The ID of the snapshot.
    snapshot: String,
    /// The size of the guest memory.
    memory_size: u64,
    /// The time limit for the answer to `hello`.
    timeout: Duration,
    /// The way to the next server, if the protocol version supports one.
    way_back: Option<WayBack>,
    /// The time of the last attempt to connect.
    attempted: Instant,
    /// Whether the current loss of the server was logged.
    is_loss_logged: bool,
}

/// The data for another connection.
#[derive(Debug)]
struct WayBack {
    /// The path of the socket.
    path: PathBuf,
    /// The memory that the first server has provided.
    memory: MemoryIdentity,
}

/// The state of the connection.
#[derive(Debug)]
enum State {
    /// The server provides memory.
    Serving(Connection),
    /// The server has not answered `hello` yet.
    Greeting(Connection),
    /// There is no connection, for this reason.
    Lost(ServerError),
}

impl Link {
    /// Connects to the server if necessary, and waits until it has agreed to provide the memory.
    /// Only a server at a path can be replaced by another one.
    pub(super) fn establish(
        socket: ServerSocket<'_>,
        snapshot: &str,
        memory_size: u64,
        timeout: Duration,
    ) -> Result<Self, ServerError> {
        let attempted = Instant::now();
        let (connection, path) = match socket {
            ServerSocket::Path(path) => {
                let connection = connect(path, timeout).map_err(cannot_connect(path))?;
                (connection, Some(path))
            }
            ServerSocket::Connection(connection) => (adopt(connection)?, None),
        };
        let versions = if path.is_some() {
            VERSIONS.as_slice()
        } else {
            &[FIRST_VERSION]
        };
        let mut link = Self {
            state: State::Greeting(Connection::new(connection)),
            snapshot: snapshot.to_owned(),
            memory_size,
            timeout,
            way_back: None,
            attempted,
            is_loss_logged: false,
        };
        link.greet(versions);
        link.agree(versions, path)
            .inspect_err(|error| link.report(&error.to_string()))?;
        Ok(link)
    }

    /// Queues the first message.
    fn greet(&mut self, versions: &[u32]) {
        let hello = KilnMessage::Hello {
            versions: versions.to_vec(),
            snapshot: self.snapshot.clone(),
            memory_bytes: self.memory_size,
            page_bytes: PAGE_SIZE,
            piece_bytes: PIECE_SIZE,
            window: WINDOW,
        };
        if let Some(connection) = self.connection_mut() {
            connection.queue(hello);
        }
    }

    /// Waits until the first server has selected a protocol version.
    fn agree(&mut self, versions: &[u32], path: Option<&Path>) -> Result<(), ServerError> {
        let asked = Instant::now();
        loop {
            self.flush()?;
            if let Some((version, memory)) = self.receive_welcome()? {
                if !versions.contains(&version) {
                    return Err(ServerError::Rule("the selected version was not offered"));
                }
                if version >= RECONNECTION_VERSION {
                    let memory = self.checked(memory)?;
                    self.way_back = path.map(|path| WayBack {
                        path: path.to_owned(),
                        memory,
                    });
                }
                self.begin_service();
                return Ok(());
            }
            let rest = self.timeout.saturating_sub(asked.elapsed());
            if rest.is_zero() {
                return Err(self.silent());
            }
            let mut files: Vec<_> = self.awaited().into_iter().collect();
            // A timeout that exceeds the maximum of Linux is treated as none.
            match poll(&mut files, Timespec::try_from(rest).ok().as_ref()) {
                Ok(_) | Err(Errno::INTR) => {}
                Err(error) => return Err(ServerError::Connection(error.into())),
            }
        }
    }

    /// Returns the version and the memory in `welcome`, if this message has arrived.
    fn receive_welcome(&mut self) -> Result<Option<(u32, Option<MemoryIdentity>)>, ServerError> {
        let State::Greeting(connection) = &mut self.state else {
            return Ok(None);
        };
        match connection.receive()? {
            None => Ok(None),
            Some((ServerMessage::Welcome { version, memory }, None)) => Ok(Some((version, memory))),
            Some((ServerMessage::Failed(Failure { message }), _)) => {
                Err(ServerError::failed(&message))
            }
            Some(_) => Err(ServerError::Rule("the first message is not `welcome`")),
        }
    }

    /// Checks that `welcome` names a memory of the correct size.
    fn checked(&self, memory: Option<MemoryIdentity>) -> Result<MemoryIdentity, ServerError> {
        let memory = memory.filter(|memory| MemoryIdentity::is_valid_name(&memory.identity));
        let memory = memory.ok_or(ServerError::Rule(
            "`welcome` without a valid identity of the memory",
        ))?;
        if memory.memory_bytes != self.memory_size {
            return Err(ServerError::OtherSize {
                offered: memory.memory_bytes,
                expected: self.memory_size,
            });
        }
        Ok(memory)
    }

    /// Changes the state after the agreement with the server.
    fn begin_service(&mut self) {
        let state = std::mem::replace(&mut self.state, State::Lost(ServerError::Closed));
        self.state = match state {
            State::Greeting(connection) => State::Serving(connection),
            state => state,
        };
    }

    /// Returns whether this process connects again if the server closes the connection.
    pub(super) fn can_reconnect(&self) -> bool {
        self.way_back.is_some()
    }

    /// Ends the connection, which the server has closed. Fails if no other server can continue.
    pub(super) fn lose(&mut self) -> Result<(), ServerError> {
        if !self.can_reconnect() {
            return Err(ServerError::Closed);
        }
        if !self.is_loss_logged {
            log::warn!("the memory server closed the connection; waiting for another one");
            self.is_loss_logged = true;
        }
        self.state = State::Lost(ServerError::Closed);
        Ok(())
    }

    /// Continues to connect again, if the connection was lost. Returns whether another server has
    /// just agreed to provide the same memory. It knows nothing about earlier messages.
    pub(super) fn reconnect(&mut self) -> Result<bool, ServerError> {
        match &self.state {
            State::Serving(_) => return Ok(false),
            State::Lost(_) => {
                if self.attempted.elapsed() >= self.retry_interval() {
                    self.attempt();
                }
                return Ok(false);
            }
            State::Greeting(_) => {}
        }
        let (version, memory) = match self.receive_welcome() {
            Ok(Some(welcome)) => welcome,
            Ok(None) => {
                if self.attempted.elapsed() >= self.timeout {
                    self.state = State::Lost(self.silent());
                }
                return Ok(false);
            }
            Err(ServerError::Closed) => {
                self.state = State::Lost(ServerError::Closed);
                return Ok(false);
            }
            Err(error) => return Err(error),
        };
        if version != RECONNECTION_VERSION {
            return Err(ServerError::Rule("the selected version was not offered"));
        }
        let memory = self.checked(memory)?;
        let expected = self.way_back.as_ref().map(|way_back| &way_back.memory);
        if let Some(expected) = expected.filter(|expected| **expected != memory) {
            return Err(ServerError::other_memory(
                &memory.identity,
                &expected.identity,
            ));
        }
        self.begin_service();
        log::info!("connected to a memory server again");
        self.is_loss_logged = false;
        Ok(true)
    }

    /// Returns the minimum time between two attempts to connect again.
    fn retry_interval(&self) -> Duration {
        let interval = self.timeout.checked_div(MIN_ATTEMPTS);
        interval.map_or(MAX_RETRY_INTERVAL, |interval| {
            interval.min(MAX_RETRY_INTERVAL)
        })
    }

    /// Attempts to connect to the next server.
    fn attempt(&mut self) {
        let Some(WayBack { path, .. }) = &self.way_back else {
            return;
        };
        self.attempted = Instant::now();
        match connect_now(path).map_err(cannot_connect(path)) {
            Ok(connection) => {
                self.state = State::Greeting(Connection::new(connection));
                self.greet(&[RECONNECTION_VERSION]);
            }
            Err(error) => self.state = State::Lost(error),
        }
    }

    /// Returns the current connection, if there is one.
    fn connection(&self) -> Option<&Connection> {
        match &self.state {
            State::Serving(connection) | State::Greeting(connection) => Some(connection),
            State::Lost(_) => None,
        }
    }

    /// Returns the current connection for changes, if there is one.
    fn connection_mut(&mut self) -> Option<&mut Connection> {
        match &mut self.state {
            State::Serving(connection) | State::Greeting(connection) => Some(connection),
            State::Lost(_) => None,
        }
    }

    /// Queues a message to the server that provides memory. Without one, the message is dropped,
    /// because the next server knows nothing about earlier messages.
    pub(super) fn queue(&mut self, message: KilnMessage) {
        if let State::Serving(connection) = &mut self.state {
            connection.queue(message);
        }
    }

    /// Returns the messages that are not sent yet.
    pub(super) fn unsent(&self) -> impl Iterator<Item = &KilnMessage> {
        self.connection()
            .into_iter()
            .flat_map(MessageSocket::unsent)
    }

    /// Sends messages until the socket buffer is full.
    pub(super) fn flush(&mut self) -> Result<(), ServerError> {
        let flushed = self.connection_mut().map(MessageSocket::flush);
        Ok(flushed.transpose().map(drop)?)
    }

    /// Sends all messages, if the server receives them within this time.
    pub(super) fn flush_within(&mut self, time: Duration) {
        if let Some(connection) = self.connection_mut() {
            connection.flush_within(time);
        }
    }

    /// Returns the next message of a server that provides memory, if one has arrived.
    pub(super) fn receive(&mut self) -> Result<Option<Received>, ServerError> {
        match &mut self.state {
            State::Serving(connection) => Ok(connection.receive()?),
            State::Greeting(_) | State::Lost(_) => Ok(None),
        }
    }

    /// Reports a failure to the server, if there is a connection.
    pub(super) fn report(&mut self, message: &str) {
        if let Some(connection) = self.connection_mut() {
            connection.queue(KilnMessage::Failed(Failure {
                message: message.to_owned(),
            }));
            // A failure to send this message has no remedy.
            let _ = connection.flush();
        }
    }

    /// Returns the socket and its events to wait for, if there is a connection.
    pub(super) fn awaited(&self) -> Option<PollFd<'_>> {
        let connection = self.connection()?;
        Some(PollFd::new(connection, connection.awaited()))
    }

    /// Returns the time after which [`Self::reconnect`] has work without an event.
    pub(super) fn time_to_next_step(&self) -> Option<Duration> {
        let interval = match &self.state {
            State::Serving(_) => return None,
            State::Greeting(_) => self.timeout,
            State::Lost(_) => self.retry_interval(),
        };
        Some(interval.saturating_sub(self.attempted.elapsed()))
    }

    /// Returns the error for a server that has exceeded the time limit.
    pub(super) fn late(&self) -> ServerError {
        match &self.state {
            State::Serving(_) | State::Greeting(_) => self.silent(),
            State::Lost(reason) => ServerError::NotReturned {
                timeout: self.timeout,
                reason: reason.to_string(),
            },
        }
    }

    /// Returns the error for a server that does not respond.
    fn silent(&self) -> ServerError {
        ServerError::Silent {
            timeout: self.timeout,
        }
    }
}

/// Returns a function that adds the path of the socket to an error.
fn cannot_connect(path: &Path) -> impl FnOnce(std::io::Error) -> ServerError {
    move |source| ServerError::Connect {
        path: path.to_owned(),
        source,
    }
}
