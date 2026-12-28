//! The connection of a new vhost-user device to its back end.
//!
//! The process of a running VM cannot open the socket of the back end. The client therefore
//! connects, and passes the connection to the VM.

use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;

/// Connects to a back end without waiting for it, and opens the directory of its socket.
#[cfg(target_os = "linux")]
pub(crate) fn connect_to_back_end(socket: &Path) -> io::Result<(OwnedFd, OwnedFd)> {
    let directory = crate::disk_server::open_directory_of(socket)?;
    Ok((kiln_unix_socket::connect_now(socket)?, directory))
}

/// Fails, because VMs only run on Linux.
#[cfg(not(target_os = "linux"))]
pub(crate) fn connect_to_back_end(_socket: &Path) -> io::Result<(OwnedFd, OwnedFd)> {
    Err(io::ErrorKind::Unsupported.into())
}
