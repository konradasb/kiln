//! System calls that another process executes for a confined thread.
//!
//! A seccomp filter sees only the arguments of a system call, and not the memory to which they
//! point. It can therefore not tell a harmless `io_uring` from one that can create sockets. Instead
//! of a decision, the filter can stop the calling thread and pass the call to another process,
//! which answers it with a file descriptor of its own or with an error (`SECCOMP_RET_USER_NOTIF`).
//!
//! A signal interrupts a trapped call, which the kernel then restarts as a new one. The other
//! process would receive the call twice, although it may already have given up what the call asks
//! for. After the first receipt, only fatal signals can therefore interrupt a call. This requires
//! Linux 5.19.
//!
//! All threads and processes that inherit the filter use the same [`TrapListener`].

use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};

use libc::{c_int, c_ulong, sock_fprog};
use rustix::fs::{AtFlags, FileType, StatxFlags, statx};
use seccompiler::BpfProgram;

/// Receives the trapped system calls of all threads with a filter.
#[derive(Debug)]
pub struct TrapListener(OwnedFd);

/// A thread that waits for the result of a system call.
#[derive(Debug)]
#[must_use = "the thread waits for an answer"]
pub struct TrappedCall {
    /// The ID of the call.
    id: u64,
    /// The first argument.
    first_argument: u64,
}

impl TrappedCall {
    /// Returns the first argument of the call.
    #[must_use]
    pub fn first_argument(&self) -> u64 {
        self.first_argument
    }
}

impl TrapListener {
    /// Installs a filter for the calling thread.
    ///
    /// # Errors
    ///
    /// Fails with [`ErrorKind::ResourceBusy`] if the thread already has a filter with a listener.
    pub(crate) fn install(filter: &BpfProgram) -> io::Result<Self> {
        let length = filter.len().try_into();
        let program = sock_fprog {
            len: length.map_err(|_| io::Error::from(ErrorKind::InvalidInput))?,
            // The kernel only reads the program.
            filter: filter.as_ptr().cast_mut().cast(),
        };
        // SAFETY: the call has no pointers.
        check(unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) }.into())?;
        let install = |flags: c_ulong| {
            // SAFETY: `program` describes the instructions of `filter`, which have the layout of
            // `sock_filter`, and both outlive the call.
            check(unsafe {
                libc::syscall(
                    libc::SYS_seccomp,
                    libc::SECCOMP_SET_MODE_FILTER,
                    libc::SECCOMP_FILTER_FLAG_NEW_LISTENER | flags,
                    &raw const program,
                )
            })
        };
        let listener = match install(libc::SECCOMP_FILTER_FLAG_WAIT_KILLABLE_RECV) {
            // Linux before version 5.19 does not know the flag.
            Err(error) if error.kind() == ErrorKind::InvalidInput => install(0)?,
            installed => installed?,
        };
        let listener = RawFd::try_from(listener).map_err(io::Error::other)?;
        // SAFETY: the call has returned a new descriptor.
        Ok(Self(unsafe { OwnedFd::from_raw_fd(listener) }))
    }

    /// Returns whether the file is a listener. Another process may have sent a different file, and
    /// its storage may not respond.
    #[must_use]
    pub fn is_genuine(&self) -> bool {
        self.has_no_storage() && self.knows_its_requests()
    }

    /// Returns whether the kernel has created the file without a file system. Only such a file has
    /// no type. Unlike `fstat`, the call never asks a FUSE or NFS server.
    fn has_no_storage(&self) -> bool {
        let without_wait = AtFlags::EMPTY_PATH | AtFlags::STATX_DONT_SYNC;
        statx(&self.0, c"", without_wait, StatxFlags::TYPE).is_ok_and(|status| {
            FileType::from_raw_mode(status.stx_mode.into()) == FileType::Unknown
        })
    }

    /// Returns whether the file accepts a request for a listener. A file with storage would pass it
    /// to its file system.
    fn knows_its_requests(&self) -> bool {
        // The IDs of the kernel begin with a random number, so this one very likely has no call.
        let mut id = 0_u64;
        let checked = self.request_uninterrupted(libc::SECCOMP_IOCTL_NOTIF_ID_VALID, &raw mut id);
        checked.map_or_else(|error| error.kind() == ErrorKind::NotFound, |_| true)
    }

    /// Waits for the next call. Returns `None` if its thread has ended in the meantime, or if the
    /// wait was interrupted.
    ///
    /// # Errors
    ///
    /// Fails if the kernel refuses the request.
    pub fn receive(&self) -> io::Result<Option<TrappedCall>> {
        // SAFETY: all bytes of the structure may be zero, as the kernel requires.
        let mut call: libc::seccomp_notif = unsafe { std::mem::zeroed() };
        match self.request(libc::SECCOMP_IOCTL_NOTIF_RECV, &raw mut call) {
            Ok(_) => Ok(Some(TrappedCall {
                id: call.id,
                first_argument: call.data.args[0],
            })),
            Err(error) if [ErrorKind::NotFound, ErrorKind::Interrupted].contains(&error.kind()) => {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    /// Returns a duplicate of a file to the calling thread, as the result of its system call. The
    /// file is closed if the thread starts a program.
    ///
    /// # Errors
    ///
    /// Fails if the thread has ended, or if its process has too many open files. In the second
    /// case, the thread still waits.
    pub fn answer_with_file(&self, call: &TrappedCall, file: BorrowedFd<'_>) -> io::Result<()> {
        let mut addition = libc::seccomp_notif_addfd {
            id: call.id,
            flags: 0,
            srcfd: file.as_raw_fd().cast_unsigned(),
            newfd: 0,
            newfd_flags: libc::O_CLOEXEC.cast_unsigned(),
        };
        let number =
            self.request_uninterrupted(libc::SECCOMP_IOCTL_NOTIF_ADDFD, &raw mut addition)?;
        self.answer(call, number.into(), 0)
    }

    /// Makes the system call fail with the number of this error.
    ///
    /// # Errors
    ///
    /// Fails if the thread has ended.
    pub fn refuse(&self, call: &TrappedCall, error: &io::Error) -> io::Result<()> {
        let number = error.raw_os_error().unwrap_or(libc::EINVAL);
        self.answer(call, 0, number.saturating_neg())
    }

    /// Ends a system call with a result or a negative error number.
    fn answer(&self, call: &TrappedCall, value: i64, error: i32) -> io::Result<()> {
        let mut response = libc::seccomp_notif_resp {
            id: call.id,
            val: value,
            error,
            flags: 0,
        };
        self.request_uninterrupted(libc::SECCOMP_IOCTL_NOTIF_SEND, &raw mut response)?;
        Ok(())
    }

    /// Sends a request like [`request`](Self::request), and repeats it after an interruption.
    ///
    /// The kernel interrupts the wait for the lock of the filter not only for a signal, but also
    /// for its own work in this process, such as the end of an `io_uring`. The request then had no
    /// effect.
    fn request_uninterrupted<T>(
        &self,
        number: libc::Ioctl,
        structure: *mut T,
    ) -> io::Result<c_int> {
        loop {
            match self.request(number, structure) {
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                result => return result,
            }
        }
    }

    /// Sends a request with a structure to the kernel.
    fn request<T>(&self, number: libc::Ioctl, structure: *mut T) -> io::Result<c_int> {
        // SAFETY: the callers pass a valid structure of the type that belongs to the request.
        let result = unsafe { libc::ioctl(self.0.as_raw_fd(), number, structure) };
        check(result.into())?;
        Ok(result)
    }
}

/// Listeners are passed to the process that answers the calls.
impl From<OwnedFd> for TrapListener {
    fn from(file: OwnedFd) -> Self {
        Self(file)
    }
}

impl From<TrapListener> for OwnedFd {
    fn from(listener: TrapListener) -> Self {
        listener.0
    }
}

impl AsFd for TrapListener {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

/// Returns the result of a system call, or its error.
fn check(result: i64) -> io::Result<i64> {
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(result)
}
