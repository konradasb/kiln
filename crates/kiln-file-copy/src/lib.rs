//! File and directory copies between host and guest, with an untrusted sender.
//!
//! The sender reads a directory tree with [`send`], and the receiver recreates it with
//! [`Destination`]. Host and guest use the same code, because both can be the sender. The receiver
//! does not trust the sender: a malicious guest must not write outside the destination that the
//! user has specified.
#![deny(unsafe_code)]

mod closing;
mod destination;
mod named_directory;
mod source;

use std::io;
use std::path::{Path, PathBuf};

use kiln_units::ByteSize;
use thiserror::Error;

pub use destination::Destination;
pub use source::{Piece, send};

/// Error while copying files. The message contains no control characters from file names, because
/// the sender must not control the terminal in which a program prints the error.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum CopyError {
    /// A file operation failed.
    #[error("cannot {action} {}: {source}", printable(path))]
    Refused {
        /// The operation.
        action: &'static str,
        /// The file or directory.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The file is a socket, a device or a pipe.
    #[error("{} is not a regular file, a directory or a symbolic link", printable(.0))]
    NothingToCopy(PathBuf),
    /// A name is not valid UTF-8.
    #[error("the name of {} is not valid UTF-8", printable(.0))]
    UnreadableName(PathBuf),
    /// The sender sent an invalid file name.
    #[error("the sender sent an invalid file name: {0:?}")]
    InvalidName(String),
    /// The sender sent a symbolic link as the copy itself.
    #[error("the sender sent a symbolic link in place of {}", printable(.0))]
    LinkAsCopy(PathBuf),
    /// The path of the destination leads through a symbolic link of another user, to a directory
    /// that does not belong to this user.
    #[error(
        "the path {} leads through the symbolic link {} of another user, who does not own its \
         target: use the path of the target instead",
        printable(path),
        printable(link)
    )]
    ForeignLink {
        /// The path of the destination.
        path: PathBuf,
        /// The link.
        link: PathBuf,
    },
    /// The sender sent nothing.
    #[error("the sender sent no file for {}", printable(.0))]
    NothingSent(PathBuf),
    /// The sender sent content without a file.
    #[error("the sender sent content that does not belong to a file")]
    StrayContent,
    /// The destination of a file is an existing directory.
    #[error("{} is a directory", printable(.0))]
    IsDirectory(PathBuf),
    /// The sender sent more than [`Destination::with_max_size`] permits.
    #[error("the sender sent more than the maximum size of {max_size}")]
    TooLarge {
        /// The maximum size.
        max_size: ByteSize,
    },
}

/// Returns a path with a replacement character for each control character.
fn printable(path: &Path) -> String {
    let path = path.display().to_string();
    path.replace(char::is_control, "\u{fffd}")
}

#[cfg(test)]
mod tests;
