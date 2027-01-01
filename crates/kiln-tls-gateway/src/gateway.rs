//! The gateway, which serves all clients on the thread of its owner.

use std::io::{self, ErrorKind};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kiln_tls::{CredentialsError, HostCredentials, set_tcp_options};
use kiln_unix_socket::{SocketOwner, connect_now};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::process::{Resource, getrlimit};
use rustls::{ServerConfig, ServerConnection};
use thiserror::Error;

use crate::admission::{Limits, Place};
use crate::connection::{Connection, Liveness};

/// The time limit for the TLS handshake, which is sufficient for slow networks.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// The time that clients have to receive the last data after the VM process has exited.
const FAREWELL_TIMEOUT: Duration = Duration::from_secs(10);

/// The delay before another attempt to accept clients or to connect to the VM, for example if the
/// host lacks resources for a connection. The listening socket remains ready in the meantime.
const RETRY_PAUSE: Duration = Duration::from_millis(100);

/// Forwards the connections of clients with a valid certificate to the socket of a VM.
#[derive(Debug)]
pub struct Gateway {
    /// The TCP socket for new clients.
    listener: TcpListener,
    /// The TLS configuration.
    config: Arc<ServerConfig>,
    /// The VM's socket.
    socket: VmSocket,
    /// The state of the VM process.
    vm: VmProcess,
    /// The time limit for the TLS handshake.
    handshake_timeout: Duration,
    /// The time that clients have to receive the last data of the VM.
    farewell_timeout: Duration,
    /// The limits for the clients.
    limits: Limits,
    /// The clients, the oldest first.
    connections: Vec<Connection>,
    /// The time of the next attempt to accept clients, if the last one has failed.
    next_attempt: Option<Instant>,
    /// The time of the next attempt to connect the waiting clients to the VM, if there are any.
    next_admission: Option<Instant>,
}

/// The socket of a VM.
#[derive(Debug)]
struct VmSocket {
    /// The path.
    path: PathBuf,
    /// The user that the process must have. A confined gateway cannot determine it again.
    owner: SocketOwner,
}

/// The state of the VM process.
#[derive(Debug)]
enum VmProcess {
    /// The process runs. This idle connection closes when the process exits.
    Present(UnixStream),
    /// The idle connection is not possible at the moment. The next attempt follows at this time.
    Unknown(Instant),
    /// The process has exited. Clients can receive its last data until this time.
    Gone(Instant),
}

/// Why the gateway cannot start.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum GatewayError {
    /// The credentials cannot be used.
    #[error(transparent)]
    Credentials(#[from] CredentialsError),
    /// No process serves at the socket of the VM.
    #[error("cannot connect to {}: {source}", socket.display())]
    NoVm {
        /// The path of the socket.
        socket: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The process cannot listen at the address.
    #[error("cannot listen at {address}: {source}")]
    NotListening {
        /// The address.
        address: SocketAddr,
        /// The cause.
        source: io::Error,
    },
}

/// Whether the VM behind a gateway still exists.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VmPresence {
    /// The VM process runs, or a client has not received its last data yet.
    Present,
    /// The VM process has exited, and no client waits for data.
    Gone,
}

impl Gateway {
    /// Listens at `address` for clients of the VM that serves at `socket`.
    ///
    /// # Errors
    ///
    /// Fails if there is no VM, or if the address or the credentials are unusable.
    pub fn open(
        address: SocketAddr,
        credentials: &HostCredentials,
        socket: &Path,
    ) -> Result<Self, GatewayError> {
        let config = Arc::new(credentials.server_config()?);
        let no_vm = |source| GatewayError::NoVm {
            socket: socket.to_owned(),
            source,
        };
        let socket = VmSocket::at(socket).map_err(no_vm)?;
        let watch = socket.connect().map_err(no_vm)?;
        let listener =
            listen(address).map_err(|source| GatewayError::NotListening { address, source })?;
        Ok(Self {
            listener,
            config,
            socket,
            vm: VmProcess::Present(watch),
            handshake_timeout: HANDSHAKE_TIMEOUT,
            farewell_timeout: FAREWELL_TIMEOUT,
            limits: Limits::for_open_files(getrlimit(Resource::Nofile).current),
            connections: Vec::new(),
            next_attempt: None,
            next_admission: None,
        })
    }

    /// Returns the address for clients. If the requested port was 0, the kernel has chosen the
    /// port.
    ///
    /// # Errors
    ///
    /// Fails if the kernel does not report the address.
    pub fn address(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Returns the sockets to poll, and the events. [`Gateway::serve`] must be called when one is
    /// ready, or after [`Gateway::timeout`].
    pub fn files(&self) -> impl Iterator<Item = PollFd<'_>> {
        let watch = match &self.vm {
            VmProcess::Present(watch) => Some(watch),
            VmProcess::Unknown(_) | VmProcess::Gone(_) => None,
        };
        let can_accept =
            self.place_for_newcomer().is_some() && self.time_to_next_attempt().is_none();
        let listener = watch.filter(|_| can_accept).map(|_| &self.listener);
        let listener = listener.map(|listener| PollFd::new(listener, PollFlags::IN));
        let watch = watch.map(|watch| PollFd::new(watch, PollFlags::IN));
        let connections = self.connections.iter().flat_map(Connection::files);
        listener.into_iter().chain(watch).chain(connections)
    }

    /// Returns the timeout for `poll`, if there is one.
    #[must_use]
    pub fn timeout(&self) -> Option<Duration> {
        let deadlines = self.connections.iter().filter_map(Connection::deadline);
        let next = match self.vm {
            VmProcess::Present(_) => self.next_attempt,
            VmProcess::Unknown(time) | VmProcess::Gone(time) => Some(time),
        };
        let next = next.into_iter().chain(self.next_admission);
        let next = deadlines.chain(next).min()?;
        Some(next.saturating_duration_since(Instant::now()))
    }

    /// Returns the time during which the gateway accepts no clients, if the last attempt has
    /// failed.
    fn time_to_next_attempt(&self) -> Option<Duration> {
        let time_left = self.next_attempt?.checked_duration_since(Instant::now());
        time_left.filter(|time_left| !time_left.is_zero())
    }

    /// Forwards all available data without blocking. If the result is [`VmPresence::Gone`], the
    /// gateway has no further use.
    pub fn serve(&mut self) -> VmPresence {
        if matches!(self.vm, VmProcess::Present(_)) {
            self.accept();
        }
        let now = Instant::now();
        let mut readiness = self.readiness().into_iter();
        self.connections.retain_mut(|connection| {
            let is_ready = readiness.next().unwrap_or(true);
            let deadline = connection.deadline();
            let is_late = deadline.is_some_and(|deadline| deadline <= now);
            !is_late && (!is_ready || is_open(connection))
        });
        self.look_for_vm(VmSocket::connect);
        self.let_clients_in();
        match self.vm {
            VmProcess::Gone(deadline) if self.connections.is_empty() || deadline <= now => {
                VmPresence::Gone
            }
            _ => VmPresence::Present,
        }
    }

    /// Returns for each connection whether one of its sockets is ready. An attempt to read from
    /// every socket instead would need several system calls for each idle client, whenever any
    /// client sends data.
    fn readiness(&self) -> Vec<bool> {
        let count = |connection: &Connection| connection.files().count();
        let counts: Vec<_> = self.connections.iter().map(count).collect();
        let mut files: Vec<_> = self
            .connections
            .iter()
            .flat_map(Connection::files)
            .collect();
        let now = Timespec::default();
        if poll(&mut files, Some(&now)).is_err() {
            // An attempt to transfer data is always harmless.
            return vec![true; counts.len()];
        }
        let mut files = files.iter();
        let mut is_ready = |count| {
            let files = files.by_ref().take(count);
            // All files must be taken, so this is not `any`.
            files.filter(|file| !file.revents().is_empty()).count() > 0
        };
        counts.into_iter().map(&mut is_ready).collect()
    }

    /// Updates the state of the VM process. `connect` connects to its socket.
    fn look_for_vm(&mut self, connect: impl Fn(&VmSocket) -> io::Result<UnixStream>) {
        let now = Instant::now();
        match &mut self.vm {
            VmProcess::Present(watch) => match io::Read::read(watch, &mut [0]) {
                Err(error) if is_temporary(&error) => return,
                // The VM process also closes all connections when it has too many open files.
                _ => {}
            },
            VmProcess::Unknown(next_attempt) if *next_attempt <= now => {}
            VmProcess::Unknown(_) | VmProcess::Gone(_) => return,
        }
        self.vm = match connect(&self.socket) {
            Ok(watch) => VmProcess::Present(watch),
            Err(error) if is_shortage(&error) || is_temporary(&error) => {
                log::warn!("cannot check whether the VM still runs: {error}");
                VmProcess::Unknown(now.checked_add(RETRY_PAUSE).unwrap_or(now))
            }
            Err(_) => {
                // There is no last data for clients that were never connected to the VM.
                self.connections.retain(Connection::has_place);
                VmProcess::Gone(now.checked_add(self.farewell_timeout).unwrap_or(now))
            }
        };
    }

    /// Returns the place for a new client, if another one can be accepted.
    fn place_for_newcomer(&self) -> Option<Place> {
        self.limits.place_for_newcomer(&self.connections)
    }

    /// Connects waiting clients to the VM, those that have waited the longest first.
    fn let_clients_in(&mut self) {
        self.next_admission = None;
        while let Some(index) = self.connections.iter().position(Connection::is_waiting) {
            if matches!(self.vm, VmProcess::Present(_)) && self.let_in(index) == Admission::Decided
            {
                continue;
            }
            // No event reports that the VM process can accept a connection again, or that a client
            // has had its place for long enough to lose it.
            self.next_admission = Instant::now().checked_add(RETRY_PAUSE);
            return;
        }
    }

    /// Connects the waiting client with this index to the VM, if there is a place for it.
    fn let_in(&mut self, index: usize) -> Admission {
        let Some(place) = self.limits.place_for_verified(&self.connections) else {
            return Admission::Postponed;
        };
        let vm = match self.socket.connect() {
            Ok(vm) => vm,
            Err(error) if is_temporary(&error) => return Admission::Postponed,
            Err(error) => {
                let client = self.connections.remove(index);
                let address = client.address();
                log::warn!("cannot connect the client at {address} to the VM: {error}");
                return Admission::Decided;
            }
        };
        if let Some(client) = self.connections.get_mut(index) {
            client.let_in(vm);
            // Its request has usually arrived.
            if !is_open(client) {
                self.connections.remove(index);
                return Admission::Decided;
            }
        }
        // The new client has a place now, and its connection is not the one to close.
        self.vacate(place);
        Admission::Decided
    }

    /// Closes the connection that has to leave its place.
    fn vacate(&mut self, place: Place) {
        match place {
            Place::Free => {}
            Place::OfUnused(index) => drop(self.connections.remove(index)),
            Place::OfLasting(index) => {
                let client = self.connections.remove(index);
                let (address, lasting) = (client.address(), self.limits.lasting);
                log::warn!(
                    "the client at {address} was disconnected for a new one: more than {lasting} \
                     clients stay connected"
                );
            }
        }
    }

    /// Accepts new clients while there is room.
    fn accept(&mut self) {
        if self.time_to_next_attempt().is_some() {
            return;
        }
        let has_failed = self.next_attempt.take().is_some();
        // The number is limited, so that new clients cannot starve the connected ones.
        for _ in 0..self.limits.newcomers {
            let Some(place) = self.place_for_newcomer() else {
                return;
            };
            match self.listener.accept() {
                Ok((stream, address)) => {
                    // Clients that never complete a handshake must not block others.
                    self.vacate(place);
                    self.add(stream, address);
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => return,
                Err(error) if is_of_client(&error) => {}
                Err(error) => {
                    // The likely cause is that this process has too many open files. Dropped
                    // clients can connect again. Only the first failure of a series is logged.
                    if !has_failed {
                        log::warn!("cannot accept a client: {error}");
                    }
                    self.connections.clear();
                    self.next_attempt = Instant::now().checked_add(RETRY_PAUSE);
                    return;
                }
            }
        }
    }

    /// Adds a new client.
    fn add(&mut self, stream: TcpStream, address: SocketAddr) {
        let tls = match ServerConnection::new(Arc::clone(&self.config)) {
            Ok(tls) => tls,
            Err(error) => {
                return log::warn!("cannot start TLS with the client at {address}: {error}");
            }
        };
        // The addition fails only if the clock cannot represent the deadline.
        let Some(deadline) = Instant::now().checked_add(self.handshake_timeout) else {
            return;
        };
        match Connection::new(stream, address, tls, deadline) {
            Ok(connection) => self.connections.push(connection),
            Err(error) => log::warn!("cannot accept the client at {address}: {error}"),
        }
    }
}

/// The result of an attempt to connect a waiting client to the VM.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Admission {
    /// The client is connected, or has left.
    Decided,
    /// The client has to wait for a place, or for the VM process to accept connections.
    Postponed,
}

/// Forwards the available data of a connection. Returns whether it is still needed.
fn is_open(connection: &mut Connection) -> bool {
    match connection.advance() {
        Ok(liveness) => liveness == Liveness::Open,
        Err(error) => {
            if connection.is_unverified() {
                let address = connection.address();
                log::warn!("the client at {address} was refused: {error}");
            }
            false
        }
    }
}

impl VmSocket {
    /// Determines the user of the process at a path.
    fn at(path: &Path) -> io::Result<Self> {
        Ok(Self {
            path: path.to_owned(),
            owner: SocketOwner::of(path)?,
        })
    }

    /// Connects to the process without blocking. If the process does not accept connections at the
    /// moment, the kind of the error is [`ErrorKind::WouldBlock`]. The connection is non-blocking.
    fn connect(&self) -> io::Result<UnixStream> {
        let stream = UnixStream::from(connect_now(&self.path)?);
        self.owner.check(&stream)?;
        Ok(stream)
    }
}

/// Listens at an address. Accepted connections inherit the TCP options of the listener.
fn listen(address: SocketAddr) -> io::Result<TcpListener> {
    let listener = TcpListener::bind(address)?;
    listener.set_nonblocking(true)?;
    // Without keepalive, an unreachable client would keep its place forever.
    set_tcp_options(&listener)?;
    Ok(listener)
}

/// Returns whether the operation can be repeated later.
pub(crate) fn is_temporary(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted)
}

/// Returns whether the host lacked resources for a connection.
fn is_shortage(error: &io::Error) -> bool {
    let shortages = [Errno::MFILE, Errno::NFILE, Errno::NOBUFS, Errno::NOMEM];
    Errno::from_io_error(error).is_some_and(|error| shortages.contains(&error))
}

/// Returns whether an error of `accept` concerns only the client that was next in the queue.
fn is_of_client(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::Interrupted
            | ErrorKind::ConnectionAborted
            | ErrorKind::ConnectionReset
            | ErrorKind::HostUnreachable
            | ErrorKind::NetworkUnreachable
            | ErrorKind::NetworkDown
            | ErrorKind::TimedOut
    )
}

#[cfg(test)]
mod tests;
