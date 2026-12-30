//! The system call.

use std::io;
use std::os::fd::RawFd;

use libc::{c_int, c_ulong, c_void};

/// Issues a request.
///
/// # Safety
///
/// The argument must be valid for the request.
pub(crate) unsafe fn issue(
    file: RawFd,
    request: c_ulong,
    argument: *mut c_void,
) -> io::Result<c_int> {
    // The function `ioctl` takes a request of another type in each C library.
    // SAFETY: the caller guarantees that the argument is valid.
    let result = unsafe { libc::syscall(libc::SYS_ioctl, file, request, argument) };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    // The kernel returns an `int`.
    c_int::try_from(result).map_err(io::Error::other)
}
