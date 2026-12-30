//! The listening side of a connection, for tests and examples. It has no timeouts, and blocks until
//! a message arrives. A signal does not end a wait, as in the standard library.

use std::fs::File;
use std::io::{self, ErrorKind};
use std::marker::PhantomData;
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;

use kiln_unix_socket::send_with_files;
use rustix::io::retry_on_intr;
use rustix::net::{
    AddressFamily, SocketAddrUnix, SocketFlags, SocketType, accept_with, bind, listen, socket_with,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::{MAX_MESSAGE_SIZE, receive_packet};

/// A listening socket.
#[derive(Debug)]
pub struct Listener(OwnedFd);

/// A connection to Kiln, over which this process sends messages of the type `Sent`, and receives
/// messages of the type `Received`.
#[derive(Debug)]
pub struct Peer<Sent, Received> {
    /// The connection.
    socket: OwnedFd,
    /// The types of the messages.
    messages: PhantomData<fn(Sent) -> Received>,
}

impl Listener {
    /// Creates a socket at a path that does not exist, and listens on it.
    ///
    /// # Errors
    ///
    /// Fails if the socket cannot be created.
    pub fn new(path: &Path) -> io::Result<Self> {
        let (family, kind) = (AddressFamily::UNIX, SocketType::SEQPACKET);
        let socket = socket_with(family, kind, SocketFlags::CLOEXEC, None)?;
        bind(&socket, &SocketAddrUnix::new(path)?)?;
        listen(&socket, 16)?;
        Ok(Self(socket))
    }

    /// Waits for a connection.
    ///
    /// # Errors
    ///
    /// Fails if the process has too many open files.
    pub fn accept(&self) -> io::Result<OwnedFd> {
        let accept = || accept_with(&self.0, SocketFlags::CLOEXEC);
        Ok(retry_on_intr(accept)?)
    }
}

impl<Sent: Serialize, Received: DeserializeOwned> Peer<Sent, Received> {
    /// Waits for a message. Returns `None` if Kiln has closed the connection. Files of the
    /// message are closed.
    ///
    /// # Errors
    ///
    /// Fails if the packet is not a valid message.
    pub fn receive(&mut self) -> io::Result<Option<Received>> {
        let mut packet = vec![0; MAX_MESSAGE_SIZE];
        let size = loop {
            match receive_packet(&self.socket, &mut packet) {
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) if error.kind() == ErrorKind::ConnectionReset => break 0,
                size => break size?,
            }
        };
        let packet = packet.get(..size).filter(|packet| !packet.is_empty());
        Ok(packet.map(serde_json::from_slice).transpose()?)
    }

    /// Sends a message, optionally with a file.
    ///
    /// # Errors
    ///
    /// Fails if Kiln has closed the connection.
    pub fn send(&mut self, message: &Sent, file: Option<&File>) -> io::Result<()> {
        self.send_packet(&serde_json::to_vec(message)?, file)
    }

    /// Sends a packet with arbitrary content.
    ///
    /// # Errors
    ///
    /// Fails if Kiln has closed the connection.
    pub fn send_packet(&mut self, packet: &[u8], file: Option<&File>) -> io::Result<()> {
        let files: Vec<_> = file.iter().map(AsFd::as_fd).collect();
        send_with_files(&self.socket, packet, &files).map(drop)
    }
}

/// Wraps an existing connection.
impl<Sent, Received> From<OwnedFd> for Peer<Sent, Received> {
    fn from(socket: OwnedFd) -> Self {
        Self {
            socket,
            messages: PhantomData,
        }
    }
}
