//! The choice between `io_uring` and synchronous system calls.
//!
//! `io_uring` lets a worker continue during a request. It has two disadvantages:
//!
//! - Some hosts forbid it, by a setting of the kernel or by the seccomp profile of a container.
//! - It passes writes to the page cache of many file systems to a thread of the kernel, for example
//!   those to ext4 and to block devices. The switch to this thread and back takes longer than the
//!   copy of a few pages.
//!
//! A worker that executes a request itself can wait for the storage. It should therefore serve only
//! this disk, or only this queue if it executes all requests.

use std::io::ErrorKind;

use io_uring::IoUring;

use crate::Disk;

/// The method of a disk for its requests to the host's kernel.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IoMethod {
    /// `io_uring` for all requests that can wait for the storage.
    IoUring,
    /// `io_uring`, except for small writes and for compressed parts of an image. The worker processes
    /// them itself, and may wait for the storage.
    SynchronousWrites,
    /// Synchronous system calls. The worker executes all requests, and waits for the storage.
    Synchronous,
}

impl IoMethod {
    /// Returns the fastest method for a disk that this host permits.
    #[must_use]
    pub fn of_disk(disk: &Disk) -> Self {
        if !is_io_uring_permitted() {
            Self::Synchronous
        } else if disk.has_storage_for_writes() || disk.has_encoded_parts() {
            Self::SynchronousWrites
        } else {
            Self::IoUring
        }
    }
}

/// Returns whether the host permits `io_uring` to this process.
///
/// The creation of a ring takes much longer than a refusal. This function therefore requests a ring
/// without entries: a host that permits rings reports the invalid size.
fn is_io_uring_permitted() -> bool {
    let refusal = IoUring::new(0).map_err(|error| error.kind());
    refusal.is_err_and(|kind| kind == ErrorKind::InvalidInput)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_query_matches_the_creation_of_a_ring() {
        assert_eq!(is_io_uring_permitted(), IoUring::new(1).is_ok());
    }
}
