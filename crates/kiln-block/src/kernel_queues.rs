//! The `io_uring` instances of a disk, restricted to its files.
//!
//! Requests through `io_uring` bypass seccomp filters, so a thread with an unrestricted ring could
//! open any file. A ring is therefore created before the filters apply, in a thread that does not
//! process guest input. The kernel then only accepts reads, writes and flushes of the registered
//! files.

use std::fmt;
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, RawFd};
use std::sync::{Mutex, MutexGuard, PoisonError};

use io_uring::register::Restriction;
use io_uring::{IoUring, opcode, squeue, types};

/// A registered file of a disk.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DiskFile {
    /// The base.
    Base,
    /// The overlay.
    Overlay,
    /// The frozen layer with this index.
    Layer(usize),
    /// A file that the image refers to, with its index among the served files.
    Referenced(usize),
}

impl DiskFile {
    /// Returns the index of the file among the served files of its disk.
    pub(crate) fn index(self) -> usize {
        match self {
            Self::Base => 0,
            Self::Overlay => 1,
            Self::Layer(number) => number.saturating_add(2),
            Self::Referenced(index) => index,
        }
    }

    /// Returns the index of the file among the registered files of a ring.
    pub(crate) fn registered(self) -> types::Fixed {
        // The number of files is always small enough.
        types::Fixed(u32::try_from(self.index()).unwrap_or(u32::MAX))
    }
}

/// The registration opcode `IORING_REGISTER_ENABLE_RINGS`, which activates a ring that was created
/// in the disabled state.
const ENABLE: u8 = 12;

/// Returns a ring for the files of a disk with at least `size` entries.
///
/// # Errors
///
/// Fails if the host does not allow `io_uring`, or if memory is insufficient.
pub(crate) fn queues_for<'disk>(
    files: impl Iterator<Item = BorrowedFd<'disk>>,
    size: u16,
) -> io::Result<IoUring> {
    let mut builder = IoUring::builder();
    // A forked process has its own rings, and must not keep the disk of this one open.
    builder.setup_r_disabled().dontfork();
    let queues = builder.build(size.into())?;
    let submitter = queues.submitter();
    let files: Vec<RawFd> = files.map(|file| file.as_raw_fd()).collect();
    // The kernel keeps registered files open until the ring is destroyed.
    submitter.register_files(&files)?;
    submitter.register_restrictions(&mut [
        // Linux versions after 6.12 apply the restrictions on registration only if at least one
        // opcode is listed. This opcode has no effect on an enabled ring.
        Restriction::register_op(ENABLE),
        Restriction::sqe_op(opcode::Readv::CODE),
        Restriction::sqe_op(opcode::Writev::CODE),
        Restriction::sqe_op(opcode::Write::CODE),
        Restriction::sqe_op(opcode::Fsync::CODE),
        Restriction::sqe_op(opcode::Fallocate::CODE),
        Restriction::sqe_flags_required(squeue::Flags::FIXED_FILE.bits()),
    ])?;
    submitter.register_enable_rings()?;
    Ok(queues)
}

/// The rings of a disk that are not in use by a driver. Each queue of the disk has one, or `None` if
/// the disk uses synchronous system calls.
pub(crate) struct SpareQueues {
    /// The number of entries, with those in use.
    count: usize,
    /// The rings.
    spare: Mutex<Vec<Option<IoUring>>>,
}

impl SpareQueues {
    /// Stores the rings.
    pub(crate) fn new(queues: Vec<Option<IoUring>>) -> Self {
        Self {
            count: queues.len(),
            spare: Mutex::new(queues),
        }
    }

    /// Takes the rings of one queue.
    ///
    /// # Errors
    ///
    /// Fails if the previous driver has not returned them.
    pub(crate) fn take(&self) -> io::Result<Option<IoUring>> {
        let queues = self.spare().pop();
        queues.ok_or_else(|| io::Error::other("the previous driver still has requests in flight"))
    }

    /// Returns the rings of one queue. No request may be in flight.
    pub(crate) fn put_back(&self, queues: Option<IoUring>) {
        self.spare().push(queues);
    }

    /// Returns whether no driver uses any of the rings.
    pub(crate) fn are_complete(&self) -> bool {
        self.spare().len() == self.count
    }

    /// Returns the rings that are not in use.
    fn spare(&self) -> MutexGuard<'_, Vec<Option<IoUring>>> {
        self.spare.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl fmt::Debug for SpareQueues {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The rings do not implement `Debug`.
        formatter
            .debug_struct("SpareQueues")
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
#[expect(unsafe_code, reason = "submits requests to the kernel")]
mod tests {
    use std::fs::File;
    use std::os::fd::AsFd;

    use io_uring::types::Fd;

    use super::*;

    /// Returns the kernel's result of a request.
    fn result_of(queues: &mut IoUring, entry: &squeue::Entry) -> i32 {
        // SAFETY: the entries of these tests contain no addresses for the kernel to write to, and
        // their path is a constant.
        unsafe { queues.submission().push(entry).unwrap() };
        queues.submit_and_wait(1).unwrap();
        queues.completion().next().unwrap().result()
    }

    #[test]
    fn a_ring_accepts_only_permitted_operations() {
        let file = File::open("/dev/null").unwrap();
        let mut queues = queues_for([file.as_fd()].into_iter(), 8).unwrap();
        let read = opcode::Readv::new(DiskFile::Base.registered(), std::ptr::null(), 0).build();
        assert_eq!(result_of(&mut queues, &read), 0);

        // The disk has no overlay.
        let missing =
            opcode::Readv::new(DiskFile::Overlay.registered(), std::ptr::null(), 0).build();
        assert_eq!(result_of(&mut queues, &missing), -libc::EBADF);

        let refused = -libc::EACCES;
        // An unregistered descriptor, even of an open file.
        let other = opcode::Readv::new(Fd(0), std::ptr::null(), 0).build();
        assert_eq!(result_of(&mut queues, &other), refused);
        let open = opcode::OpenAt::new(Fd(libc::AT_FDCWD), c"/etc/passwd".as_ptr()).build();
        assert_eq!(result_of(&mut queues, &open), refused);
        let socket = opcode::Socket::new(libc::AF_INET, libc::SOCK_STREAM, 0).build();
        assert_eq!(result_of(&mut queues, &socket), refused);
        // The registered files cannot be replaced.
        assert!(queues.submitter().unregister_files().is_err());
        assert!(queues.submitter().register_files_update(0, &[0]).is_err());
    }
}
