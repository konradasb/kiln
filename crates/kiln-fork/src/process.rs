//! The `fork` system call and the start of the child.

use std::io;
use std::os::fd::RawFd;
use std::panic::{AssertUnwindSafe, catch_unwind};

use libc::{c_int, c_uint};
use rustix::process::Pid;

/// The exit code of a child that could not start or that panicked. It is also that of a Rust
/// program that panics.
const FAILED: u8 = 101;

/// The first file descriptor after standard input, output and error.
const FIRST_OF_OTHERS: RawFd = 3;

/// Forks this process. The child closes all files except the standard ones and those in `kept`,
/// runs `child`, and exits with the returned code. Private memory is shared copy-on-write, and
/// shared mappings stay shared.
///
/// The child consists of a copy of the calling thread. The caller must wait for the child, or call
/// [`forget_children`] beforehand. Otherwise the child remains as a zombie process.
///
/// # Errors
///
/// Fails if the kernel cannot create the process.
///
/// # Safety
///
/// `child` runs in a process without other threads and with most files closed. It must not use:
///
/// - a file that is neither a standard one nor in `kept`, because another file can have received
///   its number;
/// - memory that is excluded from forks with `MADV_DONTFORK`, because it is unmapped in the child;
/// - a value that belongs to another thread, or a lock that another thread can hold. This includes
///   the allocator and the logger, unless [`check_threads`](crate::check_threads) has succeeded.
///
/// `child` can start threads only if no other thread of this process starts or ends during the
/// fork. The standard library takes a global lock for both.
pub unsafe fn fork(kept: &[RawFd], child: impl FnOnce() -> u8) -> io::Result<Pid> {
    // Another thread could hold one of these locks at the time of the fork. In the child, the lock
    // would never be released.
    let standard_files = (io::stdout().lock(), io::stderr().lock());
    // SAFETY: the caller guarantees that the child uses only resources that it has.
    let result = unsafe { libc::fork() };
    drop(standard_files);
    if result != 0 {
        return Pid::from_raw(result.max(0)).ok_or_else(io::Error::last_os_error);
    }
    // A panic must not unwind into the caller of this function either.
    let code = catch_unwind(AssertUnwindSafe(|| match close_others(kept) {
        Ok(()) => child(),
        Err(error) => {
            log::error!("a forked process cannot close the files of its parent: {error}");
            FAILED
        }
    }));
    // SAFETY: the call exits without running the exit handlers, which belong to the parent.
    unsafe { libc::_exit(code.unwrap_or(FAILED).into()) }
}

/// Makes the kernel remove each child of this process as soon as the child exits. Exit codes of
/// children are then not available, and children inherit the setting. A process that starts other
/// programs should not use this function.
///
/// # Errors
///
/// Fails if the kernel rejects the change.
pub fn forget_children() -> io::Result<()> {
    set_end_of_child(libc::SIG_IGN)
}

/// Makes the kernel keep the exit code of each child until this process has waited for the child.
/// This is the default, but a process inherits the opposite setting from a program that has called
/// [`forget_children`] or the equivalent. Without exit codes, a wait for a child fails, and another
/// process can receive the ID of the child before the wait.
///
/// # Errors
///
/// Fails if the kernel rejects the change.
pub fn remember_children() -> io::Result<()> {
    set_end_of_child(libc::SIG_DFL)
}

/// Sets the disposition of the signal for the end of a child, which is `SIG_IGN` or `SIG_DFL`.
fn set_end_of_child(disposition: libc::sighandler_t) -> io::Result<()> {
    // SAFETY: neither of the two values installs a handler.
    let previous = unsafe { libc::signal(libc::SIGCHLD, disposition) };
    if previous == libc::SIG_ERR {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Closes all files except the standard ones and those in `kept`.
fn close_others(kept: &[RawFd]) -> io::Result<()> {
    let mut kept = kept.to_vec();
    kept.sort_unstable();
    let mut first = FIRST_OF_OTHERS;
    for file in kept {
        if first < file {
            close_range(first, file.saturating_sub(1))?;
        }
        first = first.max(file.saturating_add(1));
    }
    close_range(first, c_int::MAX)
}

/// Closes a range of file descriptors. The system call exists since Linux 5.9.
fn close_range(first: RawFd, last: RawFd) -> io::Result<()> {
    let (first, last): (c_uint, c_uint) = (first.cast_unsigned(), last.cast_unsigned());
    // SAFETY: the caller of `fork` guarantees that the child does not use these files.
    let result = unsafe { libc::syscall(libc::SYS_close_range, first, last, 0) };
    if result == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
