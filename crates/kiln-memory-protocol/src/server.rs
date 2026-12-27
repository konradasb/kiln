//! A memory server for tests, without timeouts and without checks of the client.

use std::fs::File;
use std::io::{self, ErrorKind};
use std::ops::{Deref, DerefMut};
use std::os::fd::OwnedFd;
use std::path::Path;

use kiln_message_socket::{Listener, Peer};

use crate::{KilnMessage, PIECE_SIZE, Part, ServerMessage, VERSION};

/// A listening memory server.
#[derive(Debug)]
pub struct MemoryServer(Listener);

/// The connection to one VM.
#[derive(Debug)]
pub struct Client(Peer<ServerMessage, KilnMessage>);

impl MemoryServer {
    /// Creates a socket at a path that does not exist, and listens on it.
    ///
    /// # Errors
    ///
    /// Fails if the socket cannot be created.
    pub fn listen(path: &Path) -> io::Result<Self> {
        Listener::new(path).map(Self)
    }

    /// Waits for the connection of a VM.
    ///
    /// # Errors
    ///
    /// Fails if the process has too many open files.
    pub fn accept(&self) -> io::Result<Client> {
        self.0.accept().map(Client::from)
    }
}

impl Client {
    /// Waits for `hello`, and answers with `welcome`.
    ///
    /// # Errors
    ///
    /// Fails if the first message has a different type, or the connection is closed.
    pub fn greet(&mut self) -> io::Result<KilnMessage> {
        let hello = self.receive()?.ok_or(ErrorKind::UnexpectedEof)?;
        if !matches!(hello, KilnMessage::Hello { .. }) {
            return Err(ErrorKind::InvalidData.into());
        }
        self.send(&ServerMessage::Welcome { version: VERSION }, None)?;
        Ok(hello)
    }

    /// Performs the handshake, and serves all requests from the file `memory` of a snapshot. Each
    /// reply contains the whole pieces around the requested range. Returns all messages that the VM
    /// has sent after `hello`.
    ///
    /// # Errors
    ///
    /// Fails if the VM sends an invalid message, or a reply cannot be sent.
    pub fn serve(&mut self, memory: &File) -> io::Result<Vec<KilnMessage>> {
        self.greet()?;
        let end = memory.metadata()?.len();
        let mut said = Vec::new();
        let mut id = 0;
        while let Some(message) = self.receive()? {
            if let KilnMessage::Want(Part { position, size }) = message {
                let last = position.saturating_add(size).min(end);
                let start = (position / PIECE_SIZE).saturating_mul(PIECE_SIZE);
                let after = last
                    .div_ceil(PIECE_SIZE)
                    .saturating_mul(PIECE_SIZE)
                    .min(end);
                id += 1;
                let provide = ServerMessage::Provide {
                    id,
                    position: start,
                    size: after.saturating_sub(start),
                    offset: start,
                };
                self.send(&provide, Some(memory))?;
            }
            said.push(message);
        }
        Ok(said)
    }
}

/// Wraps an existing connection.
impl From<OwnedFd> for Client {
    fn from(socket: OwnedFd) -> Self {
        Self(Peer::from(socket))
    }
}

impl Deref for Client {
    type Target = Peer<ServerMessage, KilnMessage>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for Client {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
