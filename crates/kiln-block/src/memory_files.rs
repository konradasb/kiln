//! Requests to files on a tmpfs, which are in the memory of the host.
//!
//! `io_uring` hands every request to a tmpfs to a kernel thread, because a tmpfs does not support
//! non-blocking requests (`FMODE_NOWAIT`). The switch to this thread and back takes longer than the
//! copy of a few pages. The worker therefore makes the copy itself, which waits for storage only if
//! the host has swapped the pages out.
//!
//! The copy of a large read takes much longer than the switch. The worker therefore shares these
//! reads with the kernel thread, so that both copy in parallel.

use std::os::fd::BorrowedFd;

use kiln_units::ByteSize;
use rustix::fs::{FileType, fstat, fstatfs};

use crate::ring::Operation;

/// The size of the largest read that the worker does not share with the kernel.
const MAX_READ: ByteSize = ByteSize::from_kib(64);

/// The thread that executes an operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Executor {
    /// A thread of the kernel, through `io_uring`.
    Kernel,
    /// The worker.
    Worker,
    /// The worker, unless writes have recently waited for the storage.
    WorkerWhileFast,
    /// The one that is available first.
    Either,
}

/// Returns whether the content of a file is on a tmpfs.
pub(crate) fn is_in_memory(file: BorrowedFd<'_>) -> bool {
    // For a block device, `fstatfs` describes the file system of the device node. This is usually
    // devtmpfs, which has the magic number of a tmpfs.
    let is_regular = fstat(file)
        .is_ok_and(|status| FileType::from_raw_mode(status.st_mode) == FileType::RegularFile);
    is_regular && fstatfs(file).is_ok_and(|system| system.f_type == libc::TMPFS_MAGIC)
}

/// Returns the executor of an operation on a file in memory.
pub(crate) fn executor_of(operation: &Operation<'_>) -> Executor {
    match operation {
        Operation::Read { buffers, .. } if buffers.size() > MAX_READ => Executor::Either,
        Operation::Read { .. } | Operation::Write { .. } | Operation::Flush { .. } => {
            Executor::Worker
        }
        // The deallocation of many pages takes long.
        Operation::Clear { .. } | Operation::WritePage { .. } => Executor::Kernel,
    }
}
