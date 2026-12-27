//! TCP connections with a deadline and a cancellation.
//!
//! The standard library supports a timeout for a new connection, but no cancellation. An address
//! without a host would otherwise block a client for about two minutes.

use std::io::{self, ErrorKind};
use std::net::{SocketAddr, TcpStream};
use std::os::fd::OwnedFd;

use rustix::event::PollFlags;
use rustix::io::Errno;
use rustix::net::{AddressFamily, SocketType, connect};

use crate::timed_stream::{Limits, is_cancellation};

/// Connects to the first address that accepts the connection. The stream is in non-blocking mode.
pub(super) fn connect_to_any(
    addresses: impl Iterator<Item = SocketAddr>,
    limits: &Limits,
) -> io::Result<TcpStream> {
    let mut last_error = io::Error::new(ErrorKind::NotFound, "the host has no address");
    for address in addresses {
        match connect_to(address, limits) {
            Err(error) if !is_cancellation(&error) => last_error = error,
            result => return result,
        }
    }
    Err(last_error)
}

/// Connects to an address.
fn connect_to(address: SocketAddr, limits: &Limits) -> io::Result<TcpStream> {
    let socket = new_socket(match address {
        SocketAddr::V4(_) => AddressFamily::INET,
        SocketAddr::V6(_) => AddressFamily::INET6,
    })?;
    match connect(&socket, &address) {
        Ok(()) | Err(Errno::INPROGRESS | Errno::INTR) => {}
        Err(error) => return Err(error.into()),
    }
    let stream = TcpStream::from(socket);
    loop {
        // The wait may end early.
        limits.wait(&stream, PollFlags::OUT)?;
        if let Some(error) = stream.take_error()? {
            return Err(error);
        }
        match stream.peer_addr() {
            Ok(_) => return Ok(stream),
            Err(error) if error.kind() == ErrorKind::NotConnected => {}
            Err(error) => return Err(error),
        }
    }
}

/// Creates a TCP socket in non-blocking mode. A child process that inherited the socket would keep
/// the connection open after a cancellation, so the socket is close-on-exec from the start.
#[cfg(target_os = "linux")]
fn new_socket(family: AddressFamily) -> io::Result<OwnedFd> {
    use rustix::net::{SocketFlags, socket_with};

    let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
    Ok(socket_with(family, SocketType::STREAM, flags, None)?)
}

/// Creates a TCP socket in non-blocking mode. This system cannot create a socket that is
/// close-on-exec from the start.
#[cfg(not(target_os = "linux"))]
fn new_socket(family: AddressFamily) -> io::Result<OwnedFd> {
    use rustix::io::{FdFlags, fcntl_setfd, ioctl_fionbio};
    use rustix::net::socket;

    let socket = socket(family, SocketType::STREAM, None)?;
    fcntl_setfd(&socket, FdFlags::CLOEXEC)?;
    ioctl_fionbio(&socket, true)?;
    Ok(socket)
}
