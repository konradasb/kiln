//! Disk servers, which supply the images of disks.
//!
//! A VM can start before the image of its disk is on the host. The caller provides a
//! [`DiskSource`], which fetches one piece of the image:
//!
//! ```no_run
//! use std::fs::{self, OpenOptions};
//! use std::sync::Arc;
//!
//! use kiln_content_server::disk::{DiskSource, Image, ImageSettings, Server};
//! use kiln_content_server::{Cancellation, Listener, SourceError};
//!
//! /// An image in a directory that the hosts share. Each piece is a file.
//! struct SharedPieces;
//!
//! impl DiskSource for SharedPieces {
//!     fn fetch(&self, piece: u64, _: &Cancellation) -> Result<Vec<u8>, SourceError> {
//!         Ok(fs::read(format!("/shared/debian/{piece}"))?)
//!     }
//! }
//!
//! # fn main() -> Result<(), SourceError> {
//! let mut options = OpenOptions::new();
//! options.read(true).write(true).create(true).truncate(false);
//! let cache = options.open("/var/cache/debian.raw")?;
//! let settings = ImageSettings {
//!     read_ahead: 4,
//!     ..ImageSettings::new(4 << 30, 1 << 20)
//! };
//! let image = Image::new(cache, settings, Arc::new(SharedPieces))?;
//!
//! let server = Server::new(|name: &str, _: &Cancellation| match name {
//!     "debian" => Ok(image.clone()),
//!     _ => Err(format!("the image {name:?} does not exist").into()),
//! });
//! let stop = Cancellation::new()?;
//! // Another thread can call `stop.cancel()`.
//! server.serve(Listener::new("/run/disks.sock")?, &stop)?;
//! # Ok(())
//! # }
//! ```
//!
//! The `path` of a disk is then the path of the socket, and its `server.image` is the name of the
//! image.
//!
//! All VMs with the same [`Image`] share its cache file, so each piece is fetched once per host.
//! The pieces that a guest waits for have priority over those to prefetch.
//!
//! If a piece cannot be fetched, the read of the guest fails with an I/O error, and the next read
//! of the piece fetches it again. [`DiskSource::fetch`] should therefore retry as long as success
//! is possible within the timeout of the disk.
//!
//! A server can be restarted while VMs run. They connect to the new server, which must use the same
//! cache file.
//!
//! If the host loses writes to the cache file, for example because its file system is full, the
//! server ends all connections with this image, and refuses new ones. Stop the VMs, and remove the
//! file.

mod cache_file;
mod client;
mod image;
#[cfg(test)]
mod tests;

use std::fmt::{self, Debug, Formatter};
use std::io;
use std::num::NonZeroUsize;
use std::os::fd::{AsFd, OwnedFd};

use kiln_disk_protocol::{Failure, KilnMessage, ServerMessage, VERSION};
use kiln_message_socket::{MessageError, displayable};

pub use image::{DiskSource, Image, ImageError, ImageSettings};

use crate::cancellation::CancelOnDrop;
use crate::connection::{Connection, Event, failure_text};
use crate::{Cancellation, Listener, ServerError, SourceError};

/// The default number of connections for each process. One program can open the connections for the
/// disks of many VMs.
const DEFAULT_CONNECTIONS: NonZeroUsize = NonZeroUsize::new(256).unwrap();

/// The connection to a VM.
type VmConnection = Connection<ServerMessage, KilnMessage>;

/// A disk server.
#[derive(Clone)]
pub struct Server<Open> {
    /// Returns the image with a name.
    open: Open,
    /// The number of connections for each process.
    connections: NonZeroUsize,
}

impl<Open> Server<Open>
where
    Open: Fn(&str, &Cancellation) -> Result<Image, SourceError> + Send + Sync,
{
    /// Creates a server that calls `open` for the image of each disk, with the name from the field
    /// `server.image` of the disk. The name comes from the client, so check it before using it in a
    /// path. VMs that share a cache file must get clones of one [`Image`].
    ///
    /// An error prevents the start of the VM, which reports it. The cancellation happens when the
    /// VM or the server ends.
    pub fn new(open: Open) -> Self {
        Self {
            open,
            connections: DEFAULT_CONNECTIONS,
        }
    }

    /// Changes the maximum number of concurrent connections for each process, which is 256 by
    /// default. [`Self::serve`] refuses further ones, so that one VM process cannot use up the open
    /// files of the server.
    ///
    /// A VM has one connection for each disk, and one for each layer of a disk until the layer is
    /// complete. If the disk was added to a running VM, the program that added it opens the first
    /// connection, and one helper process opens all later ones of the VM and its forks. Increase
    /// the number if you need more.
    #[must_use]
    pub fn with_connections_per_process(mut self, connections: NonZeroUsize) -> Self {
        self.connections = connections;
        self
    }

    /// Provides all connecting VMs with their disks until `stop`. Then removes the socket, and
    /// returns after all connections have ended. The VMs continue to run, and connect to the next
    /// server at the same path.
    ///
    /// The errors of single VMs go to the log.
    ///
    /// # Errors
    ///
    /// Fails if the socket cannot accept connections. The connections end in this case too.
    pub fn serve(&self, listener: Listener, stop: &Cancellation) -> io::Result<()> {
        let serve = |connection, stop: &_| self.serve_connection(connection, stop);
        listener.serve_all(stop, self.connections, "provide the disk of a VM", serve)
    }

    /// Provides the VM at the other end of a connection with a disk. Returns after the VM has ended
    /// or `stop` has happened.
    ///
    /// # Errors
    ///
    /// Fails if the image cannot be opened, or if the VM violates the protocol.
    pub fn serve_connection(
        &self,
        connection: OwnedFd,
        stop: &Cancellation,
    ) -> Result<(), ServerError> {
        let mut connection = Connection::new(connection, stop)?;
        match self.converse(&mut connection, stop) {
            // The next server continues without the VM noticing.
            Err(ServerError::Stopped | ServerError::Connection(MessageError::Closed)) => Ok(()),
            Err(error) => {
                connection.finish(ServerMessage::Failed(Failure {
                    message: failure_text(&error),
                }));
                Err(error)
            }
            Ok(never) => match never {},
        }
    }

    /// Exchanges messages with a VM until the connection ends.
    fn converse(
        &self,
        connection: &mut VmConnection,
        stop: &Cancellation,
    ) -> Result<Never, ServerError> {
        let name = greeting(connection.first()?)?;
        let cancellation = CancelOnDrop(stop.child()?);
        let open = || (self.open)(&name, &cancellation.0);
        let image = connection.run_while_open(&cancellation.0, open)?;
        let pieces = image.pieces();
        let welcome = ServerMessage::Welcome {
            version: VERSION,
            disk_bytes: pieces.disk_size(),
            piece_bytes: pieces.piece_size(),
        };
        image.check()?;
        let file = image.open_for_vm().map_err(ServerError::Reopen)?;
        // From the welcome on, the fetches must not end with another VM.
        let client = image.attach(connection.signal())?;
        connection.send(&welcome, Some(file.as_fd()))?;
        // Kiln has its own descriptor now.
        drop(file);
        loop {
            image.check()?;
            while let Some(report) = client.next_report() {
                connection.send(&report, None)?;
            }
            // A new report raises the signal.
            match connection.next()? {
                Event::Signal => {}
                Event::Message(KilnMessage::Want(part)) => {
                    client.want(&pieces.numbers(part).ok_or(part)?);
                }
                Event::Message(KilnMessage::Hello { .. }) => return Err(ServerError::SecondHello),
                Event::Message(KilnMessage::Failed(failure)) => return Err(failed(&failure)),
            }
        }
    }
}

/// The result of a conversation that ends only with an error.
enum Never {}

/// Checks the first message, and returns the name of the image.
fn greeting(message: KilnMessage) -> Result<String, ServerError> {
    match message {
        KilnMessage::Hello { versions, image } if versions.contains(&VERSION) => Ok(image),
        KilnMessage::Hello { .. } => Err(ServerError::Version(VERSION)),
        KilnMessage::Failed(failure) => Err(failed(&failure)),
        KilnMessage::Want(_) => Err(ServerError::NotHello),
    }
}

/// Returns the error for a failure of Kiln.
fn failed(failure: &Failure) -> ServerError {
    ServerError::Kiln(displayable(&failure.message))
}

impl<Open> Debug for Server<Open> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Server").finish_non_exhaustive()
    }
}
