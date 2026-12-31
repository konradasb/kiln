//! File and directory copies between host and guest, with an untrusted sender.
//!
//! The sender reads a directory tree with [`send`], and the receiver recreates it with
//! [`Destination`]. Host and guest use the same code, because both can be the sender. The receiver
//! does not trust the sender: a malicious guest must not write outside the destination that the
//! user has specified.
#![deny(unsafe_code)]

mod closing;
mod destination;
mod source;

use std::io;
use std::path::PathBuf;

use kiln_units::ByteSize;
use thiserror::Error;

pub use destination::Destination;
pub use source::{Piece, send};

/// Error while copying files.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum CopyError {
    /// A file operation failed.
    #[error("cannot {action} {}: {source}", path.display())]
    Refused {
        /// The operation.
        action: &'static str,
        /// The file or directory.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The file is a socket, a device or a pipe.
    #[error("{} is not a regular file, a directory or a symbolic link", .0.display())]
    NothingToCopy(PathBuf),
    /// A name is not valid UTF-8.
    #[error("the name of {} is not valid UTF-8", .0.display())]
    UnreadableName(PathBuf),
    /// The sender sent an invalid file name.
    #[error("the sender sent an invalid file name: {0:?}")]
    InvalidName(String),
    /// The sender sent a symbolic link as the copy itself.
    #[error("the sender sent a symbolic link in place of {}", .0.display())]
    LinkAsCopy(PathBuf),
    /// The sender sent nothing.
    #[error("the sender sent no file for {}", .0.display())]
    NothingSent(PathBuf),
    /// The sender sent content without a file.
    #[error("the sender sent content that does not belong to a file")]
    StrayContent,
    /// The destination of a file is an existing directory.
    #[error("{} is a directory", .0.display())]
    IsDirectory(PathBuf),
    /// The sender sent more than [`Destination::with_max_size`] permits.
    #[error("the sender sent more than the maximum size of {max_size}")]
    TooLarge {
        /// The maximum size.
        max_size: ByteSize,
    },
}

#[cfg(test)]
mod tests;
