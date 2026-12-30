//! The block devices and the open files of macOS.

use std::fs::File;
use std::io::{self, ErrorKind};
use std::path::Path;

use rustix::fs::OFlags;

use crate::ImageError;

/// Returns the error for a block device. This system neither returns its size like that of a file,
/// nor supports exclusive claims.
fn no_block_devices() -> ImageError {
    let detail = "block devices as images require Linux";
    ImageError::Open(io::Error::new(ErrorKind::Unsupported, detail))
}

/// Fails, because this system does not support block devices as images.
pub(crate) fn check_block_devices() -> Result<(), ImageError> {
    Err(no_block_devices())
}

/// Fails like [`check_block_devices`].
pub(crate) fn claim(_path: &Path) -> Result<File, ImageError> {
    Err(no_block_devices())
}

/// Returns false, because every open file of this system has access to its content.
pub(crate) fn is_location(_flags: OFlags) -> bool {
    false
}
