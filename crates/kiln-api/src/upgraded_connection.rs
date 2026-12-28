//! Upgrade of an HTTP connection to another protocol.

use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;

/// The name of the console protocol for the header `Upgrade`. After the response, the connection
/// carries the console output of the guest in one direction and its input in the other, without
/// framing, until either side closes it.
pub const CONSOLE_PROTOCOL: &str = "kiln-console";

/// The name of the vsock protocol for the header `Upgrade`. After the response, the connection is
/// equivalent to one to the vsock socket of the VM: the client sends `connect PORT` and a line
/// feed, and receives a line with the result.
pub const VSOCK_PROTOCOL: &str = "kiln-vsock";

/// The name of the debugger protocol for the header `Upgrade`. After the response, the connection
/// carries the remote protocol of GDB, until either side closes it.
pub const DEBUGGER_PROTOCOL: &str = "kiln-debugger";

/// The name of the migration protocol for the header `Upgrade`. After the response, the connection
/// carries the VM from its source to this process, and the replies of this process.
pub const MIGRATION_PROTOCOL: &str = "kiln-migration";

/// A protocol to which a client can switch from HTTP.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Protocol {
    /// The console.
    Console,
    /// The vsock.
    Vsock,
    /// A debugger of the guest kernel.
    Debugger,
    /// The arrival of a migrated VM.
    Migration,
}

impl Protocol {
    /// Returns the name for the header `Upgrade`.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Console => CONSOLE_PROTOCOL,
            Self::Vsock => VSOCK_PROTOCOL,
            Self::Debugger => DEBUGGER_PROTOCOL,
            Self::Migration => MIGRATION_PROTOCOL,
        }
    }
}

/// The connection of a client that switches from HTTP to another protocol.
#[derive(Debug)]
pub struct UpgradedConnection {
    /// The non-blocking connection.
    pub stream: UnixStream,
    /// The bytes to send first: the response to the request.
    pub greeting: Vec<u8>,
    /// The bytes that the client has sent after its request. They are empty for the vsock and the
    /// migration protocols.
    pub input: Vec<u8>,
}

/// The connection of a request, for operations that take it over, and what arrived besides the
/// request.
#[derive(Debug)]
pub(crate) struct Line<'connection> {
    /// The connection.
    pub(crate) stream: &'connection UnixStream,
    /// The bytes after the request.
    pub(crate) received: &'connection [u8],
    /// The files that arrived with the request.
    pub(crate) files: Vec<OwnedFd>,
}

impl Line<'_> {
    /// Returns this connection for its use with another protocol.
    pub(crate) fn upgrade(self, protocol: Protocol) -> io::Result<UpgradedConnection> {
        let protocol = protocol.name();
        let greeting = format!(
            "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: {protocol}\r\n\r\n"
        );
        Ok(UpgradedConnection {
            stream: self.stream.try_clone()?,
            greeting: greeting.into_bytes(),
            input: self.received.to_vec(),
        })
    }
}
