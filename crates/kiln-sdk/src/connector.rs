//! Connections of a client over a transport that the SDK does not know.

use std::fmt::Debug;
use std::os::unix::net::UnixStream;
use std::time::Instant;

use crate::Error;

/// Opens connections to the API of a VM on another host, for
/// [`Client::with_connector`](crate::Client::with_connector).
pub trait Connector: Debug + Send + Sync {
    /// Opens a connection that carries the bytes of one request, and those of its response. After
    /// an upgrade of the connection, for example for a console, it also carries the other protocol.
    ///
    /// The other end of the socket must be closed when the connection ends. The attempt fails if
    /// it is not complete at the `deadline`.
    ///
    /// # Errors
    ///
    /// Fails if there is no connection. The request was not sent in this case, so
    /// [`Error::HostNotReached`] and [`Error::Problem`] are suitable errors.
    fn connect(&self, deadline: Option<Instant>) -> Result<UnixStream, Error>;
}
