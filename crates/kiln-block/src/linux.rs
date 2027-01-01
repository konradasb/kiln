//! The requests to files that Linux provides in addition to those of POSIX, and `io_uring`.

pub(crate) mod rings;

use std::io::PipeReader;
use std::os::fd::BorrowedFd;

use kiln_units::ByteSize;
use rustix::event::PollFlags;
pub(crate) use rustix::fs::copy_file_range;
use rustix::fs::{FallocateFlags, FileType, fallocate, fstat, fstatfs};
use rustix::io::Errno;

use crate::ring::Clearing;

/// Returns whether the content of a file is on a tmpfs.
pub(crate) fn is_in_memory(file: BorrowedFd<'_>) -> bool {
    // For a block device, `fstatfs` describes the file system of the device node. This is usually
    // devtmpfs, which has the magic number of a tmpfs.
    let is_regular = fstat(file)
        .is_ok_and(|status| FileType::from_raw_mode(status.st_mode) == FileType::RegularFile);
    is_regular && fstatfs(file).is_ok_and(|system| system.f_type == libc::TMPFS_MAGIC)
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
