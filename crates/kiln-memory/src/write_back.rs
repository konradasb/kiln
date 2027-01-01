//! The write-back of a file to the disk.
//!
//! Linux assigns disk blocks to written data only at the write-back. An early request for a small
//! file lets the next sync of another file record the blocks of both in the journal.
//!
//! If a write-back fails, Linux treats the data as written, and removes it from the page cache at
//! any time. A reader then receives the old content of the disk, without an error.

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
    sync_file_range(file, start, length, libc::SYNC_FILE_RANGE_WRITE)
}

/// Checks that no write-back of the file has failed since the open of this descriptor, or since the
/// last error that it has reported. This function neither starts a write nor waits for one.
///
/// # Errors
///
/// Fails once after the host has lost data of the file. The next call can succeed.
pub fn check_write_back(file: &File) -> io::Result<()> {
    // The kernel waits only for the pages in the range, and then checks the whole file. No file
    // contains this byte.
    let flags = libc::SYNC_FILE_RANGE_WAIT_BEFORE;
    sync_file_range(file, i64::MAX - 1, 1, flags)
}

/// Calls `sync_file_range` with these arguments.
fn sync_file_range(file: &File, start: i64, length: i64, flags: libc::c_uint) -> io::Result<()> {
    // SAFETY: the file is open while it is borrowed, and the call takes no pointers.
    match unsafe { libc::sync_file_range(file.as_raw_fd(), start, length, flags) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(test)]
mod tests {
    use std::io::pipe;
    use std::os::fd::OwnedFd;

    use kiln_test_files::unlinked_file;

    use super::*;

    #[test]
    fn a_file_without_an_error_passes_the_check() {
        let file = unlinked_file(b"content");
        begin_write_back(&file, 0..7).unwrap();
        check_write_back(&file).unwrap();
        let (reader, _writer) = pipe().unwrap();
        check_write_back(&File::from(OwnedFd::from(reader))).unwrap_err();
    }
}
