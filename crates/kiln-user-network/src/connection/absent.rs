//! The absence of connections to a network stack that Kiln has not started.
//!
//! A VM process on macOS can start gvproxy itself, because it has no jail. gvproxy also uses a
//! different length prefix on Unix sockets than on its standard streams.

use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;

use kiln_net::FrameStream;

use crate::UserNetworkError;

/// Fails, because such connections require Linux.
///
/// # Errors
///
/// Always.
pub fn connect_to_passt(socket: &Path) -> Result<FrameStream, UserNetworkError> {
    Err(UserNetworkError::NotConnected {
        socket: socket.to_owned(),
        source: unsupported(),
    })
}

/// Fails, because such connections require Linux.
///
/// # Errors
///
/// Always.
pub fn use_connection(_connection: OwnedFd) -> Result<FrameStream, UserNetworkError> {
    Err(UserNetworkError::Host {
        what: "a connection",
        source: unsupported(),
    })
}

/// Returns the error of all functions.
fn unsupported() -> io::Error {
    let detail = "network cards with a `socket` require Linux";
    io::Error::new(io::ErrorKind::Unsupported, detail)
}
