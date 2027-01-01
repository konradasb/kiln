//! A connection between the host and a TCP server in the guest.
//!
//! Each direction has a thread, so a side that does not read cannot stop the other direction. The
//! data of a side ends with an empty message, and not with the connection to the host. An
//! interrupted transfer therefore never looks complete.

use std::fs::File;
use std::io::{self, ErrorKind, PipeReader, PipeWriter, Read};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpStream};
use std::panic::resume_unwind;
use std::sync::{Mutex, PoisonError};
use std::thread::{self, ScopedJoinHandle};
use std::time::{Duration, Instant};

use kiln_agent_protocol::{Ending, FromGuest, FromHost, MAX_CONTENT_SIZE, ProtocolError, Reason};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::net::{SendFlags, send, sockopt};

use crate::service::ServiceError;

/// The time limit for a connection to a server. A server that does not accept connections would
/// otherwise block the thread for about two minutes.
/// The host usually gives up earlier, after the time that its user has chosen.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(40);

/// The time limit for one attempt to connect. If many clients connect at once, the queue of the
/// server can be full, and Linux then drops the request. It repeats the requests of all clients at
/// the same times and at growing intervals, so only a few clients succeed each time. New attempts
/// are more frequent.
const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(1);

/// The time for the server to accept more data after the host has closed its connection.
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(10);

/// The addresses of a server that listens on `localhost`.
const LOOPBACK: [IpAddr; 2] = [
    IpAddr::V4(Ipv4Addr::LOCALHOST),
    IpAddr::V6(Ipv6Addr::LOCALHOST),
];

/// A TCP connection to a server in the guest.
#[derive(Debug)]
struct Server {
    /// The connection.
    stream: TcpStream,
    /// Whether a write has found that the server has aborted the connection. Linux reports this
    /// error only once, and the other thread then reads an ordinary end of the data.
    was_reset: Mutex<bool>,
}

/// The direction from the host to the server.
#[derive(Debug)]
struct ToServer<'a> {
    /// The connection to the host.
    connection: &'a File,
    /// The connection to the server.
    server: &'a Server,
    /// Data that the server has not accepted yet.
    waiting: Vec<u8>,
    /// The state of this direction.
    input: InputState,
    /// Whether the host has closed its connection. Data from before may still arrive.
    is_host_gone: bool,
}

/// The state of the data from the host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InputState {
    /// The host may send more.
    Open,
    /// The host may send more, but the server accepts nothing.
    Discarded,
    /// The host has sent the end of the data.
    Ended,
}

/// The result of waiting for a direction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Event {
    /// The host has sent a message or closed its connection.
    Message,
    /// The server accepts data.
    Writable,
    /// The host has closed its connection, before the server has accepted all data.
    HostGone,
    /// The direction from the server to the host has ended.
    OutputEnded,
}

/// Connects to a port on the loopback address, and transfers data until both sides have sent
/// everything.
pub(crate) fn run(port: u16, connection: &File) -> Result<Ending, ServiceError> {
    let server = Server::connect(port)?;
    let refused = |error: io::Error| ServiceError::refused("start a thread", &error);
    let (ended, end) = io::pipe().map_err(refused)?;
    FromGuest::Connected.write(&mut &*connection)?;
    thread::scope(|scope| {
        let server = &server;
        let output = thread::Builder::new()
            .spawn_scoped(scope, move || server.send_output(connection, end))
            .map_err(refused)?;
        let result = ToServer::new(connection, server).transfer(&ended, output);
        // The other thread ends, if it is still waiting for the server.
        let _ = server.stream.shutdown(Shutdown::Read);
        result
    })
}

/// Connects to an address, with further attempts while the server does not respond.
fn connect_repeatedly(address: &SocketAddr) -> io::Result<TcpStream> {
    let started = Instant::now();
    loop {
        match TcpStream::connect_timeout(address, ATTEMPT_TIMEOUT) {
            Err(error)
                if error.kind() == ErrorKind::TimedOut && started.elapsed() < CONNECT_TIMEOUT => {}
            result => return result,
        }
    }
}

impl Server {
    /// Connects to a port.
    fn connect(port: u16) -> Result<Self, ServiceError> {
        let connect = |address| {
            let address = SocketAddr::new(address, port);
            let stream = connect_repeatedly(&address)?;
            // Without a server, the kernel can choose the same port for this end. The stream is
            // then connected to itself.
            if stream.local_addr()? == address {
                return Err(io::Error::from(ErrorKind::ConnectionRefused));
            }
            Ok(stream)
        };
        let [first, second] = LOOPBACK;
        let stream = connect(first).or_else(|error| match error.kind() {
            // The first error is more useful in a guest without IPv6.
            ErrorKind::ConnectionRefused => connect(second).map_err(|_| error),
            _ => Err(error),
        });
        let stream = stream.map_err(|error| match error.kind() {
            ErrorKind::ConnectionRefused => ServiceError::new(
                Reason::PortClosed,
                format!("no program listens on TCP port {port} of the loopback address"),
            ),
            // The server has accepted the connection and aborted it at once.
            ErrorKind::ConnectionReset => reset(),
            _ => ServiceError::refused(&format!("connect to TCP port {port}"), &error),
        })?;
        // The host has already combined small writes, if it wants to.
        let _ = stream.set_nodelay(true);
        Ok(Self {
            stream,
            was_reset: Mutex::new(false),
        })
    }

    /// Sends the data of the server to the host. `_end` is closed when the function returns.
    fn send_output(&self, mut connection: &File, _end: PipeWriter) -> Result<(), ServiceError> {
        let mut bytes = vec![0; MAX_CONTENT_SIZE];
        loop {
            let content = match (&self.stream).read(&mut bytes) {
                Ok(0) if self.was_reset() => return Err(reset()),
                Ok(count) => bytes.get(..count).unwrap_or_default().to_vec(),
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == ErrorKind::ConnectionReset => return Err(reset()),
                Err(error) => return Err(ServiceError::refused("read from the server", &error)),
            };
            let is_last = content.is_empty();
            FromGuest::Output(content).write(&mut connection)?;
            if is_last {
                return Ok(());
            }
        }
    }

    /// Writes as much as the server accepts without waiting.
    fn write(&self, bytes: &[u8]) -> Result<usize, Errno> {
        // The other thread waits for the lock before it reports an ordinary end of the data.
        let mut was_reset = self
            .was_reset
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let result = send(
            &self.stream,
            bytes,
            SendFlags::DONTWAIT | SendFlags::NOSIGNAL,
        );
        // After an ordinary end of the server's data, the error is `EPIPE`.
        *was_reset |= result == Err(Errno::CONNRESET);
        result
    }

    /// Returns whether a write has found that the server has aborted the connection.
    fn was_reset(&self) -> bool {
        *self
            .was_reset
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Aborts the connection, so that the server does not take the data so far for complete.
    fn abort(&self) {
        // Closing the socket then sends a reset instead of an ordinary end.
        if let Err(error) = sockopt::set_socket_linger(&self.stream, Some(Duration::ZERO)) {
            eprintln!("kiln-agent: cannot abort a connection to a server: {error}");
        }
    }
}

impl<'a> ToServer<'a> {
    /// Prepares the transfer.
    fn new(connection: &'a File, server: &'a Server) -> Self {
        Self {
            connection,
            server,
            waiting: Vec::new(),
            input: InputState::Open,
            is_host_gone: false,
        }
    }

    /// Transfers the data of the host, until both directions have ended. `ended` reports a closed
    /// pipe when `output`, the thread of the other direction, ends.
    fn transfer(
        mut self,
        ended: &PipeReader,
        output: ScopedJoinHandle<'_, Result<(), ServiceError>>,
    ) -> Result<Ending, ServiceError> {
        let mut output = Some(output);
        while output.is_some() || self.input == InputState::Open || !self.waiting.is_empty() {
            let ended = output.is_some().then_some(ended);
            let event = self.wait(ended).map_err(|error| {
                self.server.abort();
                ServiceError::refused("wait for the server", &error)
            })?;
            match event {
                Some(Event::OutputEnded) => {
                    let result = output.take().map_or(Ok(Ok(())), ScopedJoinHandle::join);
                    match result.unwrap_or_else(|panic| resume_unwind(panic)) {
                        // The host does not read any more. Its own data may still be complete.
                        Ok(()) | Err(ServiceError::Connection(_)) => {}
                        // The host receives the reason, although it may still be sending data.
                        Err(error) => return Err(error),
                    }
                }
                Some(Event::HostGone) => self.is_host_gone = true,
                Some(Event::Message) => self.receive()?,
                Some(Event::Writable) => self.feed(),
                None => {
                    self.server.abort();
                    return Err(ServiceError::HostGone);
                }
            }
        }
        Ok(Ending::Exited(0))
    }

    /// Waits for the next event. Returns `None` if the server does not accept the remaining data of
    /// a host that has closed its connection.
    fn wait(&self, ended: Option<&PipeReader>) -> io::Result<Option<Event>> {
        let stream = &self.server.stream;
        // The end of the output comes first, because the host may send data without a pause.
        let mut sources = Vec::new();
        sources.extend(ended.map(|pipe| (Event::OutputEnded, PollFd::new(pipe, PollFlags::IN))));
        if self.waiting.is_empty() {
            let any = PollFlags::IN | PollFlags::RDHUP;
            sources.push((Event::Message, PollFd::new(self.connection, any)));
        } else {
            sources.push((Event::Writable, PollFd::new(stream, PollFlags::OUT)));
            if !self.is_host_gone {
                let gone = PollFd::new(self.connection, PollFlags::RDHUP);
                sources.push((Event::HostGone, gone));
            }
        }
        let (events, mut files): (Vec<_>, Vec<_>) = sources.into_iter().unzip();
        let limit = Timespec::try_from(DELIVERY_TIMEOUT).ok();
        let limit = limit.filter(|_| self.is_host_gone);
        loop {
            match poll(&mut files, limit.as_ref()) {
                Ok(0) => return Ok(None),
                Ok(_) => break,
                Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
        let ready = files.iter().position(|file| !file.revents().is_empty());
        Ok(ready.and_then(|index| events.get(index).copied()))
    }

    /// Processes the next message from the host.
    fn receive(&mut self) -> Result<(), ServiceError> {
        match FromHost::read(&mut &*self.connection) {
            Ok(Some(FromHost::Input(bytes))) if bytes.is_empty() => {
                self.input = InputState::Ended;
                // This call fails only if the server has closed the connection.
                let _ = self.server.stream.shutdown(Shutdown::Write);
                Ok(())
            }
            Ok(Some(FromHost::Input(bytes))) => {
                if self.input == InputState::Open {
                    self.waiting = bytes;
                    self.feed();
                }
                Ok(())
            }
            Ok(Some(_)) => {
                self.server.abort();
                let message = "unexpected message for a connection to a server";
                Err(ServiceError::new(Reason::InvalidRequest, message))
            }
            Ok(None) | Err(ProtocolError::Interrupted(_)) => {
                // The host program was killed, or its connection to a remote host was lost.
                if self.input == InputState::Open {
                    self.server.abort();
                }
                Err(ServiceError::HostGone)
            }
            Err(error) => {
                self.server.abort();
                Err(error.into())
            }
        }
    }

    /// Writes data to the server, as far as possible without waiting.
    fn feed(&mut self) {
        while !self.waiting.is_empty() {
            match self.server.write(&self.waiting) {
                Ok(count) => drop(self.waiting.drain(..count)),
                Err(Errno::WOULDBLOCK) => return,
                Err(Errno::INTR) => {}
                // The server has closed the connection, but the host may not have read all of its
                // data yet.
                Err(_) => {
                    self.waiting.clear();
                    self.input = InputState::Discarded;
                }
            }
        }
    }
}

/// Returns the error for a connection that the server has aborted.
fn reset() -> ServiceError {
    let message = "the server has reset the connection";
    ServiceError::new(Reason::ConnectionReset, message)
}

#[cfg(test)]
mod tests;
