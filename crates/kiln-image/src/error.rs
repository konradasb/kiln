//! Errors of images.

use std::io;

use kiln_direct_io::AlignmentError;
use kiln_units::ByteSize;
use thiserror::Error;

/// The reason why an image cannot be used.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ImageError {
    /// The file cannot be opened.
    #[error("cannot open the file: {0}")]
    Open(#[source] io::Error),
    /// The path or descriptor is neither a regular file nor a block device.
    #[error("an image must be a regular file or a block device")]
    WrongFileType,
    /// The access mode of a passed file does not allow the operations of the guest.
    #[error(
        "the file must be open for reading, for a writable image also for writing, and without \
         `O_APPEND`"
    )]
    WrongAccess,
    /// Another process uses the file, and at least one of the two writes to it.
    #[error("the file or block device is in use by another VM, or the host has mounted it")]
    InUse,
    /// The image has no content. This is the size of a network block device without a server.
    #[error("the image is empty")]
    Empty,
    /// The file cannot be locked.
    #[error("cannot lock the file: {0}")]
    Lock(#[source] io::Error),
    /// The size of the file or block device is unknown.
    #[error("cannot determine the size of the image: {0}")]
    Size(#[source] io::Error),
    /// The file cannot be used without the page cache of the host.
    #[error(transparent)]
    DirectIo(#[from] AlignmentError),
    /// The last block of a writable image is incomplete, so direct I/O cannot write to it.
    #[error(
        "direct I/O to the image requires a size that is a multiple of {block} bytes, not {size}"
    )]
    PartialBlock {
        /// The size of the image.
        size: ByteSize,
        /// The size of a block in bytes.
        block: u16,
    },
}
