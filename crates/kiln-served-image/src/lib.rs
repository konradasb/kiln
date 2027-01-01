//! Disk images that a disk server fetches on demand.
//!
//! The server writes the pieces of an image to a file, and reports them over a connection
//! (`docs/disk-server-protocol.md`). A disk reads the file directly. Before each read, it asks a
//! [`ServedImage`] whether the pieces are ready. If they are not, it registers a [`Want`], and
//! continues with other requests until its event is signalled.
//!
//! A thread of its own maintains the connection, so a server that stops responding delays only the
//! reads of missing pieces. The guest keeps running without a server until such a read exceeds the
//! timeout.
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
#![forbid(unsafe_code)]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod connection;
mod early_reads;
mod error;
mod fetching;
mod piece_set;
mod synchronization;
mod want;

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::ops::Range;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use kiln_confinement::ThreadKind;
use kiln_disk_protocol::{Part, Pieces};
use kiln_event::Event;
use kiln_event_loop::{RunningTask, Worker};
use kiln_image::{Image, ImageAccess, WhenInUse};
use kiln_units::ByteSize;

use connection::{Connection, FileIdentity, Offered};
pub use error::ServerError;
use fetching::FetchTask;
use piece_set::PieceSet;
use want::Wants;
pub use want::{Outcome, Want};

/// The settings of a served image.
#[derive(Clone, Debug)]
pub struct ServerSettings {
    /// The path of the socket at which the server listens.
    pub socket: PathBuf,
    /// The name of the image, which only the server interprets.
    pub image: String,
    /// The maximum time for the handshake, and for each read of missing pieces.
    pub timeout: Duration,
    /// The action if a read exceeds the timeout.
    pub on_timeout: OnTimeout,
}

/// The action if a read of missing pieces exceeds the timeout.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OnTimeout {
    /// The read fails with an I/O error.
    FailRead,
    /// The read never completes, and the VMM is told to stop the VM.
    StopVm,
}

/// Tells the VMM once why it has to stop the VM. This function runs in the thread of the
/// connection, and must not block.
pub type StopRequest = Box<dyn Fn(ServerError) + Send>;

/// Connects to the socket with this name in a directory, on behalf of a thread that may not connect
/// to sockets of the host. This function runs in the thread of the connection.
pub type SocketConnector = Box<dyn Fn(BorrowedFd<'_>, &OsStr) -> io::Result<OwnedFd> + Send>;

/// The files of a served image that is added to a running VM, whose process can neither open the
/// socket of the server nor wait for its answer.
#[derive(Debug)]
pub struct ServerFiles {
    /// A non-blocking connection on which the server has answered `hello`.
    pub connection: OwnedFd,
    /// The directory of the socket, for later connections. It can be open with `O_PATH`.
    pub directory: OwnedFd,
}

/// An image that a disk server fetches on demand.
#[derive(Debug)]
pub struct ServedImage {
    /// The state that the disk and the connection share.
    shared: Arc<Shared>,
    /// The connection, until the thread takes it over.
    connection: Mutex<Option<Connection>>,
    /// The thread of the connection, after its start.
    fetcher: Mutex<Option<Fetcher>>,
}

/// The thread of a connection. The task stops before the thread ends.
#[derive(Debug)]
struct Fetcher {
    /// The task.
    task: RunningTask<()>,
    /// The thread.
    _worker: Arc<Worker>,
}

/// The state that the disk and the connection share.
#[derive(Debug)]
pub(crate) struct Shared {
    /// The settings.
    settings: ServerSettings,
    /// The directory of the socket, if a client has passed it. This process then needs a
    /// [`SocketConnector`] for each new connection.
    directory: Option<Arc<OwnedFd>>,
    /// The identity of the cache file, which stays the same after a restart of the server.
    identity: FileIdentity,
    /// The division of the image into pieces.
    pieces: Pieces,
    /// The pieces that the file contains.
    ready: PieceSet,
    /// The registered reads.
    wants: Mutex<Wants>,
}

impl Shared {
    /// Returns the pieces in the range of a message.
    fn numbers(&self, part: Part) -> Result<Range<u64>, ServerError> {
        let numbers = self.pieces.numbers(part);
        numbers.ok_or(ServerError::Rule(
            "a range is outside the disk or does not consist of whole pieces",
        ))
    }

    /// Returns whether a piece that is in both ranges is missing.
    fn lacks_common_piece(&self, one: &Range<u64>, other: &Range<u64>) -> bool {
        let (start, end) = (one.start.max(other.start), one.end.min(other.end));
        start < end && !self.ready.contains(&(start..end))
    }
}

impl ServedImage {
    /// Connects to a server that must already listen, and waits for the cache file. The returned
    /// image contains the ready pieces, and unspecified data elsewhere.
    ///
    /// # Errors
    ///
    /// Fails if the server does not provide the image within the timeout, or if its file cannot be
    /// used.
    pub fn connect(settings: ServerSettings) -> Result<(Self, Image), ServerError> {
        let established = connection::establish(&settings)?;
        Self::with_connection(established, settings, None, WhenInUse::Wait)
    }

    /// Returns the image of a server to which a client has connected. This function waits neither
    /// for the server nor for other users of the cache file.
    ///
    /// # Errors
    ///
    /// Fails if the server has not answered yet, if it does not provide the image, or if its file
    /// cannot be used.
    pub fn from_files(
        settings: ServerSettings,
        files: ServerFiles,
    ) -> Result<(Self, Image), ServerError> {
        if !connection::is_directory(&files.directory) {
            return Err(ServerError::NotADirectory);
        }
        let taken = connection::take_over(files.connection)?;
        let directory = Some(Arc::new(files.directory));
        Self::with_connection(taken, settings, directory, WhenInUse::Refuse)
    }

    /// Returns the image that a server has offered.
    fn with_connection(
        (mut connection, offered): (Connection, Offered),
        settings: ServerSettings,
        directory: Option<Arc<OwnedFd>>,
        when_in_use: WhenInUse,
    ) -> Result<(Self, Image), ServerError> {
        let image = image_in(offered.file, &offered.pieces, when_in_use)
            .inspect_err(|error| connection::report(&mut connection, error))?;
        let shared = Shared {
            settings,
            directory,
            identity: offered.identity,
            pieces: offered.pieces,
            ready: PieceSet::new(offered.pieces.count()),
            wants: Mutex::default(),
        };
        Ok((Self::new(shared, Some(connection)), image))
    }

    /// Returns the image with this state.
    fn new(shared: Shared, connection: Option<Connection>) -> Self {
        Self {
            shared: Arc::new(shared),
            connection: Mutex::new(connection),
            fetcher: Mutex::default(),
        }
    }

    /// Returns the same image for a process that is about to be forked. It contains the pieces that
    /// are ready now, and gets a connection of its own in [`Self::start`].
    #[must_use]
    pub fn share(&self) -> Self {
        let shared = Shared {
            settings: self.shared.settings.clone(),
            directory: self.shared.directory.clone(),
            identity: self.shared.identity,
            pieces: self.shared.pieces,
            ready: self.shared.ready.clone(),
            wants: Mutex::default(),
        };
        Self::new(shared, None)
    }

    /// Returns the directory of the socket, which the process of a forked VM must inherit. There is
    /// none if this process connects to the server by itself.
    #[must_use]
    pub fn directory(&self) -> Option<BorrowedFd<'_>> {
        self.shared.directory.as_deref().map(AsFd::as_fd)
    }

    /// Starts the thread that maintains the connection, unless it is running. Without it, no piece
    /// becomes ready. `stop_vm` is called if [`OnTimeout::StopVm`] applies. `connector` is used
    /// only for an image with a [directory](Self::directory). The thread of any other image
    /// connects to the server itself, which the filter of the calling thread must permit.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a thread.
    pub fn start(&self, stop_vm: StopRequest, connector: SocketConnector) -> io::Result<()> {
        let is_running = lock(&self.fetcher).is_some();
        if is_running {
            return Ok(());
        }
        let (kind, name) = (ThreadKind::DeviceClient, "disk-server");
        let worker = match self.shared.directory {
            Some(_) => Worker::start_as(kind, name)?,
            None => Worker::start_with_host_sockets(kind, name)?,
        };
        self.start_in(Arc::new(worker), stop_vm, connector)
    }

    /// Maintains the connection in a stepped worker, for tests.
    ///
    /// # Errors
    ///
    /// Fails if the worker cannot register the connection.
    #[cfg(any(test, feature = "stepped"))]
    pub fn start_stepped(
        &self,
        worker: Arc<Worker>,
        stop_vm: StopRequest,
        connector: SocketConnector,
    ) -> io::Result<()> {
        self.start_in(worker, stop_vm, connector)
    }

    /// Maintains the connection in this worker.
    fn start_in(
        &self,
        worker: Arc<Worker>,
        stop_vm: StopRequest,
        connector: SocketConnector,
    ) -> io::Result<()> {
        let connection = lock(&self.connection).take();
        let shared = Arc::clone(&self.shared);
        let task = worker.run(|sources| {
            FetchTask::new(shared, connection, stop_vm, connector, sources.clone())
        })?;
        *lock(&self.fetcher) = Some(Fetcher {
            task,
            _worker: worker,
        });
        Ok(())
    }

    /// Returns the path of the socket at which the server listens.
    #[must_use]
    pub fn socket(&self) -> &Path {
        &self.shared.settings.socket
    }

    /// Returns whether the file contains this range, given by its positions in bytes.
    #[must_use]
    pub fn is_ready(&self, positions: &Range<u64>) -> bool {
        let numbers = self.shared.pieces.around(positions);
        self.shared.ready.contains(&numbers)
    }

    /// Requests the pieces of a range. `event` is signalled when [`Want::outcome`] returns the
    /// result. Dropping the returned value cancels the wait.
    #[must_use]
    pub fn want(&self, positions: &Range<u64>, event: &Arc<Event>) -> Arc<Want> {
        let numbers = self.shared.pieces.around(positions);
        let want = Arc::new(Want::new(numbers, Arc::clone(event)));
        lock(&self.shared.wants).add(&want);
        // The task checks all wants when it starts.
        if let Some(fetcher) = &*lock(&self.fetcher) {
            fetcher.task.wake();
        }
        want
    }
}

/// Returns the image in a cache file.
fn image_in(file: File, pieces: &Pieces, when_in_use: WhenInUse) -> Result<Image, ServerError> {
    let image = Image::from_file(file, ImageAccess::ReadOnly, when_in_use)?;
    let (actual, wanted) = (image.size()?, ByteSize::from_bytes(pieces.disk_size()));
    if actual != wanted {
        return Err(ServerError::FileSize { actual, wanted });
    }
    Ok(image)
}

/// Locks a mutex. No thread panics while it holds one of these locks.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests;
