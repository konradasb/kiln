//! Userspace networking without host privileges.
//!
//! A program outside the VM process terminates the guest's TCP connections and UDP flows, and opens
//! ordinary sockets on the host in their place. It is [passt](https://passt.top) on Linux and
//! [gvproxy](https://github.com/containers/gvisor-tap-vsock) on macOS. Kiln starts one process per
//! network card and exchanges Ethernet frames with it over a socket pair. The process exits when
//! Kiln's end of the socket pair is closed, whichever way the VM ends. Therefore nothing has to
//! track or stop the process.
//!
//! The guest addresses are those of the networks that `kiln-host-network` creates. A guest needs no
//! different configuration for either kind.
//!
//! On Linux, Kiln can also connect to a passt process that somebody else has started. A jailed VM
//! process needs this, because its root directory contains no programs.
#![forbid(unsafe_code)]
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]

#[cfg_attr(not(target_os = "linux"), path = "connection/absent.rs")]
mod connection;
mod installation;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg_attr(not(target_os = "linux"), path = "send_buffer/limited.rs")]
mod send_buffer;

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;

use std::io;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use kiln_net::FrameStream;
use kiln_spec::PublishedPort;

pub use connection::{connect_to_passt, use_connection};
pub use installation::{Installation, is_installed};
pub use system::INSTALLATION;
use system::PROGRAM;

/// Error while starting a userspace network.
#[derive(Debug, thiserror::Error)]
pub enum UserNetworkError {
    /// The program is not installed.
    #[error("`{program}` is not installed, or not in `PATH`", program = PROGRAM)]
    NotInstalled,
    /// The version of the program lacks a function that Kiln depends on.
    #[error("the installed version of {program} is too old", program = PROGRAM)]
    Outdated,
    /// The program exited with an error.
    #[error("{program} failed to start: {0}", program = PROGRAM)]
    Refused(String),
    /// The connection to a running program failed.
    #[error("cannot connect to {}: {source}", socket.display())]
    NotConnected {
        /// The path of the socket.
        socket: PathBuf,
        /// The error of the system call.
        source: io::Error,
    },
    /// The passed file descriptor is no socket for a stream.
    #[error("the file descriptor is not a stream socket")]
    NotAStream,
    /// A file, a socket or a process could not be created.
    #[error("cannot create {what} for {program}: {source}", program = PROGRAM)]
    Host {
        /// The resource.
        what: &'static str,
        /// The error of the system call.
        source: io::Error,
    },
}

impl UserNetworkError {
    /// Returns the error for a program that is not ready after [`START_TIMEOUT`].
    fn without_answer() -> Self {
        let limit = START_TIMEOUT.as_secs();
        Self::Refused(format!("it did not answer within {limit} s"))
    }
}

/// How long the program may take to start. On an idle host, it takes less than 0.1 s.
const START_TIMEOUT: Duration = Duration::from_secs(10);

/// How long to wait for a port that is in use. The process of a VM that has just ended or
/// restarted closes its ports a moment later.
const PORT_TIMEOUT: Duration = Duration::from_millis(500);

/// The time between two attempts to listen on a port. Each failure adds a line to the system log.
const RETRY_INTERVAL: Duration = Duration::from_millis(50);

/// The requested size of the send buffers of both sockets. passt drops the frames for the guest
/// that its socket has no room for, and with them acknowledgements. gvproxy waits, but with the
/// default size of macOS, it wakes Kiln up for each 8 KiB.
///
/// Without `CAP_NET_ADMIN`, Linux limits the size to `net.core.wmem_max`. It doubles a
/// requested size for its own overhead, so even this limit gives twice the default.
const SOCKET_BUFFER_SIZE: usize = 4 << 20;

/// Starts a userspace network that publishes these ports of the guest, and returns the connection
/// to it. The network ends when the connection is closed.
///
/// # Errors
///
/// Fails if the program is not installed, or if it cannot listen on one of the ports.
pub fn start_user_network(ports: &[PublishedPort]) -> Result<FrameStream, UserNetworkError> {
    let deadline = Instant::now() + PORT_TIMEOUT;
    loop {
        match system::try_to_start(ports) {
            Err(UserNetworkError::Refused(reason))
                if system::is_temporary(&reason) && Instant::now() < deadline =>
            {
                thread::sleep(RETRY_INTERVAL);
            }
            result => return result,
        }
    }
}

/// Returns two connected sockets with large send buffers.
fn socket_pair() -> io::Result<(UnixStream, UnixStream)> {
    let (near, far) = UnixStream::pair()?;
    for socket in [&near, &far] {
        // A smaller buffer only makes the network slower.
        let _ = send_buffer::enlarge(socket, SOCKET_BUFFER_SIZE);
    }
    Ok((near, far))
}

/// Returns a function that converts the error for a resource.
fn refused(what: &'static str) -> impl Fn(io::Error) -> UserNetworkError {
    move |source| UserNetworkError::Host { what, source }
}

#[cfg(test)]
mod tests {
    use rustix::net::sockopt::socket_send_buffer_size;

    use super::*;

    #[test]
    fn sockets_have_more_room_than_by_default() {
        let (default, _peer) = UnixStream::pair().unwrap();
        let default = socket_send_buffer_size(&default).unwrap();
        let (near, far) = socket_pair().unwrap();
        for socket in [near, far] {
            assert!(socket_send_buffer_size(&socket).unwrap() > default);
        }
    }
}
