//! Userspace networking with passt, without host privileges.
//!
//! [passt](https://passt.top) terminates the guest's TCP connections and UDP flows, and opens
//! ordinary sockets on the host in their place. Kiln starts one passt process per network card and
//! exchanges Ethernet frames with it over a socket pair. passt forks into the background once it is
//! ready, and exits when Kiln's end of the socket pair is closed, whichever way the VM ends.
//! Therefore nothing has to track or stop the process.
//!
//! The guest addresses are those of the networks that `kiln-host-network` creates. A guest needs no
//! different configuration for either kind.
//!
//! Kiln can also connect to a passt process that somebody else has started. A jailed VM process
//! needs this, because its root directory contains no programs.
#![forbid(unsafe_code)]
#![cfg(target_os = "linux")]

mod installation;

use std::ffi::OsString;
use std::io::{self, ErrorKind};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::{fmt::Display, thread};

use kiln_net::FrameStream;
use kiln_spec::{NetworkSpec, PortProtocol, PublishedPort};
use rustix::io::{FdFlags, fcntl_setfd};
use rustix::net::SocketType;
use rustix::net::sockopt::{
    set_socket_send_buffer_size, set_socket_send_buffer_size_force, socket_type,
};

pub use installation::{Installation, is_installed};

/// The program that serves the network.
const PROGRAM: &str = "passt";

/// The message of passt for a port that is in use, which is the text of `EADDRINUSE`.
const PORT_IN_USE: &str = "Address already in use";

/// Error while starting a userspace network.
#[derive(Debug, thiserror::Error)]
pub enum UserNetworkError {
    /// passt is not installed.
    #[error("`passt` is not installed, or not in `PATH`")]
    NotInstalled,
    /// passt exited with an error.
    #[error("passt failed to start: {0}")]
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
    /// A socket or a process could not be created.
    #[error("cannot create {what} for passt: {source}")]
    Host {
        /// The resource.
        what: &'static str,
        /// The error of the system call.
        source: io::Error,
    },
}

/// How long to wait for a port that is in use. The passt process of a VM that has just ended or
/// restarted closes its ports a moment later.
const PORT_TIMEOUT: Duration = Duration::from_millis(500);

/// The time between two attempts to listen on a port. Each failure adds a line to the system log.
const RETRY_INTERVAL: Duration = Duration::from_millis(50);

/// The requested size of the send buffers of both sockets. passt drops the frames for the guest that
/// its socket has no room for, and with them acknowledgements.
///
/// Without `CAP_NET_ADMIN`, the kernel limits the size to `net.core.wmem_max`. It doubles a
/// requested size for its own overhead, so even this limit gives twice the default.
const SOCKET_BUFFER_SIZE: usize = 4 << 20;

/// Starts a userspace network that publishes these ports of the guest, and returns the connection
/// to it. The network ends when the connection is closed.
///
/// # Errors
///
/// Fails if passt is not installed, or if it cannot listen on one of the ports.
pub fn start_passt(ports: &[PublishedPort]) -> Result<FrameStream, UserNetworkError> {
    let deadline = Instant::now() + PORT_TIMEOUT;
    loop {
        match try_to_start(ports) {
            Err(UserNetworkError::Refused(reason))
                if reason.contains(PORT_IN_USE) && Instant::now() < deadline =>
            {
                thread::sleep(RETRY_INTERVAL);
            }
            result => return result,
        }
    }
}

/// Connects to a passt process, or to another program with the same protocol, that listens on this
/// Unix socket.
///
/// # Errors
///
/// Fails if no program listens on the socket, or if this process may not connect to it.
pub fn connect_to_passt(socket: &Path) -> Result<FrameStream, UserNetworkError> {
    let stream = UnixStream::connect(socket).and_then(FrameStream::new);
    stream.map_err(|source| UserNetworkError::NotConnected {
        socket: socket.to_owned(),
        source,
    })
}

/// Returns the network at the other end of an open connection to such a program.
///
/// # Errors
///
/// Fails if the file descriptor is not a stream socket.
pub fn use_connection(connection: OwnedFd) -> Result<FrameStream, UserNetworkError> {
    if socket_type(&connection) != Ok(SocketType::STREAM) {
        return Err(UserNetworkError::NotAStream);
    }
    FrameStream::new(connection.into()).map_err(refused("a socket"))
}

/// Starts passt once.
fn try_to_start(ports: &[PublishedPort]) -> Result<FrameStream, UserNetworkError> {
    let (near, far) = socket_pair().map_err(refused("a socket"))?;
    let stream = FrameStream::new(near).map_err(refused("a socket"))?;
    let far = OwnedFd::from(far);
    // passt inherits this descriptor under the same number. Another process that starts at the same
    // time may inherit it too. That is harmless: passt reacts to the closing of Kiln's end.
    fcntl_setfd(&far, FdFlags::empty()).map_err(|error| refused("a socket")(error.into()))?;
    let output = Command::new(PROGRAM)
        .args(arguments(far.as_raw_fd(), ports))
        .stdin(Stdio::null())
        .output();
    let output = output.map_err(|error| match error.kind() {
        ErrorKind::NotFound => UserNetworkError::NotInstalled,
        _ => refused("a process")(error),
    })?;
    if output.status.success() {
        return Ok(stream);
    }
    let messages = String::from_utf8_lossy(&output.stderr);
    Err(UserNetworkError::Refused(reason(&messages, &output.status)))
}

/// Returns two connected sockets with large send buffers.
fn socket_pair() -> io::Result<(UnixStream, UnixStream)> {
    let (near, far) = UnixStream::pair()?;
    for socket in [&near, &far] {
        // A smaller buffer only makes the network slower.
        let _ = set_socket_send_buffer_size_force(socket, SOCKET_BUFFER_SIZE)
            .or_else(|_| set_socket_send_buffer_size(socket, SOCKET_BUFFER_SIZE));
    }
    Ok((near, far))
}

/// Returns the arguments of passt. Versions from February 2024 on support all of them.
fn arguments(socket: i32, ports: &[PublishedPort]) -> Vec<OsString> {
    let gateway = NetworkSpec::GATEWAY.to_string();
    let mut arguments = vec![
        "--quiet".to_owned(),
        "--ipv4-only".to_owned(),
        // The host's loopback interface is out of reach for the guest.
        "--no-map-gw".to_owned(),
    ];
    let options = [
        ("--fd", socket.to_string()),
        ("--address", NetworkSpec::GUEST_ADDRESS.to_string()),
        ("--netmask", NetworkSpec::PREFIX.to_string()),
        ("--gateway", gateway.clone()),
        ("--mtu", FrameStream::MTU.to_string()),
        // passt forwards queries to the first name server in the host's `/etc/resolv.conf`, even to
        // one on the loopback interface. With `--dns`, passt would not read that file.
        ("--dns-forward", gateway),
    ];
    for (option, value) in options {
        arguments.extend([option.to_owned(), value]);
    }
    for port in ports {
        let option = match port.protocol {
            PortProtocol::Tcp => "--tcp-ports",
            PortProtocol::Udp => "--udp-ports",
        };
        let PublishedPort {
            address,
            host,
            guest,
            ..
        } = port;
        arguments.extend([option.to_owned(), format!("{address}/{host}:{guest}")]);
    }
    arguments.into_iter().map(OsString::from).collect()
}

/// Extracts the cause of a failure from the output of passt.
fn reason(messages: &str, status: &impl Display) -> String {
    let lines = messages.lines().map(str::trim);
    // passt drops its privileges if it runs as root, and prints a note about it.
    let lines = lines.filter(|line| !line.is_empty() && !line.contains("as root"));
    let reason = lines.collect::<Vec<_>>().join("; ");
    if reason.is_empty() {
        status.to_string()
    } else {
        reason
    }
}

/// Returns a function that converts the error for a resource.
fn refused(what: &'static str) -> impl Fn(io::Error) -> UserNetworkError {
    move |source| UserNetworkError::Host { what, source }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::os::unix::net::UnixDatagram;

    use rustix::net::sockopt::socket_send_buffer_size;

    use super::*;

    #[test]
    fn ports_become_arguments() {
        let ports = ["8080:80", "udp:0.0.0.0:5353:53"].map(|text| text.parse().unwrap());
        let arguments = arguments(7, &ports);
        let expected = [
            "--tcp-ports",
            "127.0.0.1/8080:80",
            "--udp-ports",
            "0.0.0.0/5353:53",
        ];
        assert!(arguments.ends_with(&expected.map(OsString::from)));
    }

    #[test]
    fn sockets_have_more_room_than_by_default() {
        let (default, _peer) = UnixStream::pair().unwrap();
        let default = socket_send_buffer_size(&default).unwrap();
        let (near, far) = socket_pair().unwrap();
        for socket in [near, far] {
            assert!(socket_send_buffer_size(&socket).unwrap() > default);
        }
    }

    #[test]
    fn a_missing_program_is_reported_with_its_socket() {
        let error = connect_to_passt(Path::new("/nothing/passt.sock")).unwrap_err();
        let message = error.to_string();
        assert!(
            message.starts_with("cannot connect to /nothing/passt.sock: "),
            "{message}"
        );
    }

    #[test]
    fn only_a_stream_socket_is_a_connection() {
        let (near, _far) = UnixStream::pair().unwrap();
        use_connection(near.into()).unwrap();
        let datagrams = UnixDatagram::unbound().unwrap();
        let null = File::open("/dev/null").unwrap();
        for other in [OwnedFd::from(datagrams), null.into()] {
            let error = use_connection(other).unwrap_err();
            assert!(matches!(error, UserNetworkError::NotAStream), "{error}");
        }
    }

    #[test]
    fn a_reason_has_no_notes_about_privileges() {
        let messages = "Started as root, will change to nobody.\nListen failed\nNo ports\n";
        assert_eq!(
            reason(messages, &"exit status: 1"),
            "Listen failed; No ports"
        );
        assert_eq!(reason("\n", &"exit status: 1"), "exit status: 1");
    }
}
