//! The errors of a disk server.

use std::io;
use std::path::PathBuf;
use std::time::Duration;

use kiln_disk_protocol::InvalidPieces;
use kiln_image::ImageError;
use kiln_message_socket::{MessageError, displayable};
use kiln_units::ByteSize;
use thiserror::Error;

/// The error of a disk server that does not provide an image.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ServerError {
    /// No server accepts connections.
    #[error("cannot connect to the disk server at {}: {source}", path.display())]
    Connect {
        /// The path of the socket.
        path: PathBuf,
        /// The error of the host.
        source: io::Error,
    },
    /// The socket that a client has passed for a new disk cannot be used.
    #[error(
        "the passed socket is not a non-blocking connection on which the disk server has answered \
         `hello`"
    )]
    NotGreeted,
    /// The file that a client has passed as the directory of the socket is not a directory.
    #[error("the passed file is not the directory of the socket of the disk server")]
    NotADirectory,
    /// The server reported a failure.
    #[error("the disk server failed: {message}")]
    Failed {
        /// The message of the server.
        message: String,
    },
    /// The connection failed, or the server sent an invalid message.
    #[error("the connection to the disk server failed: {0}")]
    Connection(#[from] MessageError),
    /// The server did not respond in time.
    #[error("the disk server did not respond within {timeout:?}")]
    Silent {
        /// The time limit.
        timeout: Duration,
    },
    /// The server did not provide a wanted range in time.
    #[error("the disk server did not provide {size} at position {position} within {timeout:?}")]
    Late {
        /// The start of the range, in bytes.
        position: u64,
        /// The size of the range.
        size: ByteSize,
        /// The time limit.
        timeout: Duration,
    },
    /// The server violated the protocol.
    #[error("the disk server violated the protocol: {0}")]
    Rule(&'static str),
    /// The server selected invalid sizes.
    #[error("the disk server violated the protocol: {0}")]
    Pieces(#[from] InvalidPieces),
    /// The cache file cannot be used.
    #[error("cannot use the cache file of the disk server: {0}")]
    File(#[from] ImageError),
    /// The cache file does not have the size of the disk.
    #[error("the cache file of the disk server has a size of {actual}, not {wanted}")]
    FileSize {
        /// The size of the file.
        actual: ByteSize,
        /// The size of the disk.
        wanted: ByteSize,
    },
    /// A restarted server uses another cache file, or describes another disk.
    #[error("the restarted disk server does not use the same cache file")]
    OtherFile,
}

impl ServerError {
    /// Returns the error for a failure that the server reported.
    pub(crate) fn failed(message: &str) -> Self {
        Self::Failed {
            message: displayable(message),
        }
    }
}
