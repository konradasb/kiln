//! A connection to a collector, whose operations share one deadline.
//!
//! The exporter is confined, so this module uses only system calls that its filter allows, and
//! never blocks in one of them.

use std::io::{self, ErrorKind};
use std::net::SocketAddr;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::time::Instant;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::net::{
    AddressFamily, RecvFlags, SendFlags, SocketAddrUnix, SocketType, connect, recv, send, sockopt,
};

/// The address of a collector.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Address {
    /// A TCP port, at the first of these addresses that accepts a connection.
    Tcp(Vec<SocketAddr>),
    /// A Unix socket.
    Unix(PathBuf),
}

/// A connection with a deadline.
#[derive(Debug)]
pub(crate) struct Connection {
    /// The socket, in non-blocking mode.
    socket: OwnedFd,
    /// The time at which all operations fail.
    deadline: Instant,
}

impl Connection {
    /// Connects to a collector.
    pub(crate) fn open(address: &Address, deadline: Instant) -> io::Result<Self> {
        match address {
            Address::Unix(path) => {
                let connection = Self::new(AddressFamily::UNIX, deadline)?;
                // The kernel completes or refuses the connection immediately.
                connect(&connection.socket, &SocketAddrUnix::new(path)?)?;
                Ok(connection)
            }
            Address::Tcp(addresses) => {
                let mut result = Err(ErrorKind::NotFound.into());
                for address in addresses {
                    result = Self::open_tcp(*address, deadline);
                    if result.is_ok() {
                        break;
                    }
                }
                result
            }
        }
    }

    /// Connects to a TCP port.
    fn open_tcp(address: SocketAddr, deadline: Instant) -> io::Result<Self> {
        let family = match address {
            SocketAddr::V4(_) => AddressFamily::INET,
            SocketAddr::V6(_) => AddressFamily::INET6,
        };
        let connection = Self::new(family, deadline)?;
        match connect(&connection.socket, &address) {
            Ok(()) => return Ok(connection),
            Err(Errno::INPROGRESS | Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
        connection.wait(PollFlags::OUT)?;
        sockopt::socket_error(&connection.socket)??;
        Ok(connection)
    }

    /// Creates the socket.
    fn new(family: AddressFamily, deadline: Instant) -> io::Result<Self> {
        Ok(Self {
            socket: new_socket(family)?,
            deadline,
        })
    }

    /// Sends all bytes.
    pub(crate) fn send_all(&self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            match send(&self.socket, bytes, SendFlags::empty()) {
                Ok(count) => bytes = bytes.get(count..).unwrap_or_default(),
                Err(Errno::AGAIN) => self.wait(PollFlags::OUT)?,
                Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    /// Receives some bytes, and returns their number. The number is 0 at the end of the connection.
    pub(crate) fn receive(&self, bytes: &mut [u8]) -> io::Result<usize> {
        loop {
            match recv(&self.socket, &mut *bytes, RecvFlags::empty()) {
                Ok((count, _)) => return Ok(count),
                Err(Errno::AGAIN) => self.wait(PollFlags::IN)?,
                Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Waits for an event of the socket, at most until the deadline.
    fn wait(&self, event: PollFlags) -> io::Result<()> {
        loop {
            let remaining = self.deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(ErrorKind::TimedOut.into());
            }
            let timeout = Timespec::try_from(remaining).map_err(io::Error::other)?;
            match poll(&mut [PollFd::new(&self.socket, event)], Some(&timeout)) {
                Ok(0) | Err(Errno::INTR) => {}
                Ok(_) => return Ok(()),
                Err(error) => return Err(error.into()),
            }
        }
    }
}

/// Creates a socket in non-blocking mode.
#[cfg(target_os = "linux")]
fn new_socket(family: AddressFamily) -> io::Result<OwnedFd> {
    use rustix::net::{SocketFlags, socket_with};

    let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
    Ok(socket_with(family, SocketType::STREAM, flags, None)?)
}

/// Creates a socket in non-blocking mode.
#[cfg(not(target_os = "linux"))]
fn new_socket(family: AddressFamily) -> io::Result<OwnedFd> {
    use rustix::io::ioctl_fionbio;
    use rustix::net::socket;

    let socket = socket(family, SocketType::STREAM, None)?;
    ioctl_fionbio(&socket, true)?;
    Ok(socket)
}
