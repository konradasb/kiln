//! Relay between an upgraded TLS connection, such as a console, and a Unix socket.
//!
//! The user of a console waits for it together with other files, such as a terminal, and reads and
//! writes it from different threads. The same applies to a connection to a program in the guest. A
//! TLS connection supports neither: decrypted output can be in its buffer while the TCP socket has
//! nothing to read, and both directions share one state. Therefore a thread relays the bytes, and
//! the user gets one end of a pair of Unix sockets.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::os::unix::net::UnixStream;
use std::thread;
use std::time::{Duration, Instant};

use kiln_unix_socket::{has_hung_up, is_temporary};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustls::ClientConnection;

use super::remote::TlsStream;

/// The number of bytes that are moved at once, which is the size of a TLS record.
const PIECE_SIZE: usize = 16 << 10;

/// The time for the host to accept more input after the user has closed the socket, and then to
/// close the connection.
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(10);

/// The interval between checks whether the user has closed the socket after its writing half. Linux
/// reports this at once, but macOS only to a program that waits for the socket to accept data.
const CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// An upgraded TLS connection, and the Unix socket that stands for it.
struct TlsRelay {
    /// The TLS state.
    tls: ClientConnection,
    /// The TCP connection to the host.
    network: TcpStream,
    /// The relay's end of the pair of sockets.
    user: UnixStream,
    /// Data for the user that the user has not accepted yet.
    output: Vec<u8>,
    /// The state of the input.
    input: Input,
    /// The state of the output.
    output_state: OutputState,
}

/// The data from the user.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Input {
    /// The user can write more.
    Open,
    /// The user has closed the socket, or its writing half.
    Closed,
}

/// The data for the user.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum OutputState {
    /// The user can read more.
    Open,
    /// The user has closed the socket. The host still receives the input from before.
    Closed,
}

/// The result of an attempt to move bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Progress {
    /// Something was moved, so there may be more.
    Made,
    /// Nothing can be moved until a socket is ready.
    Blocked,
    /// The connection has ended, and the user has all its data.
    Ended,
}

/// Starts a relay, and returns the user's end. The relay ends with the TLS connection, or once the
/// user has closed that end and the host has received the input.
pub(super) fn start(stream: TlsStream) -> io::Result<UnixStream> {
    let (user, relay_end) = UnixStream::pair()?;
    relay_end.set_nonblocking(true)?;
    let relay = TlsRelay {
        tls: stream.conn,
        network: stream.sock.into_inner(),
        user: relay_end,
        output: Vec::new(),
        input: Input::Open,
        output_state: OutputState::Open,
    };
    let thread = thread::Builder::new().name("kiln-relay".to_owned());
    thread.spawn(move || relay.run())?;
    Ok(user)
}

impl TlsRelay {
    /// Relays until one side ends. An error of one side ends the other, as it would without TLS.
    fn run(mut self) {
        loop {
            let progress = match self.advance() {
                Ok(Progress::Blocked) => self.wait(),
                result => result,
            };
            if !matches!(progress, Ok(Progress::Made)) {
                break;
            }
        }
        if self.is_abandoned() && !self.tls.wants_write() {
            // The connection ends in any case.
            let _ = self.end_input();
        }
        // Tells the host at once, whatever output is still in the buffers.
        let _ = self.network.shutdown(Shutdown::Both);
    }

    /// Returns whether the user has closed the socket, and all its input is encrypted.
    fn is_abandoned(&self) -> bool {
        self.output_state == OutputState::Closed && self.input == Input::Closed
    }

    /// Closes the stream to the host, and discards output until the host closes the connection. If
    /// output arrived after a complete close, the kernel would reset the connection, and the host
    /// could lose the last input.
    fn end_input(&mut self) -> io::Result<()> {
        self.network.shutdown(Shutdown::Write)?;
        self.network.set_nonblocking(false)?;
        let started = Instant::now();
        loop {
            let remaining = DELIVERY_TIMEOUT.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return Ok(());
            }
            self.network.set_read_timeout(Some(remaining))?;
            match self.network.read(&mut [0; PIECE_SIZE]) {
                Ok(0) => return Ok(()),
                Err(error) if !is_temporary(&error) => return Err(error),
                _ => {}
            }
        }
    }

    /// Moves what can be moved without waiting, once in each direction.
    fn advance(&mut self) -> io::Result<Progress> {
        let is_abandoned = self.is_abandoned();
        let received = self.receive_output()?;
        if received == Progress::Ended || is_abandoned && !self.tls.wants_write() {
            return Ok(Progress::Ended);
        }
        let steps = [received, self.print_output(), self.read_input()?];
        let sent = self.send_input()?;
        Ok(
            if steps.contains(&Progress::Made) || sent == Progress::Made {
                Progress::Made
            } else {
                Progress::Blocked
            },
        )
    }

    /// Decrypts output, once the user has accepted all earlier output.
    fn receive_output(&mut self) -> io::Result<Progress> {
        if !self.output.is_empty() || self.output_state == OutputState::Closed {
            return Ok(Progress::Blocked);
        }
        let mut piece = [0; PIECE_SIZE];
        match self.tls.reader().read(&mut piece) {
            Ok(0) => return Ok(Progress::Ended),
            Ok(count) => {
                self.output.extend(piece.iter().take(count));
                return Ok(Progress::Made);
            }
            Err(error) if is_temporary(&error) => {}
            Err(error) => return Err(error),
        }
        match self.tls.read_tls(&mut self.network) {
            // After this, the reader tells a proper end from a lost connection.
            Ok(_) => {
                let processed = self.tls.process_new_packets();
                processed.map_err(io::Error::other)?;
                Ok(Progress::Made)
            }
            Err(error) if is_temporary(&error) => Ok(Progress::Blocked),
            Err(error) => Err(error),
        }
    }

    /// Passes output to the user.
    fn print_output(&mut self) -> Progress {
        if self.output.is_empty() {
            return Progress::Blocked;
        }
        match self.user.write(&self.output) {
            Ok(count) => {
                self.output.drain(..count);
                Progress::Made
            }
            Err(error) if is_temporary(&error) => Progress::Blocked,
            Err(_) => {
                self.output.clear();
                self.output_state = OutputState::Closed;
                Progress::Made
            }
        }
    }

    /// Encrypts input, once the network has accepted all earlier input.
    fn read_input(&mut self) -> io::Result<Progress> {
        if self.input == Input::Closed || self.tls.wants_write() {
            return Ok(Progress::Blocked);
        }
        let mut piece = [0; PIECE_SIZE];
        match self.user.read(&mut piece) {
            Ok(0) => {
                self.input = Input::Closed;
                self.tls.send_close_notify();
            }
            Ok(count) => {
                let input = piece.get(..count).unwrap_or_default();
                self.tls.writer().write_all(input)?;
            }
            Err(error) if is_temporary(&error) => return Ok(Progress::Blocked),
            // Linux reports this instead of the end if the user has not read all output.
            Err(error) if error.kind() == ErrorKind::ConnectionReset => {
                self.input = Input::Closed;
                self.tls.send_close_notify();
            }
            Err(error) => return Err(error),
        }
        Ok(Progress::Made)
    }

    /// Sends encrypted input.
    fn send_input(&mut self) -> io::Result<Progress> {
        if !self.tls.wants_write() {
            return Ok(Progress::Blocked);
        }
        match self.tls.write_tls(&mut self.network) {
            Ok(_) => Ok(Progress::Made),
            Err(error) if is_temporary(&error) => Ok(Progress::Blocked),
            Err(error) => Err(error),
        }
    }

    /// Waits until a socket is ready, or until the next check whether the user has left.
    fn wait(&mut self) -> io::Result<Progress> {
        let is_open = self.output_state == OutputState::Open;
        let is_half_closed = is_open && self.input == Input::Closed;
        // The user has closed the socket, and not only its writing half.
        if is_half_closed && has_hung_up(&self.user) {
            self.output.clear();
            self.output_state = OutputState::Closed;
            return Ok(Progress::Made);
        }
        let mut network = PollFlags::empty();
        network.set(PollFlags::IN, is_open && self.output.is_empty());
        network.set(PollFlags::OUT, self.tls.wants_write());
        let mut user = PollFlags::empty();
        let accepts_input = self.input == Input::Open && !self.tls.wants_write();
        user.set(PollFlags::IN, accepts_input);
        user.set(PollFlags::OUT, !self.output.is_empty());
        // `poll` reports a broken connection even if it is not asked for any event. The relay
        // finds that out for the network after the user has accepted the output.
        let mut files = Vec::new();
        if is_open || accepts_input {
            files.push(PollFd::new(&self.user, user));
        }
        if !network.is_empty() {
            files.push(PollFd::new(&self.network, network));
        }
        let limit = match (is_open, is_half_closed) {
            (false, _) => Some(DELIVERY_TIMEOUT),
            (true, true) => Some(CHECK_INTERVAL),
            (true, false) => None,
        };
        let limit = limit.map(Timespec::try_from).transpose();
        match poll(&mut files, limit.map_err(io::Error::other)?.as_ref()) {
            Ok(0) if !is_open => Ok(Progress::Ended),
            Ok(_) | Err(Errno::INTR) => Ok(Progress::Made),
            Err(error) => Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests;
