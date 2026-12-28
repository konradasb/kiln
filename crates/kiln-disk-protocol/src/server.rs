//! A disk server for tests, without checks of the client.

use std::fs::File;
use std::io::{self, ErrorKind};
use std::ops::{Deref, DerefMut};
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::path::Path;

use kiln_message_socket::{Listener, Peer};

use crate::{KilnMessage, Part, Pieces, ServerMessage, VERSION};

/// A listening disk server.
#[derive(Debug)]
pub struct DiskServer(Listener);

/// The connection to one VM.
#[derive(Debug)]
pub struct Client(Peer<ServerMessage, KilnMessage>);

impl DiskServer {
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
    /// Waits for `hello`. Returns the name of the image, which is untrusted.
    ///
    /// # Errors
    ///
    /// Fails if the first message has a different type, or the connection is closed.
    pub fn hello(&mut self) -> io::Result<String> {
        let hello = self.receive()?.ok_or(ErrorKind::UnexpectedEof)?;
        let KilnMessage::Hello { image, .. } = hello else {
            return Err(ErrorKind::InvalidData.into());
        };
        Ok(image)
    }

    /// Answers `hello` with `welcome` and the cache file.
    ///
    /// # Errors
    ///
    /// Fails if the connection is closed.
    pub fn welcome(&mut self, pieces: Pieces, cache: &File) -> io::Result<()> {
        let welcome = ServerMessage::Welcome {
            version: VERSION,
            disk_bytes: pieces.disk_size(),
            piece_bytes: pieces.piece_size(),
        };
        self.send(&welcome, Some(cache))
    }

    /// Waits for `hello`, and answers with `welcome` and the cache file. Returns the name of the
    /// image.
    ///
    /// # Errors
    ///
    /// Fails if the first message has a different type, or the connection is closed.
    pub fn greet(&mut self, pieces: Pieces, cache: &File) -> io::Result<String> {
        let image = self.hello()?;
        self.welcome(pieces, cache)?;
        Ok(image)
    }

    /// Offers `cache`, which is initially empty, and copies each wanted range from `image`, until
    /// the client closes the connection. Returns the wanted ranges.
    ///
    /// # Errors
    ///
    /// Fails if a message is invalid, or if a file cannot be read or written.
    pub fn serve(&mut self, image: &File, cache: &File, piece_size: u64) -> io::Result<Vec<Part>> {
        let pieces = Pieces::new(image.metadata()?.len(), piece_size).map_err(io::Error::other)?;
        self.greet(pieces, cache)?;
        self.answer_wants(image, cache)
    }

    /// Does the same as [`Self::serve`] after `welcome`.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::serve`].
    pub fn answer_wants(&mut self, image: &File, cache: &File) -> io::Result<Vec<Part>> {
        let mut wanted = Vec::new();
        while let Some(message) = self.receive()? {
            let KilnMessage::Want(part) = message else {
                return Err(ErrorKind::InvalidData.into());
            };
            let size = usize::try_from(part.size).map_err(io::Error::other)?;
            let mut content = vec![0; size];
            image.read_exact_at(&mut content, part.position)?;
            cache.write_all_at(&content, part.position)?;
            // Kiln may have closed the connection.
            let _ = self.send(&ServerMessage::Ready(part), None);
            wanted.push(part);
        }
        Ok(wanted)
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
