//! The absence of the drivers of Linux.

use std::io::{self, ErrorKind};
use std::os::fd::RawFd;

use libc::{c_int, c_ulong, c_void};

/// Fails, because the driver exists only on Linux.
///
/// # Safety
///
/// The function has no requirements on this system.
pub(crate) unsafe fn issue(
    _file: RawFd,
    _request: c_ulong,
    _argument: *mut c_void,
) -> io::Result<c_int> {
    let detail = "the driver exists only on Linux";
    Err(io::Error::new(ErrorKind::Unsupported, detail))
}
