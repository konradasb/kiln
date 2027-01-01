//! The system calls of Linux. The kernel also empties the volatile cache of the drive.

use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};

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

/// Starts the write-back of this part of a file.
pub(crate) fn begin_write_back(file: BorrowedFd<'_>, start: i64, length: i64) -> io::Result<()> {
    sync_file_range(file, start, length, libc::SYNC_FILE_RANGE_WRITE)
}

/// Returns the error of an earlier write-back that this open file has not reported yet.
pub(crate) fn check_write_back(file: BorrowedFd<'_>) -> io::Result<()> {
    // The kernel waits only for the pages in the range, and then checks the whole file. No file
    // contains this byte.
    let flags = libc::SYNC_FILE_RANGE_WAIT_BEFORE;
    sync_file_range(file, i64::MAX - 1, 1, flags)
}

/// Calls `sync_file_range` with these arguments.
#[expect(unsafe_code, reason = "no safe wrapper of the system call exists")]
fn sync_file_range(
    file: BorrowedFd<'_>,
    start: i64,
    length: i64,
    flags: libc::c_uint,
) -> io::Result<()> {
    // SAFETY: the file is open while it is borrowed, and the call takes no pointers.
    match unsafe { libc::sync_file_range(file.as_raw_fd(), start, length, flags) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}
