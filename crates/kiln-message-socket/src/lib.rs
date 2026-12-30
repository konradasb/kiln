//! Connections for JSON messages and open files to programs on the same host.
//!
//! A memory server and a disk server are external programs with separate protocols, but the same
//! transport: a Unix domain socket of the type `SOCK_SEQPACKET`. Each packet is one message, which
//! can carry an open file. Only the connection setup waits for the other program, so that one that
//! stops responding cannot block Kiln.
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
#![forbid(unsafe_code)]

mod connecting;
#[cfg(feature = "listener")]
mod listener;

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, ErrorKind, IoSliceMut};
use std::marker::PhantomData;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kiln_unix_socket::{is_temporary, receive_with_files, send_with_files};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::net::{RecvAncillaryBuffer, RecvFlags, ReturnFlags, recvmsg};
use serde::Serialize;
use serde::de::DeserializeOwned;
use thiserror::Error;

pub use connecting::{NotAConnection, adopt, connect, connect_now};
#[cfg(feature = "listener")]
pub use listener::{Listener, Peer};

/// The maximum size of a message, in bytes.
pub const MAX_MESSAGE_SIZE: usize = 64 << 10;

/// The maximum length of a displayed error message of the other program, in characters.
const MAX_DISPLAYED_LENGTH: usize = 500;

/// The error of a connection.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum MessageError {
    /// The other program has closed the connection.
    #[error("the connection was closed")]
    Closed,
    /// The other program sent an invalid message.
    #[error("invalid message: {0}")]
    Invalid(#[from] serde_json::Error),
    /// The other program sent a message with several files.
    #[error("a message with more than one file")]
    SeveralFiles,
    /// The connection failed.
    #[error("the connection failed: {0}")]
    Connection(io::Error),
}

/// The result of an attempt to send a message.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Sending {
    /// The message is in the socket buffer.
    Sent,
    /// The socket buffer is full. Another attempt can succeed after the event `POLLOUT`.
    Full,
    /// The other program has closed the connection. Its last messages can still be received.
    Closed,
}

/// A connection over which this process sends messages of the type `Sent`, and receives messages of
/// the type `Received`.
#[derive(Debug)]
pub struct MessageSocket<Sent, Received> {
    /// The non-blocking socket, which preserves message boundaries.
    socket: Arc<OwnedFd>,
    /// The unsent messages, oldest first.
    unsent: VecDeque<Sent>,
    /// The receive buffer.
    packet: Vec<u8>,
    /// The type of the received messages.
    received: PhantomData<fn() -> Received>,
}

impl<Sent: Serialize, Received: DeserializeOwned> MessageSocket<Sent, Received> {
    /// Returns a connection over a non-blocking socket, such as one from [`connect`],
    /// [`connect_now`] or [`adopt`].
    #[must_use]
    pub fn new(socket: OwnedFd) -> Self {
        Self {
            socket: Arc::new(socket),
            unsent: VecDeque::new(),
            packet: vec![0; MAX_MESSAGE_SIZE],
            received: PhantomData,
        }
    }

    /// Returns the socket, for registration with an event loop or for another process.
    #[must_use]
    pub fn socket(&self) -> Arc<OwnedFd> {
        Arc::clone(&self.socket)
    }

    /// Adds a message to the send queue.
    pub fn queue(&mut self, message: Sent) {
        self.unsent.push_back(message);
    }

    /// Returns the messages in the send queue.
    pub fn unsent(&self) -> impl Iterator<Item = &Sent> {
        self.unsent.iter()
    }

    /// Returns the socket events to wait for.
    #[must_use]
    pub fn awaited(&self) -> PollFlags {
        if self.unsent.is_empty() {
            PollFlags::IN
        } else {
            PollFlags::IN | PollFlags::OUT
        }
    }

    /// Sends messages until the socket buffer is full. If the other program has closed the
    /// connection, the unsent messages are dropped, and [`Self::receive`] returns its last messages
    /// first.
    ///
    /// # Errors
    ///
    /// Fails if the connection fails for another reason.
    pub fn flush(&mut self) -> Result<(), MessageError> {
        while let Some(message) = self.unsent.front() {
            match self.send_now(message, None)? {
                Sending::Sent => {}
                Sending::Full => break,
                Sending::Closed => {
                    self.unsent.clear();
                    break;
                }
            }
            self.unsent.pop_front();
        }
        Ok(())
    }

    /// Attempts to send a message, optionally with a file. The message precedes those in the send
    /// queue.
    ///
    /// # Errors
    ///
    /// Fails if the connection fails for a reason other than its end.
    pub fn send_now(
        &self,
        message: &Sent,
        file: Option<BorrowedFd<'_>>,
    ) -> Result<Sending, MessageError> {
        let packet = serde_json::to_vec(message)?;
        match send_with_files(&*self.socket, &packet, file.as_slice()) {
            Ok(_) => Ok(Sending::Sent),
            Err(error) if is_temporary(&error) => Ok(Sending::Full),
            Err(error) if is_closed(&error) => Ok(Sending::Closed),
            Err(error) => Err(MessageError::Connection(error)),
        }
    }

    /// Sends all messages, if the other program receives them within this time.
    pub fn flush_within(&mut self, time: Duration) {
        let started = Instant::now();
        while self.flush().is_ok() && !self.unsent.is_empty() {
            let rest = time.saturating_sub(started.elapsed());
            let Ok(rest) = Timespec::try_from(rest) else {
                return;
            };
            let mut files = [PollFd::new(&*self.socket, PollFlags::OUT)];
            if poll(&mut files, Some(&rest)) == Ok(0) {
                return;
            }
        }
    }

    /// Waits until a message has arrived or the connection has ended, at most for this time.
    /// Returns whether [`Self::receive`] has a result.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot wait for the socket.
    pub fn wait_within(&self, time: Duration) -> io::Result<bool> {
        let started = Instant::now();
        loop {
            let rest = time.saturating_sub(started.elapsed());
            let mut files = [PollFd::new(&*self.socket, PollFlags::IN)];
            // A time that exceeds the maximum of Linux is treated as unlimited.
            match poll(&mut files, Timespec::try_from(rest).ok().as_ref()) {
                Ok(count) => return Ok(count > 0),
                Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Returns the next message and its file, if one has arrived.
    ///
    /// # Errors
    ///
    /// Fails if the connection is closed, or if the packet is not a valid message.
    pub fn receive(&mut self) -> Result<Option<(Received, Option<File>)>, MessageError> {
        let mut files = Vec::new();
        let receive = |socket: &_, packet: &mut _| receive_with_files(socket, packet, &mut files);
        let Some(message) = self.receive_by(receive)? else {
            return Ok(None);
        };
        let file = files.pop().map(File::from);
        if !files.is_empty() {
            return Err(MessageError::SeveralFiles);
        }
        Ok(Some((message, file)))
    }

    /// Returns the next message, if one has arrived. Unlike with [`Self::receive`], the kernel does
    /// not open any files of the message. An untrusted program can therefore not use up the open
    /// files of this process.
    ///
    /// # Errors
    ///
    /// Fails if the connection is closed, or if the packet is not a valid message.
    pub fn receive_without_files(&mut self) -> Result<Option<Received>, MessageError> {
        self.receive_by(receive_packet)
    }

    /// Returns the next message, if one has arrived. `receive` reads a packet from the socket, and
    /// returns its size.
    fn receive_by(
        &mut self,
        mut receive: impl FnMut(&OwnedFd, &mut [u8]) -> io::Result<usize>,
    ) -> Result<Option<Received>, MessageError> {
        let mut receive = || receive(&self.socket, &mut self.packet);
        let received = match receive() {
            // Linux first reports once that the connection was closed with unread data, and then
            // returns the last messages.
            Err(error) if is_closed(&error) => receive(),
            received => received,
        };
        let size = match received {
            Ok(0) => return Err(MessageError::Closed),
            Ok(size) => size,
            Err(error) if is_temporary(&error) => return Ok(None),
            Err(error) if is_closed(&error) => return Err(MessageError::Closed),
            Err(error) => return Err(MessageError::Connection(error)),
        };
        let packet = self.packet.get(..size).unwrap_or_default();
        Ok(Some(serde_json::from_slice(packet)?))
    }
}

impl<Sent, Received> AsFd for MessageSocket<Sent, Received> {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.socket.as_fd()
    }
}

/// Reads a packet into `packet`, and returns its size. The kernel closes the attached files without
/// opening them in this process.
fn receive_packet(socket: &OwnedFd, packet: &mut [u8]) -> io::Result<usize> {
    let mut packet = [IoSliceMut::new(packet)];
    let mut no_files = RecvAncillaryBuffer::default();
    let received = recvmsg(socket, &mut packet, &mut no_files, RecvFlags::empty())?;
    if received.flags.contains(ReturnFlags::TRUNC) {
        let message = "the packet exceeds the maximum size";
        return Err(io::Error::new(ErrorKind::InvalidData, message));
    }
    Ok(received.bytes)
}

/// Returns an error message of the other program for display. The message can reach a terminal, so
/// control characters become spaces. A long message is truncated.
#[must_use]
pub fn displayable(message: &str) -> String {
    let characters = message.chars().take(MAX_DISPLAYED_LENGTH);
    let readable = characters.map(|character| {
        if character.is_control() {
            ' '
        } else {
            character
        }
    });
    readable.collect()
}

/// Returns whether the other program has closed the connection.
fn is_closed(error: &io::Error) -> bool {
    let kind = error.kind();
    matches!(kind, ErrorKind::BrokenPipe | ErrorKind::ConnectionReset)
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests;
