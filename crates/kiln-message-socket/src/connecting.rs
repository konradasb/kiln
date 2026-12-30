//! The setup of a connection.

use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::time::{Duration, Instant};

use rustix::io::{Errno, ioctl_fionbio};
use rustix::net::sockopt::{Timeout, set_socket_timeout, socket_domain, socket_type};
use rustix::net::{
    AddressFamily, SocketAddrUnix, SocketFlags, SocketType, getpeername, socket_with,
};
use thiserror::Error;

/// A passed file descriptor is not a connection to another program.
#[derive(Debug, Error)]
#[error("not a connected Unix socket of the type SOCK_SEQPACKET")]
pub struct NotAConnection;

/// Connects to the program that listens at a path, and returns the non-blocking socket. `timeout`
/// limits the wait for a program with a full accept queue.
///
/// # Errors
///
/// Fails if no program listens at the path, or if it does not accept the connection in time.
pub fn connect(path: &Path, timeout: Duration) -> io::Result<OwnedFd> {
    let address = SocketAddrUnix::new(path)?;
    let (family, kind) = (AddressFamily::UNIX, SocketType::SEQPACKET);
    let socket = socket_with(family, kind, SocketFlags::CLOEXEC, None)?;
    let started = Instant::now();
    let mut rest = timeout;
    loop {
        set_socket_timeout(&socket, Timeout::Send, Some(rest))?;
        match rustix::net::connect(&socket, &address) {
            // A signal can end the wait, even one without a handler, such as `SIGCONT`. In contrast
            // to TCP, the socket then has no pending connection, so another attempt is possible.
            Err(Errno::INTR) => rest = timeout.saturating_sub(started.elapsed()),
            result => break result?,
        }
        // The kernel treats a timeout of zero as unlimited.
        if rest.is_zero() {
            return Err(Errno::AGAIN.into());
        }
    }
    ioctl_fionbio(&socket, true)?;
    Ok(socket)
}

/// Connects like [`connect`], but fails at once if the program has a full accept queue. This needs
/// fewer system calls, for a confined thread.
///
/// # Errors
///
/// Fails if no program accepts the connection now.
pub fn connect_now(path: &Path) -> io::Result<OwnedFd> {
    let address = SocketAddrUnix::new(path)?;
    let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
    let socket = socket_with(AddressFamily::UNIX, SocketType::SEQPACKET, flags, None)?;
    rustix::net::connect(&socket, &address)?;
    Ok(socket)
}

/// Returns an open connection that this process has received, after making it non-blocking.
///
/// # Errors
///
/// Fails if the descriptor is not a connection for messages.
pub fn adopt(socket: OwnedFd) -> Result<OwnedFd, NotAConnection> {
    // A socket that is only listening has no peer.
    let is_connection = socket_type(&socket) == Ok(SocketType::SEQPACKET)
        && socket_domain(&socket) == Ok(AddressFamily::UNIX)
        && getpeername(&socket).is_ok();
    if !is_connection || ioctl_fionbio(&socket, true).is_err() {
        return Err(NotAConnection);
    }
    Ok(socket)
}
