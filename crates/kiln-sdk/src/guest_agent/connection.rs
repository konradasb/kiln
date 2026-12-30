//! TCP connections to servers in the guest, through the guest agent.
//!
//! The agent connects to the loopback address, so the guest needs no network card, and the server
//! does not have to listen on a vsock port. The data travels in messages, and an empty message
//! marks the end of a direction. A lost connection therefore never looks like the end of the data.

use std::io::{self, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use kiln_agent_protocol::{
    FromGuest, FromHost, MAX_CONTENT_SIZE, MessageReader, PORT, ProtocolError, Reason, Request,
};
use kiln_unix_socket::{BlockingReader, end_connection};

use super::{AgentError, GuestAgent};
use crate::timed_stream::{Limits, TimedStream, deadline_after};
use crate::vsock::VsockError;

/// The time to wait for the end of the data to be accepted when a connection is closed.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(10);

/// The interval between two attempts while no program listens on the port.
const INTERVAL: Duration = Duration::from_millis(20);

/// A connection to a TCP server in a guest, from [`GuestAgent::connect`].
///
/// The type corresponds to [`TcpStream`](std::net::TcpStream). A shared reference also implements
/// [`Read`] and [`Write`], so one thread can read while another one writes.
///
/// [`shutdown`](Self::shutdown) with [`Shutdown::Write`] ends the data for the server, which can
/// still respond. Dropping the connection ends the data as well, and waits up to 10 seconds if the
/// server is slow to accept it. If the connection breaks before that, the server gets an error
/// instead of the end of the data. Likewise, a read returns zero bytes only if the server has sent
/// all its data.
#[derive(Debug)]
pub struct GuestConnection {
    /// The connection to the agent.
    stream: UnixStream,
    /// The state of the data from the server.
    incoming: Mutex<Incoming>,
    /// The state of the data for the server.
    outgoing: Mutex<Outgoing>,
}

/// The data from the server.
#[derive(Debug, Default)]
struct Incoming {
    /// The reader, which keeps the received part of a message after a timeout.
    reader: MessageReader,
    /// The content of the last message.
    content: Vec<u8>,
    /// The number of bytes of `content` that the caller has already received.
    consumed: usize,
    /// Whether the server has sent all its data.
    has_ended: bool,
}

/// The data for the server.
#[derive(Debug, Default)]
struct Outgoing {
    /// The rest of a message, which the connection has not accepted yet.
    unsent: Vec<u8>,
    /// Whether the caller has ended the data.
    has_ended: bool,
}

impl GuestAgent {
    /// Connects to a TCP port on the loopback address of the guest.
    ///
    /// The function waits until the agent is ready and a program listens on the port, up to the
    /// time limit from [`with_timeout`](Self::with_timeout). The guest needs no network card, but
    /// its loopback interface must be up.
    ///
    /// ```no_run
    /// use std::io::{Read, Write};
    /// use std::path::Path;
    /// use kiln_sdk::GuestAgent;
    ///
    /// let agent = GuestAgent::new(Path::new("/run/web.vsock"));
    /// let mut connection = agent.connect(8080)?;
    /// connection.write_all(b"GET / HTTP/1.0\r\n\r\n")?;
    /// let mut response = String::new();
    /// connection.read_to_string(&mut response)?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Fails if the agent is not ready or the port is closed until the end of the time limit. Fails
    /// at once for port 0, which cannot be open, and with [`AgentError::TooOld`] if the agent does
    /// not support connections.
    pub fn connect(&self, port: u16) -> Result<GuestConnection, AgentError> {
        let deadline = deadline_after(self.timeout);
        let has_time = |needed| deadline.is_none_or(|deadline| Instant::now() + needed < deadline);
        let mut closed = None;
        loop {
            match self.connect_once(port, deadline) {
                Err(error @ AgentError::PortClosed { .. }) if port != 0 && has_time(INTERVAL) => {
                    closed = Some(error);
                    thread::sleep(INTERVAL);
                }
                // An earlier refusal is more informative than a timeout in any later step.
                Err(error) if !has_time(Duration::ZERO) => return Err(closed.unwrap_or(error)),
                result => return result,
            }
        }
    }

    /// Attempts a single connection.
    fn connect_once(
        &self,
        port: u16,
        deadline: Option<Instant>,
    ) -> Result<GuestConnection, AgentError> {
        let remaining = deadline.map_or(self.timeout, |deadline| {
            deadline.saturating_duration_since(Instant::now())
        });
        let stream = self.vsock.connect(PORT, remaining)?;
        stream
            .set_nonblocking(true)
            .map_err(VsockError::Interrupted)?;
        let mut stream = TimedStream::new(stream, Limits::until(deadline));
        FromHost::Request(Request::Connect { port }).write(&mut stream)?;
        match FromGuest::read(&mut stream)? {
            Some(FromGuest::Connected) => {}
            Some(FromGuest::Refused(refusal)) => {
                return Err(match refusal.reason {
                    Reason::PortClosed => AgentError::PortClosed { port },
                    Reason::InvalidRequest => AgentError::TooOld {
                        operation: "connections to a port",
                        version: "0.4",
                    },
                    _ => AgentError::Refused(refusal),
                });
            }
            _ => return Err(AgentError::UnexpectedMessage),
        }
        Ok(GuestConnection {
            stream: stream.into_blocking().map_err(VsockError::Interrupted)?,
            incoming: Mutex::default(),
            outgoing: Mutex::default(),
        })
    }
}

impl GuestConnection {
    /// Ends one direction or both.
    ///
    /// [`Shutdown::Write`] ends the data for the server, and the server can still respond.
    /// [`Shutdown::Both`] also ends reads and writes of other threads. If another thread is just
    /// writing, the server gets an error instead of the end of the data. The function waits as long
    /// as the drop of a connection.
    ///
    /// # Errors
    ///
    /// Fails if the connection is broken.
    pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        match how {
            Shutdown::Read => self.stream.shutdown(Shutdown::Read),
            Shutdown::Write => lock(&self.outgoing).end(&self.stream),
            Shutdown::Both => {
                self.end_in_time();
                match self.stream.shutdown(Shutdown::Both) {
                    // macOS returns this error if the server has just closed the connection in
                    // response to the end of the data.
                    Err(error) if error.kind() == ErrorKind::NotConnected => Ok(()),
                    result => result,
                }
            }
        }
    }

    /// Ends the connection and all its reads and writes. The server gets an error instead of the
    /// end of the data, as after a reset of a TCP connection.
    ///
    /// # Errors
    ///
    /// Fails if the connection has already ended.
    pub fn abort(&self) -> io::Result<()> {
        end_connection(&self.stream)
    }

    /// Sets the time limit for each read, or removes it. After the limit, a read fails with
    /// [`ErrorKind::WouldBlock`], and can be repeated without loss of data.
    ///
    /// # Errors
    ///
    /// Fails if the duration is zero.
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.stream.set_read_timeout(timeout)
    }

    /// Sets the time limit for each write, or removes it. After the limit, a write fails with
    /// [`ErrorKind::WouldBlock`], and can be repeated.
    ///
    /// # Errors
    ///
    /// Fails if the duration is zero.
    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.stream.set_write_timeout(timeout)
    }

    /// Ends the data for the server, unless another thread is writing or the server does not accept
    /// the data in time. The server then gets an error, because it has not received everything.
    fn end_in_time(&self) {
        if let Ok(mut outgoing) = self.outgoing.try_lock()
            && self.stream.set_nonblocking(true).is_ok()
        {
            let limits = Limits::until(deadline_after(CLOSE_TIMEOUT));
            let _ = outgoing.end(TimedStream::new(&self.stream, limits));
        }
    }
}

impl Drop for GuestConnection {
    fn drop(&mut self) {
        self.end_in_time();
    }
}

impl Incoming {
    /// Reads data of the server. Returns zero after its end.
    fn read(&mut self, mut stream: impl Read, buffer: &mut [u8]) -> io::Result<usize> {
        while !buffer.is_empty() && !self.has_ended && self.consumed == self.content.len() {
            match self.reader.read(&mut stream).map_err(into_io_error)? {
                Some(FromGuest::Output(content)) => {
                    self.has_ended = content.is_empty();
                    self.content = content;
                    self.consumed = 0;
                }
                Some(FromGuest::Refused(refusal)) => {
                    let kind = match refusal.reason {
                        Reason::ConnectionReset => ErrorKind::ConnectionReset,
                        _ => ErrorKind::Other,
                    };
                    return Err(io::Error::new(kind, AgentError::Refused(refusal)));
                }
                None => return Err(ErrorKind::UnexpectedEof.into()),
                Some(_) => return Err(io::Error::other(AgentError::UnexpectedMessage)),
            }
        }
        let mut unread = self.content.get(self.consumed..).unwrap_or_default();
        let count = unread.read(buffer)?;
        self.consumed = self.consumed.saturating_add(count);
        Ok(count)
    }
}

impl Outgoing {
    /// Sends a part of `bytes`, at most one message, and returns its size.
    fn write(&mut self, mut stream: impl Write, bytes: &[u8]) -> io::Result<usize> {
        if self.has_ended {
            return Err(ErrorKind::BrokenPipe.into());
        }
        self.flush(&mut stream)?;
        let content = bytes.get(..MAX_CONTENT_SIZE).unwrap_or(bytes);
        // An empty message would end the data.
        if content.is_empty() {
            return Ok(0);
        }
        self.append(content)?;
        let size = self.unsent.len();
        match self.flush(stream) {
            Err(error) if error.kind() != ErrorKind::WouldBlock => Err(error),
            // The caller repeats the write, so the message must not be sent later as well.
            Err(error) if self.unsent.len() == size => {
                self.unsent.clear();
                Err(error)
            }
            // The next call sends the rest of a message that was sent in part.
            _ => Ok(content.len()),
        }
    }

    /// Ends the data.
    fn end(&mut self, stream: impl Write) -> io::Result<()> {
        if !self.has_ended {
            self.append(&[])?;
            self.has_ended = true;
        }
        self.flush(stream)
    }

    /// Adds a message to the unsent bytes.
    fn append(&mut self, content: &[u8]) -> io::Result<()> {
        let message = FromHost::Input(content.to_vec());
        message.write(&mut self.unsent).map_err(into_io_error)
    }

    /// Sends the unsent bytes.
    fn flush(&mut self, mut stream: impl Write) -> io::Result<()> {
        while !self.unsent.is_empty() {
            match stream.write(&self.unsent) {
                Ok(count) => drop(self.unsent.drain(..count)),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

impl Read for &GuestConnection {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        lock(&self.incoming).read(BlockingReader(&self.stream), buffer)
    }
}

impl Write for &GuestConnection {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        lock(&self.outgoing).write(&self.stream, bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        lock(&self.outgoing).flush(&self.stream)
    }
}

impl Read for GuestConnection {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        (&*self).read(buffer)
    }
}

impl Write for GuestConnection {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        (&*self).write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        (&*self).flush()
    }
}

/// Locks the state of a direction. A panic of another thread leaves it consistent, because it is
/// changed only after a successful system call.
fn lock<T>(state: &Mutex<T>) -> MutexGuard<'_, T> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Returns the I/O error of a connection, or wraps an error of the protocol in one.
fn into_io_error(error: ProtocolError) -> io::Error {
    match error {
        ProtocolError::Interrupted(error) => error,
        error => io::Error::other(AgentError::Broken(error)),
    }
}

#[cfg(test)]
mod tests;
