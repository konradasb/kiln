//! A memory server for tests, without timeouts and without checks of the client.

use std::fs::{File, Metadata};
use std::io::{self, ErrorKind};
use std::ops::{Deref, DerefMut};
use std::os::fd::OwnedFd;
use std::os::linux::fs::MetadataExt;
use std::path::Path;

use kiln_message_socket::{Listener, Peer};

use crate::{
    FIRST_VERSION, KilnMessage, MemoryIdentity, PIECE_SIZE, Part, RECONNECTION_VERSION,
    ServerMessage,
};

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
    /// Waits for `hello`, and selects the first version of the protocol. The VM does not survive
    /// the end of this connection.
    ///
    /// # Errors
    ///
    /// Fails if the first message has a different type, or the connection is closed.
    pub fn greet(&mut self) -> io::Result<KilnMessage> {
        self.welcome(None)
    }

    /// Waits for `hello`, and selects the version with reconnections if the VM supports it. After a
    /// restart, the next server must use the same identity.
    ///
    /// # Errors
    ///
    /// Fails if the first message has a different type, or the connection is closed.
    pub fn greet_as(&mut self, memory: MemoryIdentity) -> io::Result<KilnMessage> {
        self.welcome(Some(memory))
    }

    /// Waits for `hello`, and answers with `welcome`.
    fn welcome(&mut self, memory: Option<MemoryIdentity>) -> io::Result<KilnMessage> {
        let hello = self.receive()?.ok_or(ErrorKind::UnexpectedEof)?;
        let KilnMessage::Hello { versions, .. } = &hello else {
            return Err(ErrorKind::InvalidData.into());
        };
        let memory = memory.filter(|_| versions.contains(&RECONNECTION_VERSION));
        let version = if memory.is_some() {
            RECONNECTION_VERSION
        } else {
            FIRST_VERSION
        };
        self.send(&ServerMessage::Welcome { version, memory }, None)?;
        Ok(hello)
    }

    /// Performs the handshake, and serves all requests from the file `memory` of a snapshot. Each
    /// reply contains the whole pieces around the requested range. Returns all messages that the VM
    /// has sent after `hello`.
    ///
    /// The VM accepts another server only with the same unchanged file.
    ///
    /// # Errors
    ///
    /// Fails if the VM sends an invalid message, or a reply cannot be sent.
    pub fn serve(&mut self, memory: &File) -> io::Result<Vec<KilnMessage>> {
        self.serve_while(|| true, memory)
    }

    /// Like [`Self::serve`], but returns at the first request for which `can_answer` returns
    /// `false`. The VM then waits for another server.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::serve`].
    pub fn serve_while(
        &mut self,
        mut can_answer: impl FnMut() -> bool,
        memory: &File,
    ) -> io::Result<Vec<KilnMessage>> {
        let metadata = memory.metadata()?;
        self.greet_as(identity_of(&metadata))?;
        let end = metadata.len();
        let mut said = Vec::new();
        let mut id = 0;
        while let Some(message) = self.receive()? {
            if let KilnMessage::Want(Part { position, size }) = message {
                if !can_answer() {
                    said.push(message);
                    break;
                }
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

/// Returns the identity of the memory in a file, which also changes with its content.
fn identity_of(metadata: &Metadata) -> MemoryIdentity {
    let (device, inode) = (metadata.st_dev(), metadata.st_ino());
    let (seconds, nanoseconds) = (metadata.st_mtime(), metadata.st_mtime_nsec());
    MemoryIdentity {
        memory_bytes: metadata.len(),
        identity: format!("{device}:{inode}:{seconds}.{nanoseconds:09}"),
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
