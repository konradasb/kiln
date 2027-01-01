//! The requests to files that macOS provides in addition to those of POSIX.

pub(crate) mod rings;

use std::fs::File;
use std::io::{self, PipeReader};
use std::ops::Range;
use std::os::fd::{AsRawFd, BorrowedFd};

use kiln_units::ByteSize;
use rustix::event::PollFlags;
use rustix::fs::fstat;
use rustix::io::{Errno, ioctl_fionread, pwrite};

use crate::ring::Clearing;

/// Returns false. The worker executes all requests on this system, wherever a file is.
pub(crate) fn is_in_memory(_file: BorrowedFd<'_>) -> bool {
    false
}

/// Fails, because this system has no copy of a range in the kernel.
pub(crate) fn copy_file_range(
    _from: &File,
    _source: Option<&mut u64>,
    _to: &File,
    _target: Option<&mut u64>,
    _size: usize,
) -> Result<usize, Errno> {
    Err(Errno::NOSYS)
}

/// Replaces a range of a file with zeros. This system deallocates only whole blocks of the file
/// system, so zeros are written to the rest. The file system never writes to a block in place, so
/// allocated blocks have no advantage, and [`Clearing::Keep`] deallocates them too.
pub(crate) fn clear(
    file: BorrowedFd<'_>,
    position: u64,
    size: ByteSize,
    _clearing: Clearing,
) -> Result<(), Errno> {
    let end = position.checked_add(size.as_u64()).ok_or(Errno::INVAL)?;
    let block = u64::try_from(fstat(file)?.st_blksize).map_err(|_| Errno::INVAL)?;
    let first = position.checked_next_multiple_of(block);
    let first = first.ok_or(Errno::INVAL)?;
    let last = end.saturating_sub(end.checked_rem(block).ok_or(Errno::INVAL)?);
    if first >= last || deallocate(file, first..last).is_err() {
        return write_zeros(file, position..end);
    }
    write_zeros(file, position..first)?;
    write_zeros(file, last..end)
}

/// Deallocates whole blocks of a file, which then contain zeros.
#[expect(unsafe_code, reason = "no safe library provides this call")]
fn deallocate(file: BorrowedFd<'_>, range: Range<u64>) -> Result<(), Errno> {
    let offset = |value: u64| libc::off_t::try_from(value).map_err(|_| Errno::INVAL);
    let hole = libc::fpunchhole_t {
        fp_flags: 0,
        reserved: 0,
        fp_offset: offset(range.start)?,
        fp_length: offset(range.end.saturating_sub(range.start))?,
    };
    // SAFETY: the kernel only reads the description of the range during the call.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_PUNCHHOLE, &raw const hole) } == -1 {
        let error = io::Error::last_os_error();
        return Err(Errno::from_io_error(&error).unwrap_or(Errno::IO));
    }
    Ok(())
}

/// Writes zeros to a range of a file.
fn write_zeros(file: BorrowedFd<'_>, mut range: Range<u64>) -> Result<(), Errno> {
    static ZEROS: [u8; 64 << 10] = [0; 64 << 10];
    while !range.is_empty() {
        let left = range.end.saturating_sub(range.start);
        let size = usize::try_from(left).unwrap_or(ZEROS.len());
        let zeros = ZEROS.get(..size).unwrap_or(&ZEROS);
        let written = pwrite(file, zeros, range.start)?;
        if written == 0 {
            return Err(Errno::IO);
        }
        let written = u64::try_from(written).map_err(|_| Errno::IO)?;
        range.start = range.start.saturating_add(written);
    }
    Ok(())
}

/// Returns whether a pipe contains data. The results of a `poll` do not tell, because this system
/// reports a pipe without a writer as readable.
pub(crate) fn has_data(pipe: &PipeReader, _results: PollFlags) -> bool {
    ioctl_fionread(pipe).is_ok_and(|size| size > 0)
}
