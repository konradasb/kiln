//! The source of the `io_uring` instances of the disks.
//!
//! A VM creates rings not only at its start: a new disk needs one, and so does each disk of a
//! forked VM. The control thread is confined by then, and must not be able to create a ring itself,
//! because the filter cannot check the restrictions of the ring. The rings then come from the
//! [ring server](super::ring_server), as do the connections to the disk servers of new disks and to
//! the back ends of new vhost-user devices.

use std::ffi::OsStr;
use std::io::{self, ErrorKind, Read};
use std::os::fd::{AsFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::{Mutex, MutexGuard, PoisonError};

use io_uring::IoUring;
use kiln_confinement::{Confinement, ConfinementError};
use kiln_random::random_bytes;
use kiln_unix_socket::send_with_files;
use zerocopy::IntoBytes;

use super::disk_ring;
use super::kernel_queues::{KernelQueues, RingDescription};
use super::ring_server::socket_connection;
use super::ring_server::{self, Message};
use crate::socket_types::SocketTypes;

/// The maximum number of requests for one ring.
const MAX_ATTEMPTS: usize = 5;

/// Creates the `io_uring` instances of the disks of a VM, and connects a confined VM to the disk
/// servers of new disks and the back ends of new vhost-user devices.
#[derive(Debug)]
pub struct RingSupply {
    /// The current source.
    source: Mutex<Source>,
    /// The connection to the ring server, if there is one.
    server: Option<OwnedFd>,
}

/// The creator of the rings.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Source {
    /// Nobody. The host forbids `io_uring`, or the VM is confined and has no server.
    Nowhere,
    /// The calling thread, which is not confined yet.
    ThisThread,
    /// The ring server.
    Server,
}

impl RingSupply {
    /// Returns a supply for a VM that needs no rings after its confinement.
    #[must_use]
    pub fn until_confinement() -> Self {
        let source = if is_io_uring_permitted() {
            Source::ThisThread
        } else {
            Source::Nowhere
        };
        Self {
            source: Mutex::new(source),
            server: None,
        }
    }

    /// Returns a supply for a VM that also needs rings after its confinement. This function forks
    /// the process for the ring server, so it must be called before the allocation of the guest
    /// memory, or while the memory is excluded from forks. The server connects only to sockets of
    /// these types.
    ///
    /// Also returns a file that becomes readable when the server ends. This happens when the
    /// processes of the VM and of all its forks have ended.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a process, if this process has reached its limit of open
    /// files, or if the program has not [allowed forks](kiln_fork::allow_forks_with_threads) and
    /// has several threads.
    pub fn with_server(types: SocketTypes) -> io::Result<(Self, Option<OwnedFd>)> {
        let (server, end) = ring_server::start(types)?;
        let supply = Self {
            // The connections to disk servers also need it on a host that forbids `io_uring`.
            server: Some(server),
            ..Self::until_confinement()
        };
        Ok((supply, end))
    }

    /// Confines the calling thread, which is the control thread of the VM. The rings come from the
    /// server from then on.
    ///
    /// # Errors
    ///
    /// Fails if the confinement fails.
    pub fn confine(&self, confinement: &Confinement) -> Result<(), ConfinementError> {
        let source = if let Some(server) = &self.server {
            hand_over(server, confinement, self.source())?
        } else {
            confinement.apply()?;
            Source::Nowhere
        };
        *self.lock() = source;
        Ok(())
    }

    /// Returns the supply for a child, which must be forked afterwards and inherit its
    /// [socket](Self::socket). The child uses the same server through a connection of its own.
    ///
    /// # Errors
    ///
    /// Fails if the server has ended, or if this process has reached its limit of open files.
    pub fn for_child(&self) -> io::Result<Self> {
        let connect = |server| {
            let (client, socket) = UnixStream::pair()?;
            send(server, Message::Connection, &[socket.as_fd()])?;
            Ok::<_, io::Error>(OwnedFd::from(client))
        };
        Ok(Self {
            source: Mutex::new(self.source()),
            server: self.server.as_ref().map(connect).transpose()?,
        })
    }

    /// Returns the connection to the server, which the process of this VM must inherit.
    pub fn socket(&self) -> Option<BorrowedFd<'_>> {
        self.server.as_ref().map(AsFd::as_fd)
    }

    /// Returns whether new disks can use `io_uring`.
    pub(crate) fn has_rings(&self) -> bool {
        self.source() != Source::Nowhere
    }

    /// Creates a ring for the files of a disk with at least `size` entries.
    ///
    /// # Errors
    ///
    /// Fails if memory is insufficient, or if the server has ended.
    pub(crate) fn create(&self, files: &[BorrowedFd<'_>], size: u16) -> io::Result<KernelQueues> {
        let (ring, description) = match (self.source(), &self.server) {
            (Source::ThisThread, _) => disk_ring::create(files, size)?,
            (Source::Server, Some(server)) => request(server, files, size)?,
            _ => return Err(ErrorKind::PermissionDenied.into()),
        };
        KernelQueues::map(ring, description)
    }

    /// Connects to the socket with this name in an open directory, without waiting for its server.
    /// The ring server does so on behalf of the caller, whose filter does not allow it.
    ///
    /// # Errors
    ///
    /// Fails if no program accepts the connection now, or if there is no ring server.
    pub(crate) fn connect(&self, directory: BorrowedFd<'_>, name: &OsStr) -> io::Result<OwnedFd> {
        let server = self.server.as_ref().ok_or(ErrorKind::PermissionDenied)?;
        socket_connection::request(server, directory, name, Message::Socket)
    }

    /// Connects to the socket for streams with this name in an open directory, without waiting for
    /// its server. The socket can be that of the back end of a vhost-user device. The ring server
    /// connects on behalf of the caller, whose filter does not allow it. The connection is
    /// non-blocking.
    ///
    /// # Errors
    ///
    /// Fails if no program accepts the connection now, or if the ring server does not permit
    /// [`SocketTypes::MessagesAndStreams`].
    pub fn connect_to_stream(
        &self,
        directory: BorrowedFd<'_>,
        name: &OsStr,
    ) -> io::Result<OwnedFd> {
        let server = self.server.as_ref().ok_or(ErrorKind::PermissionDenied)?;
        socket_connection::request(server, directory, name, Message::StreamSocket)
    }

    /// Returns the current source.
    fn source(&self) -> Source {
        *self.lock()
    }

    /// Locks the current source.
    fn lock(&self) -> MutexGuard<'_, Source> {
        self.source.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Confines the calling thread, and makes the server answer its system calls for new rings. Returns
/// the source of rings from now on. `current` is the source before.
///
/// The listener also shows the server when all VMs have ended, so the server receives it on a host
/// that forbids `io_uring` too.
fn hand_over(
    server: &OwnedFd,
    confinement: &Confinement,
    current: Source,
) -> Result<Source, ConfinementError> {
    let Some(listener) = confinement.apply_with_trapped_rings()? else {
        log::warn!(
            "new disks use synchronous I/O, because this process already has a seccomp filter with a \
             listener"
        );
        return Ok(Source::Nowhere);
    };
    // The caller does not keep the listener, because its owner can permit any ring.
    if let Err(error) = send(server, Message::Listener, &[listener.as_fd()]) {
        log::warn!("new disks use synchronous I/O, because the ring server has failed: {error}");
        return Ok(Source::Nowhere);
    }
    Ok(match current {
        Source::Nowhere => Source::Nowhere,
        Source::ThisThread | Source::Server => Source::Server,
    })
}

/// Requests a ring from the server, and repeats a refused request.
///
/// If a signal interrupts the system call, the kernel restarts the call. The server may already
/// have answered the first one, and then refuses the second one, because it has no request for it.
/// The filter mostly prevents this, but not on hosts before Linux 5.19, and not if the answer and
/// the signal arrive at the same time. A request that reports an interruption had no effect either.
fn request(
    server: &OwnedFd,
    files: &[BorrowedFd<'_>],
    size: u16,
) -> io::Result<(OwnedFd, RingDescription)> {
    for _ in 1..MAX_ATTEMPTS {
        match request_once(server, files, size) {
            Err(error)
                if [ErrorKind::InvalidInput, ErrorKind::Interrupted].contains(&error.kind()) => {}
            result => return result,
        }
    }
    request_once(server, files, size)
}

/// Requests a ring from the server.
fn request_once(
    server: &OwnedFd,
    files: &[BorrowedFd<'_>],
    size: u16,
) -> io::Result<(OwnedFd, RingDescription)> {
    let (mut answer, sender) = UnixStream::pair()?;
    // Other VMs with the same server must not be able to guess the token.
    let token = u64::from_ne_bytes(random_bytes()?);
    let message = Message::Ring { token, size };
    let files: Vec<_> = [sender.as_fd()].iter().chain(files).copied().collect();
    send(server, message, &files)?;
    // The server has the only other copy, so the end of the server ends the connection.
    drop(files);
    drop(sender);
    // The filter passes this call to the server, which returns the ring.
    // SAFETY: the kernel does not execute the call. If it did, it would refuse the null pointer.
    let ring = unsafe {
        libc::syscall(
            libc::SYS_io_uring_setup,
            token,
            std::ptr::null::<RingDescription>(),
        )
    };
    if ring < 0 {
        return Err(io::Error::last_os_error());
    }
    let ring = RawFd::try_from(ring).map_err(io::Error::other)?;
    // SAFETY: the call has returned a new descriptor.
    let ring = unsafe { OwnedFd::from_raw_fd(ring) };
    let mut description = RingDescription::default();
    // The server has sent the description before it returned the ring.
    answer.read_exact(description.as_mut_bytes())?;
    Ok((ring, description))
}

/// Sends a message with files to the server.
pub(super) fn send(server: &OwnedFd, message: Message, files: &[BorrowedFd<'_>]) -> io::Result<()> {
    send_with_files(server, &message.to_bytes(), files).map(drop)
}

/// Returns whether the host permits `io_uring` to this process.
///
/// The creation of a ring takes much longer than a refusal. This function therefore requests a ring
/// without entries: a host that permits rings reports the invalid size.
fn is_io_uring_permitted() -> bool {
    let refusal = IoUring::new(0).map_err(|error| error.kind());
    refusal.is_err_and(|kind| kind == ErrorKind::InvalidInput)
}

#[cfg(test)]
mod tests;
