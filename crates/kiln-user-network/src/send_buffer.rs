//! The size of the send buffer of a socket.

use std::os::fd::AsFd;

use rustix::io::Errno;
use rustix::net::sockopt::{set_socket_send_buffer_size, set_socket_send_buffer_size_force};

/// Requests a size in bytes. With `CAP_NET_ADMIN`, the limit of the system does not apply.
pub(crate) fn enlarge(socket: impl AsFd, size: usize) -> Result<(), Errno> {
    set_socket_send_buffer_size_force(&socket, size)
        .or_else(|_| set_socket_send_buffer_size(&socket, size))
}
