//! The block devices and the open files of Linux.
#![expect(clippy::unnecessary_wraps, reason = "the functions of macOS can fail")]

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use rustix::fs::OFlags;

use crate::ImageError;

/// Succeeds, because this system supports block devices as images.
pub(crate) fn check_block_devices() -> Result<(), ImageError> {
    Ok(())
}

/// Claims a block device exclusively. A file lock applies to an inode, and a device can have many
/// device nodes. This claim applies to the device itself, and conflicts with a mount on the host.
pub(crate) fn claim(path: &Path) -> Result<File, ImageError> {
    let mut options = OpenOptions::new();
    let claim = options.read(true).custom_flags(libc::O_EXCL).open(path);
    claim.map_err(|error| match error.kind() {
        io::ErrorKind::ResourceBusy => ImageError::InUse,
        _ => ImageError::Open(error),
    })
}

/// Returns whether a file with these flags is open only as a location, without access to its
/// content.
pub(crate) fn is_location(flags: OFlags) -> bool {
    flags.contains(OFlags::PATH)
}
