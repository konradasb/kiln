//! The connection of a new disk to its disk server.
//!
//! The process of a running VM can neither open the socket of the server nor wait for its answer.
//! The client therefore connects, and passes the connection to the VM.

use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;

use kiln_spec::DiskServerSpec;

use crate::Error;

/// The files of a new disk with a disk server.
#[derive(Debug)]
pub struct DiskServerFiles {
    /// The connection, with the unread answer of the server.
    pub connection: OwnedFd,
    /// The directory of the socket, with which the VM connects again after a restart of the server.
    pub directory: OwnedFd,
}

/// Connects to the disk server that listens at the path `socket`, and waits for its answer.
///
/// # Errors
///
/// Fails if no server listens at the path, if it does not answer within the timeout in `server`, or
/// on another system than Linux.
pub fn connect_to_disk_server(
    socket: &Path,
    server: &DiskServerSpec,
) -> Result<DiskServerFiles, Error> {
    connect(socket, server).map_err(|source| Error::DiskServer {
        path: socket.to_owned(),
        source,
    })
}

/// Connects to a server, and opens the directory of its socket.
#[cfg(target_os = "linux")]
fn connect(socket: &Path, server: &DiskServerSpec) -> io::Result<DiskServerFiles> {
    let directory = open_directory_of(socket)?;
    let connection = kiln_disk_protocol::greet(socket, &server.image, server.timeout())?;
    Ok(DiskServerFiles {
        connection,
        directory,
    })
}

/// Opens the directory of a socket, with which a VM connects to the socket again.
#[cfg(target_os = "linux")]
pub(crate) fn open_directory_of(socket: &Path) -> io::Result<OwnedFd> {
    use rustix::fs::{Mode, OFlags, open};

    let directory = match socket.parent() {
        Some(directory) if directory != Path::new("") => directory,
        _ => Path::new("."),
    };
    // The access to the socket does not require the permission to list its directory.
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
    Ok(open(directory, flags, Mode::empty())?)
}

/// Fails, because other systems lack the type of the socket.
#[cfg(not(target_os = "linux"))]
fn connect(_socket: &Path, _server: &DiskServerSpec) -> io::Result<DiskServerFiles> {
    Err(io::ErrorKind::Unsupported.into())
}
