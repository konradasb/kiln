//! The creation of an `io_uring` that can access only the files of one disk.
//!
//! Requests through `io_uring` bypass seccomp filters, so a thread with an unrestricted ring could
//! open any file or create a socket. The kernel therefore accepts only reads, writes, flushes and
//! hints for the registered files. The restrictions cannot be removed.
//!
//! A ring must be created by a trusted thread: before the filters apply, or in the ring server.

use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};

use io_uring::register::Restriction;
use io_uring::{opcode, squeue, types};
use libc::{c_long, c_uint, c_void};

use crate::kernel_queues::RingDescription;

/// `IORING_SETUP_R_DISABLED`: the ring accepts no requests until it is enabled.
const DISABLED: u32 = 1 << 6;

/// `IORING_REGISTER_FILES`: registers files.
const REGISTER_FILES: c_uint = 2;

/// `IORING_REGISTER_RESTRICTIONS`: restricts a ring that is not enabled yet.
const REGISTER_RESTRICTIONS: c_uint = 11;

/// `IORING_REGISTER_ENABLE_RINGS`: enables a ring.
const ENABLE: u8 = 12;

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

/// Creates a ring for the files of a disk with at least `size` entries.
///
/// # Errors
///
/// Fails if the host does not allow `io_uring`, or if memory is insufficient.
pub(crate) fn create(
    files: &[BorrowedFd<'_>],
    size: u16,
) -> io::Result<(OwnedFd, RingDescription)> {
    let mut description = RingDescription::with_flags(DISABLED);
    // SAFETY: the kernel writes a `struct io_uring_params`, whose layout `RingDescription` has.
    let ring = check(unsafe {
        libc::syscall(
            libc::SYS_io_uring_setup,
            c_uint::from(size),
            &raw mut description,
        )
    })?;
    let ring = RawFd::try_from(ring).map_err(io::Error::other)?;
    // SAFETY: the call has returned a new descriptor.
    let ring = unsafe { OwnedFd::from_raw_fd(ring) };
    // The kernel keeps registered files open until the ring is destroyed.
    let files: Vec<RawFd> = files.iter().map(AsRawFd::as_raw_fd).collect();
    register(&ring, REGISTER_FILES, &files)?;
    let restrictions = [
        // Linux versions after 6.12 apply the restrictions on registration only if at least one
        // opcode is listed. This opcode has no effect on an enabled ring.
        Restriction::register_op(ENABLE),
        Restriction::sqe_op(opcode::Readv::CODE),
        Restriction::sqe_op(opcode::Writev::CODE),
        Restriction::sqe_op(opcode::Write::CODE),
        Restriction::sqe_op(opcode::Fsync::CODE),
        Restriction::sqe_op(opcode::Fallocate::CODE),
        Restriction::sqe_op(opcode::Fadvise::CODE),
        Restriction::sqe_flags_required(squeue::Flags::FIXED_FILE.bits()),
    ];
    register(&ring, REGISTER_RESTRICTIONS, &restrictions)?;
    register::<RawFd>(&ring, ENABLE.into(), &[])?;
    Ok((ring, description))
}

/// Registers values with a ring. `T` is the type of the kernel for this operation.
fn register<T>(ring: &OwnedFd, operation: c_uint, values: &[T]) -> io::Result<()> {
    let count = c_uint::try_from(values.len()).map_err(io::Error::other)?;
    let values: *const c_void = if values.is_empty() {
        std::ptr::null()
    } else {
        values.as_ptr().cast()
    };
    // SAFETY: the kernel only reads the values during the call. File descriptors have the type of
    // the kernel, and `Restriction` is a transparent wrapper of `struct io_uring_restriction`.
    let result = unsafe {
        libc::syscall(
            libc::SYS_io_uring_register,
            ring.as_raw_fd(),
            operation,
            values,
            count,
        )
    };
    check(result).map(drop)
}

/// Returns the result of a system call, or its error.
fn check(result: c_long) -> io::Result<c_long> {
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::os::fd::AsFd;
    use std::thread;
    use std::time::{Duration, Instant};

    use io_uring::types::Fd;

    use super::*;
    use crate::kernel_queues::KernelQueues;

    /// Returns the kernel's result of a request.
    fn result_of(queues: &mut KernelQueues, entry: &squeue::Entry) -> i32 {
        // SAFETY: the entries of these tests contain no addresses for the kernel to write to, and
        // their path is a constant.
        assert!(unsafe { queues.push(entry) });
        queues.submit().unwrap();
        loop {
            if let Some(completion) = queues.next_completion() {
                return completion.result;
            }
            thread::yield_now();
        }
    }

    #[test]
    fn hints_are_limited_and_have_no_visible_result() {
        let file = File::open("/dev/null").unwrap();
        let (ring, description) = create(&[file.as_fd()], 32).unwrap();
        let mut queues = KernelQueues::map(ring, description).unwrap();
        let read = opcode::Readv::new(DiskFile::Base.registered(), std::ptr::null(), 0);
        let read = read.build().user_data(7);
        for _ in 0..100 {
            for _ in 0..32 {
                queues.push_hint(DiskFile::Base, &(0..4096));
            }
            // Space remains for the requests.
            assert_eq!(result_of(&mut queues, &read), 0);
        }
        // The results of all hints have arrived, so others can follow.
        let deadline = Instant::now() + Duration::from_secs(60);
        while queues.hint_count() != 0 {
            assert_eq!(queues.next_completion(), None);
            assert!(Instant::now() < deadline, "a hint has no result");
        }
        queues.push_hint(DiskFile::Base, &(0..4096));
        assert!(queues.has_waiting());
    }

    #[test]
    fn a_ring_accepts_only_permitted_operations() {
        let file = File::open("/dev/null").unwrap();
        let (ring, description) = create(&[file.as_fd()], 8).unwrap();
        let duplicate = ring.try_clone().unwrap();
        let mut queues = KernelQueues::map(ring, description).unwrap();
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
        // The registered files and the restrictions cannot be replaced.
        for operation in 0..40 {
            if operation != c_uint::from(ENABLE) {
                assert!(
                    register(&duplicate, operation, &[0_u64; 8]).is_err(),
                    "{operation}"
                );
            }
        }
    }
}
