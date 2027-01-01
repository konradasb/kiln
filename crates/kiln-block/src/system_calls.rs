//! Requests that the worker executes itself, with synchronous system calls.
//!
//! The worker uses them for files in memory, and for all files if the host has no
//! `io_uring` or forbids it.

use std::io::{self, IoSlice};
use std::os::fd::{AsRawFd, BorrowedFd};

use kiln_memory::IoBuffers;
use kiln_units::ByteSize;
use kiln_virtio::QueueError;
use rustix::io::pwritev;
use zerocopy::IntoBytes;

use crate::ring::Operation;
use crate::system;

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
    let size = match *operation {
        Operation::Read { position, .. } => read_to_guest(file, list, position)?,
        Operation::Write { position, .. } => write_from_guest(file, list, position)?,
        Operation::WritePage { position, page, .. } => {
            pwritev(file, &[IoSlice::new(page.as_bytes())], position)?
        }
        Operation::Clear {
            position,
            size,
            clearing,
            ..
        } => {
            system::clear(file, position, size, clearing)?;
            0
        }
        Operation::Flush { .. } => {
            kiln_file_sync::sync_data(&file)?;
            0
        }
    };
    // The buffers of a step are smaller than 4 GiB.
    Ok(u32::try_from(size).unwrap_or(u32::MAX))
}

/// Reads from a position of a file to buffers in guest memory. Returns the number of bytes.
#[expect(unsafe_code, reason = "passes addresses in guest memory to the kernel")]
fn read_to_guest(file: BorrowedFd<'_>, list: &IoBuffers, position: u64) -> io::Result<usize> {
    let vectors = list.vectors();
    // A chain is much shorter, and an offset is within a file.
    let count = libc::c_int::try_from(vectors.len()).unwrap_or(libc::c_int::MAX);
    let position = libc::off_t::try_from(position).unwrap_or(libc::off_t::MAX);
    // SAFETY: the vectors contain addresses in guest memory, which `list` keeps mapped. The guest
    // expects changes of a device-writable buffer, and no reference to its memory exists.
    let size = unsafe { libc::preadv(file.as_raw_fd(), vectors.as_ptr(), count, position) };
    usize::try_from(size).map_err(|_| io::Error::last_os_error())
}

/// Writes the content of buffers in guest memory at a position of a file. Returns the number of
/// bytes.
#[expect(unsafe_code, reason = "passes addresses in guest memory to the kernel")]
fn write_from_guest(file: BorrowedFd<'_>, list: &IoBuffers, position: u64) -> io::Result<usize> {
    let vectors = list.vectors();
    // A chain is much shorter, and an offset is within a file.
    let count = libc::c_int::try_from(vectors.len()).unwrap_or(libc::c_int::MAX);
    let position = libc::off_t::try_from(position).unwrap_or(libc::off_t::MAX);
    // SAFETY: the kernel only reads from the vectors, whose addresses are in guest memory, which
    // `list` keeps mapped.
    let size = unsafe { libc::pwritev(file.as_raw_fd(), vectors.as_ptr(), count, position) };
    usize::try_from(size).map_err(|_| io::Error::last_os_error())
}
