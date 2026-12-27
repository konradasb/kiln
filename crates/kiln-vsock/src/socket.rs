//! The Unix socket for host programs.

use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::sync::Arc;

use kiln_unix_socket::{ListenError, SocketPath, UnboundSocket, listen};
use rustix::net::sockopt::{socket_acceptconn, socket_domain, socket_type};
use rustix::net::{AddressFamily, SocketType};

/// The Unix socket for host programs. They can connect before the device exists.
#[derive(Debug)]
pub struct VsockSocket {
    /// The listening socket, in non-blocking mode.
    pub(crate) listener: Arc<UnixListener>,
    /// The path, if this value must remove it. The confined thread that serves the device cannot
    /// remove files, so it must never own the path.
    pub(crate) path: Option<SocketPath>,
}

impl VsockSocket {
    /// Creates a socket at a path. The path is removed with the device.
    ///
    /// # Errors
    ///
    /// Fails if the socket cannot be created, for example because the path exists. The remaining
    /// socket of a killed process is replaced.
    pub fn listen(path: &Path) -> Result<Self, ListenError> {
        Ok(Self::with_path(listen(path)?))
    }

    /// Like [`Self::listen`], with a socket that was created in advance.
    ///
    /// # Errors
    ///
    /// Fails for the same reasons as [`Self::listen`].
    pub fn listen_on(socket: UnboundSocket, path: &Path) -> Result<Self, ListenError> {
        Ok(Self::with_path(socket.listen(path)?))
    }

    /// Returns the socket with its path.
    fn with_path((listener, path): (UnixListener, SocketPath)) -> Self {
        Self {
            listener: Arc::new(listener),
            path: Some(path),
        }
    }

    /// Uses an existing socket. The caller remains responsible for its path.
    ///
    /// # Errors
    ///
    /// Fails if the socket cannot be set to non-blocking mode.
    pub fn from_listener(listener: UnixListener) -> io::Result<Self> {
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener: Arc::new(listener),
            path: None,
        })
    }

    /// Validates a passed file descriptor, and uses it as the socket. A confined thread cannot call
    /// this function, because the seccomp filter does not allow the required system calls.
    ///
    /// # Errors
    ///
    /// Fails if the file is not a listening Unix stream socket.
    pub fn from_passed(file: OwnedFd) -> io::Result<Self> {
        let listener = UnixListener::from(file);
        let is_fit = socket_domain(&listener)? == AddressFamily::UNIX
            && socket_type(&listener)? == SocketType::STREAM
            && socket_acceptconn(&listener)?;
        if !is_fit {
            let detail = "the file descriptor is not a listening Unix stream socket";
            return Err(io::Error::new(ErrorKind::InvalidInput, detail));
        }
        Self::from_listener(listener)
    }
}

impl AsFd for VsockSocket {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.listener.as_fd()
    }
}
