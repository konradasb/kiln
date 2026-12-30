//! The size of the send buffer of a socket, on a system whose limit applies to all users.

use std::os::fd::AsFd;

use rustix::io::Errno;
use rustix::net::sockopt::set_socket_send_buffer_size;

/// Requests a size in bytes.
pub(crate) fn enlarge(socket: impl AsFd, size: usize) -> Result<(), Errno> {
    set_socket_send_buffer_size(socket, size)
}
