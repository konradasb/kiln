//! Early write-back of a file to the disk.
//!
//! Linux assigns disk blocks to written data only at the write-back. An early request for a small
//! file lets the next sync of another file record the blocks of both in the journal.

use std::fs::File;
use std::io;
use std::ops::Range;
use std::os::fd::AsRawFd;

/// Starts the write-back of a part of a file without waiting for its completion. The data is
/// durable only after a sync.
///
/// # Errors
///
/// Fails if the file does not support the operation, or if a previous write-back failed.
pub fn begin_write_back(file: &File, positions: Range<u64>) -> io::Result<()> {
    let length = positions.end.saturating_sub(positions.start);
    if length == 0 {
        // A size of zero would mean the whole file.
        return Ok(());
    }
    let too_large = |_| io::Error::from(io::ErrorKind::InvalidInput);
    let start = i64::try_from(positions.start).map_err(too_large)?;
    let length = i64::try_from(length).map_err(too_large)?;
    let flags = libc::SYNC_FILE_RANGE_WRITE;
    // SAFETY: the file is open while it is borrowed, and the call takes no pointers.
    match unsafe { libc::sync_file_range(file.as_raw_fd(), start, length, flags) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}
