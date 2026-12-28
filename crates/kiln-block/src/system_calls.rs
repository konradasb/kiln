//! Requests that the worker executes itself, with synchronous system calls.
//!
//! The worker uses them for files in memory, and for all files if the host forbids `io_uring`.

use std::io::{self, IoSlice};
use std::os::fd::{AsRawFd, BorrowedFd};

use kiln_memory::IoBuffers;
use kiln_units::ByteSize;
use kiln_virtio::QueueError;
use rustix::fs::{FallocateFlags, fallocate, fdatasync};
use rustix::io::pwritev;
use zerocopy::IntoBytes;

use crate::ring::Operation;

/// The maximum size of a single write. Before Linux writes a page to the page cache, it reads a
/// byte of each remaining page of the source, so the time for a large write grows with the square
/// of its size (`generic_perform_write` of Linux 6.12).
const MAX_WRITE: ByteSize = ByteSize::from_kib(64);

/// Returns whether a retry of a request may succeed.
pub(crate) fn is_temporary(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
    )
}

/// Returns the part of an operation that the worker executes at once: the first part of a large
/// write, and otherwise the whole operation.
///
/// # Errors
///
/// Fails like [`Buffers::take`](kiln_virtio::Buffers::take).
pub(crate) fn step_of(mut operation: Operation<'_>) -> Result<Operation<'_>, QueueError> {
    if let Operation::Write { buffers, .. } = &mut operation
        && buffers.size() > MAX_WRITE
    {
        *buffers = buffers.take(MAX_WRITE)?;
    }
    Ok(operation)
}

/// Executes an operation, and returns the number of bytes read or written. `list` contains the
/// buffers of the operation.
///
/// # Errors
///
/// Fails like the system call.
pub(crate) fn execute(
    file: BorrowedFd<'_>,
    operation: &Operation<'_>,
    list: &IoBuffers,
) -> io::Result<u32> {
    let vectors = list.vectors();
    // A chain is much shorter, and an offset is within a file.
    let count = libc::c_int::try_from(vectors.len()).unwrap_or(libc::c_int::MAX);
    let offset = |position: u64| libc::off_t::try_from(position).unwrap_or(libc::off_t::MAX);
    let size = match *operation {
        Operation::Read { position, .. } => {
            // SAFETY: the vectors contain addresses in guest memory, which `list` keeps mapped. The
            // guest expects changes of a device-writable buffer, and no reference to its memory
            // exists.
            unsafe { libc::preadv(file.as_raw_fd(), vectors.as_ptr(), count, offset(position)) }
        }
        Operation::Write {
            position,
            is_durable,
            ..
        } => {
            let flags = if is_durable { libc::RWF_DSYNC } else { 0 };
            let (file, offset) = (file.as_raw_fd(), offset(position));
            // SAFETY: the kernel only reads from the vectors, whose addresses are in guest memory,
            // which `list` keeps mapped.
            unsafe { libc::pwritev2(file, vectors.as_ptr(), count, offset, flags) }
        }
        Operation::WritePage { position, page, .. } => {
            let written = pwritev(file, &[IoSlice::new(page.as_bytes())], position)?;
            // A page is much smaller than 4 GiB.
            return Ok(u32::try_from(written).unwrap_or(u32::MAX));
        }
        Operation::Clear {
            position,
            size,
            clearing,
            ..
        } => {
            let mode = FallocateFlags::from_bits_retain(clearing.mode().cast_unsigned());
            fallocate(file, mode, position, size.as_u64())?;
            return Ok(0);
        }
        Operation::Flush { .. } => {
            fdatasync(file)?;
            return Ok(0);
        }
    };
    // A negative size is an error, and the buffers of a step are smaller than 4 GiB.
    u32::try_from(size).map_err(|_| io::Error::last_os_error())
}
