//! Connections to a passt process that somebody else has started.

use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;

use kiln_net::FrameStream;
use rustix::net::SocketType;
use rustix::net::sockopt::socket_type;

use crate::{UserNetworkError, refused};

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

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::os::unix::net::UnixDatagram;

    use super::*;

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
}
