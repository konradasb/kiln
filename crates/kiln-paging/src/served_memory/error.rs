//! The errors of a memory server.

use std::io;
use std::path::PathBuf;
use std::time::Duration;

use kiln_memory::MemoryError;
use kiln_message_socket::{MessageError, NotAConnection, displayable};
use thiserror::Error;

/// The error of a memory server that does not provide memory.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ServerError {
    /// No server accepts connections.
    #[error("cannot connect to the memory server at {}: {source}", path.display())]
    Connect {
        /// The path of the socket.
        path: PathBuf,
        /// The error of the host.
        source: io::Error,
    },
    /// The passed file descriptor is not a connection to a server.
    #[error("the file descriptor for the memory server is {0}")]
    NotAConnection(#[from] NotAConnection),
    /// The server reported a failure.
    #[error("the memory server failed: {message}")]
    Failed {
        /// The message of the server.
        message: String,
    },
    /// The server closed the connection.
    #[error("the memory server closed the connection")]
    Closed,
    /// The server closed the connection, and no other server continued in time.
    #[error(
        "the guest waited for memory for {timeout:?}, and the memory server has not returned: \
         {reason}"
    )]
    NotReturned {
        /// The time limit.
        timeout: Duration,
        /// The reason for the end of the connection, or for the failure of the last attempt to
        /// connect.
        reason: String,
    },
    /// The memory of the server has another size than that of the guest.
    #[error("the memory server offers {offered} bytes of memory instead of {expected}")]
    OtherSize {
        /// The offered size.
        offered: u64,
        /// The size of the guest memory.
        expected: u64,
    },
    /// After a restart, the server provides other content.
    #[error("the memory server now offers the memory `{offered}` instead of `{expected}`")]
    OtherMemory {
        /// The identity of the offered memory.
        offered: String,
        /// The identity of the memory that the guest already has in part.
        expected: String,
    },
    /// The server did not respond in time.
    #[error("the memory server did not respond within {timeout:?}")]
    Silent {
        /// The time limit.
        timeout: Duration,
    },
    /// The server sent an invalid message.
    #[error("invalid message from the memory server: {0}")]
    NoMessage(#[from] serde_json::Error),
    /// The server violated the protocol.
    #[error("the memory server violated the protocol: {0}")]
    Rule(&'static str),
    /// An offered file cannot be read.
    #[error("cannot read the file offered by the memory server: {0}")]
    Offer(io::Error),
    /// The connection failed.
    #[error("the connection to the memory server failed: {0}")]
    Connection(io::Error),
}

impl ServerError {
    /// Returns the error for a failure that the server reported.
    pub(super) fn failed(message: &str) -> Self {
        Self::Failed {
            message: displayable(message),
        }
    }

    /// Returns the error for a server that offers this identity instead of the expected one.
    pub(super) fn other_memory(offered: &str, expected: &str) -> Self {
        Self::OtherMemory {
            offered: displayable(offered),
            expected: displayable(expected),
        }
    }
}

impl From<MessageError> for ServerError {
    fn from(error: MessageError) -> Self {
        match error {
            MessageError::Closed => Self::Closed,
            MessageError::Invalid(error) => Self::NoMessage(error),
            MessageError::Connection(error) => Self::Connection(error),
            MessageError::SeveralFiles => Self::Rule("a message with more than one file"),
            other => Self::Connection(io::Error::other(other)),
        }
    }
}

impl From<ServerError> for MemoryError {
    fn from(error: ServerError) -> Self {
        Self::NotSupplied {
            source: Box::new(error),
        }
    }
}
