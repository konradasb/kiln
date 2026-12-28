//! System calls that another process executes for a confined thread.
//!
//! A seccomp filter sees only the arguments of a system call, and not the memory to which they
//! point. It can therefore not tell a harmless `io_uring` from one that can create sockets. Instead
//! of a decision, the filter can stop the calling thread and pass the call to another process, which
//! answers it with a file descriptor of its own or with an error (`SECCOMP_RET_USER_NOTIF`).
//!
//! All threads and processes that inherit the filter use the same [`TrapListener`].

use std::io::{self, ErrorKind};
use std::mem::size_of;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};

use libc::{c_int, sock_fprog};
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
    /// The ID of the thread.
    thread: u32,
}

impl TrappedCall {
    /// Returns the ID of the calling thread, in the PID namespace of this process.
    #[must_use]
    pub fn thread(&self) -> u32 {
        self.thread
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
        // SAFETY: `program` describes the instructions of `filter`, which have the layout of
        // `sock_filter`, and both outlive the call.
        let listener = check(unsafe {
            libc::syscall(
                libc::SYS_seccomp,
                libc::SECCOMP_SET_MODE_FILTER,
                libc::SECCOMP_FILTER_FLAG_NEW_LISTENER,
                &raw const program,
            )
        })?;
        let listener = RawFd::try_from(listener).map_err(io::Error::other)?;
        // SAFETY: the call has returned a new descriptor.
        Ok(Self(unsafe { OwnedFd::from_raw_fd(listener) }))
    }

    /// Waits for the next call. Returns `None` if its thread has ended in the meantime.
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
                thread: call.pid,
            })),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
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
        let number = self.request(libc::SECCOMP_IOCTL_NOTIF_ADDFD, &raw mut addition)?;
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
        self.request(libc::SECCOMP_IOCTL_NOTIF_SEND, &raw mut response)?;
        Ok(())
    }

    /// Sends a request with a structure to the kernel.
    fn request<T>(&self, number: libc::Ioctl, structure: *mut T) -> io::Result<c_int> {
        // The number of a request contains the size of its structure.
        debug_assert_eq!(
            usize::try_from((number.cast_unsigned() >> 16) & 0x3fff).ok(),
            Some(size_of::<T>())
        );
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
