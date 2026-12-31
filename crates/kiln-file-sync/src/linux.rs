//! The system calls of Linux. The kernel also empties the volatile cache of the drive.

use std::os::fd::BorrowedFd;

use rustix::fs::{fdatasync, fsync};
use rustix::io::Errno;

/// Makes the content and the attributes of a file durable.
pub(crate) fn sync_all(file: BorrowedFd<'_>) -> Result<(), Errno> {
    fsync(file)
}

/// Makes the content of a file durable.
pub(crate) fn sync_data(file: BorrowedFd<'_>) -> Result<(), Errno> {
    fdatasync(file)
}
