//! Connections to a passt process that somebody else has started.

use std::io::{self, ErrorKind};
use std::os::fd::OwnedFd;
use std::path::Path;

use kiln_net::FrameStream;
use kiln_unix_socket::connect_now;
use rustix::net::SocketType;
use rustix::net::sockopt::socket_type;

use crate::{UserNetworkError, refused};

/// Connects to a passt process, or to another program with the same protocol, that listens on this
/// Unix socket.
///
/// # Errors
///
/// Fails if no program listens on the socket, if this process may not connect to it, or if the
/// program does not accept the connection because it does not respond.
pub fn connect_to_passt(socket: &Path) -> Result<FrameStream, UserNetworkError> {
    let stream = connect_now(socket).and_then(|connection| FrameStream::new(connection.into()));
    stream.map_err(|error| UserNetworkError::NotConnected {
        socket: socket.to_owned(),
        source: match error.kind() {
            ErrorKind::WouldBlock => {
                io::Error::other("the program does not accept connections at present")
            }
            _ => error,
        },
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
    use std::os::unix::net::{UnixDatagram, UnixListener, UnixStream};
    use std::{env, fs, iter, process};

    use rustix::net::listen;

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
    fn a_program_that_does_not_respond_is_reported() {
        let path = env::temp_dir().join(format!("kiln-passt-{}", process::id()));
        let listener = UnixListener::bind(&path).unwrap();
        // The standard library lets thousands of connections wait on Linux.
        listen(&listener, 1).unwrap();
        let _waiting: Vec<_> = iter::from_fn(|| connect_now(&path).ok()).collect();
        let error = connect_to_passt(&path).unwrap_err();
        fs::remove_file(&path).unwrap();
        let expected = "the program does not accept connections at present";
        assert!(error.to_string().ends_with(expected), "{error}");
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
