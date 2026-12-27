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
#![cfg(target_os = "linux")]
#![forbid(unsafe_code)]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod connection;
mod error;
mod fetching;
mod piece_set;
mod want;

use std::fs::File;
use std::io;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use kiln_confinement::ThreadKind;
use kiln_disk_protocol::Pieces;
use kiln_event_loop::{RunningTask, Worker};
use kiln_image::{Image, ImageAccess, WhenInUse};
use kiln_units::ByteSize;
use vmm_sys_util::eventfd::EventFd;

use connection::{Connection, FileIdentity};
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
    /// The identity of the cache file, which stays the same after a restart of the server.
    identity: FileIdentity,
    /// The division of the image into pieces.
    pieces: Pieces,
    /// The pieces that the file contains.
    ready: PieceSet,
    /// The registered reads.
    wants: Mutex<Wants>,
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
        let (mut connection, offered) = connection::establish(&settings)?;
        let image = image_in(offered.file, &offered.pieces)
            .inspect_err(|error| connection::report(&mut connection, error))?;
        let shared = Shared {
            settings,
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
            identity: self.shared.identity,
            pieces: self.shared.pieces,
            ready: self.shared.ready.clone(),
            wants: Mutex::default(),
        };
        Self::new(shared, None)
    }

    /// Starts the thread that maintains the connection, unless it is running. Without it, no piece
    /// becomes ready. `stop_vm` is called if [`OnTimeout::StopVm`] applies.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a thread.
    pub fn start(&self, stop_vm: StopRequest) -> io::Result<()> {
        let is_running = lock(&self.fetcher).is_some();
        if is_running {
            return Ok(());
        }
        let worker = Worker::start_with_host_sockets(ThreadKind::DeviceClient, "disk-server")?;
        self.start_in(Arc::new(worker), stop_vm)
    }

    /// Maintains the connection in a stepped worker, for tests.
    ///
    /// # Errors
    ///
    /// Fails if the worker cannot register the connection.
    #[cfg(any(test, feature = "stepped"))]
    pub fn start_stepped(&self, worker: Arc<Worker>, stop_vm: StopRequest) -> io::Result<()> {
        self.start_in(worker, stop_vm)
    }

    /// Maintains the connection in this worker.
    fn start_in(&self, worker: Arc<Worker>, stop_vm: StopRequest) -> io::Result<()> {
        let connection = lock(&self.connection).take();
        let shared = Arc::clone(&self.shared);
        let task =
            worker.run(|sources| FetchTask::new(shared, connection, stop_vm, sources.clone()))?;
        *lock(&self.fetcher) = Some(Fetcher {
            task,
            _worker: worker,
        });
        Ok(())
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
    pub fn want(&self, positions: &Range<u64>, event: &Arc<EventFd>) -> Arc<Want> {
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
fn image_in(file: File, pieces: &Pieces) -> Result<Image, ServerError> {
    let image = Image::from_file(file, ImageAccess::ReadOnly, WhenInUse::Wait)?;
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
mod tests;
