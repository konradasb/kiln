//! The requests to files that Linux provides in addition to those of POSIX, and `io_uring`.

pub(crate) mod rings;

use std::io::{self, IoSlice, PipeReader};
use std::os::fd::{AsRawFd, BorrowedFd};

use kiln_memory::IoBuffers;
use kiln_units::ByteSize;
use rustix::event::PollFlags;
pub(crate) use rustix::fs::copy_file_range;
use rustix::fs::{FallocateFlags, FileType, fallocate, fdatasync, fstat, fstatfs};
use rustix::io::{Errno, ReadWriteFlags, pwritev2};

use crate::ring::Clearing;

/// Returns whether the content of a file is on a tmpfs.
pub(crate) fn is_in_memory(file: BorrowedFd<'_>) -> bool {
    // For a block device, `fstatfs` describes the file system of the device node. This is usually
    // devtmpfs, which has the magic number of a tmpfs.
    let is_regular = fstat(file)
        .is_ok_and(|status| FileType::from_raw_mode(status.st_mode) == FileType::RegularFile);
    is_regular && fstatfs(file).is_ok_and(|system| system.f_type == libc::TMPFS_MAGIC)
}

/// Writes bytes at a position of a file. A durable write returns when its data is on the storage.
pub(crate) fn write(
    file: BorrowedFd<'_>,
    bytes: &[u8],
    position: u64,
    is_durable: bool,
) -> Result<usize, Errno> {
    let flags = if is_durable {
        ReadWriteFlags::DSYNC
    } else {
        ReadWriteFlags::empty()
    };
    pwritev2(file, &[IoSlice::new(bytes)], position, flags)
}

/// Writes the content of buffers in guest memory at a position of a file. Returns the number of
/// bytes.
#[expect(unsafe_code, reason = "passes addresses in guest memory to the kernel")]
pub(crate) fn write_from_guest(
    file: BorrowedFd<'_>,
    list: &IoBuffers,
    position: u64,
    is_durable: bool,
) -> io::Result<usize> {
    let vectors = list.vectors();
    // A chain is much shorter, and an offset is within a file.
    let count = libc::c_int::try_from(vectors.len()).unwrap_or(libc::c_int::MAX);
    let position = libc::off_t::try_from(position).unwrap_or(libc::off_t::MAX);
    let flags = if is_durable { libc::RWF_DSYNC } else { 0 };
    let (file, vectors) = (file.as_raw_fd(), vectors.as_ptr());
    // SAFETY: the kernel only reads from the vectors, whose addresses are in guest memory, which
    // `list` keeps mapped.
    let size = unsafe { libc::pwritev2(file, vectors, count, position, flags) };
    usize::try_from(size).map_err(|_| io::Error::last_os_error())
}

/// Replaces a range of a file with zeros.
pub(crate) fn clear(
    file: BorrowedFd<'_>,
    position: u64,
    size: ByteSize,
    clearing: Clearing,
) -> Result<(), Errno> {
    fallocate(file, mode_of(clearing), position, size.as_u64())
}

/// Makes the data of a file durable.
pub(crate) fn sync_data(file: BorrowedFd<'_>) -> Result<(), Errno> {
    fdatasync(file)
}

/// Returns whether a pipe contains data, after a `poll` with these results.
pub(crate) fn has_data(_pipe: &PipeReader, results: PollFlags) -> bool {
    results.contains(PollFlags::IN)
}

/// Returns the mode of `fallocate`.
fn mode_of(clearing: Clearing) -> FallocateFlags {
    let mode = match clearing {
        Clearing::Deallocate => FallocateFlags::PUNCH_HOLE,
        Clearing::Keep => FallocateFlags::ZERO_RANGE,
    };
    mode | FallocateFlags::KEEP_SIZE
}
