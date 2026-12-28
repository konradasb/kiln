//! The socket on which the back ends of a device listen, one after the other.
//!
//! The process of a VM connects to the first back end before its confinement, and the thread of the
//! device keeps the permission to connect again. A device that is added to a confined VM cannot get
//! this permission. A client then passes the first connection and the open directory of the socket,
//! and another process connects on behalf of the thread.

use std::ffi::OsStr;
use std::fmt::{self, Debug, Formatter};
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::PathBuf;

use rustix::fs::{FileType, OFlags, fcntl_getfl, fstat};

use crate::BackEndError;
use crate::connection::{Connection, TIME_LIMIT};

/// Connects to the socket with this name in a directory, on behalf of a thread that may not connect
/// to sockets of the host. The returned socket is non-blocking. This function runs in the thread of
/// the device.
pub type BackEndConnector =
    Box<dyn Fn(BorrowedFd<'_>, &OsStr) -> io::Result<OwnedFd> + Send + Sync>;

/// A back end to which a client has connected, for a device that is added to a running VM.
pub struct PassedBackEnd {
    /// A non-blocking connection, over which nothing was sent.
    pub connection: OwnedFd,
    /// The directory of the socket, for later connections. It can be open with `O_PATH`.
    pub directory: OwnedFd,
    /// Establishes the later connections.
    pub connector: BackEndConnector,
}

/// The socket on which the back ends of a device listen.
#[derive(Debug)]
pub(crate) struct BackEndSocket {
    /// The path.
    path: PathBuf,
    /// The way to the socket, unless the calling thread may connect to the path.
    detour: Option<Detour>,
}

/// The way to a socket for a thread that may not connect to it.
struct Detour {
    /// The directory of the socket.
    directory: OwnedFd,
    /// Establishes the connections.
    connector: BackEndConnector,
}

impl Debug for PassedBackEnd {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let mut structure = formatter.debug_struct("PassedBackEnd");
        structure.field("connection", &self.connection);
        structure.field("directory", &self.directory);
        structure.finish_non_exhaustive()
    }
}

impl Debug for Detour {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let mut structure = formatter.debug_struct("Detour");
        structure.field("directory", &self.directory);
        structure.finish_non_exhaustive()
    }
}

impl BackEndSocket {
    /// Returns the socket at a path, to which the threads of this process may connect.
    pub(crate) fn at(path: PathBuf) -> Self {
        Self { path, detour: None }
    }

    /// Returns the socket at a path, and the first connection to it, both from a client.
    pub(crate) fn passed(
        path: PathBuf,
        back_end: PassedBackEnd,
    ) -> Result<(Self, Connection), BackEndError> {
        let PassedBackEnd {
            connection,
            directory,
            connector,
        } = back_end;
        let has_type = |file: &OwnedFd, expected| {
            fstat(file).is_ok_and(|status| FileType::from_raw_mode(status.st_mode) == expected)
        };
        let flags = fcntl_getfl(&connection);
        let is_non_blocking = flags.is_ok_and(|flags| flags.contains(OFlags::NONBLOCK));
        if !is_non_blocking || !has_type(&connection, FileType::Socket) {
            return Err(BackEndError::Passed {
                expected: "the connection must be a non-blocking Unix socket",
            });
        }
        if !has_type(&directory, FileType::Directory) {
            return Err(BackEndError::Passed {
                expected: "the directory of the socket must be a directory",
            });
        }
        let detour = Some(Detour {
            directory,
            connector,
        });
        let connection = Connection::new(connection.into(), TIME_LIMIT);
        Ok((Self { path, detour }, connection))
    }

    /// Returns whether the calling thread itself must be permitted to connect.
    pub(crate) fn is_direct(&self) -> bool {
        self.detour.is_none()
    }

    /// Connects to the back end that listens now.
    pub(crate) fn connect(&self) -> Result<Connection, BackEndError> {
        let Some(Detour {
            directory,
            connector,
        }) = &self.detour
        else {
            return Connection::open(&self.path);
        };
        let name = self.path.file_name().unwrap_or_default();
        let socket = connector(directory.as_fd(), name).map_err(BackEndError::Connect)?;
        Ok(Connection::new(socket.into(), TIME_LIMIT))
    }
}
