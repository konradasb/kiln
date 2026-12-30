//! Open files and threads of a process on Linux.

use std::fs;
use std::io;
use std::os::fd::RawFd;

use libc::{c_int, c_uint};

use crate::process::FIRST_OF_OTHERS;

/// Closes all files except the standard ones and those in `kept`.
///
/// # Safety
///
/// This process must not use any of the closed files again.
pub(crate) unsafe fn close_others(kept: &[RawFd]) -> io::Result<()> {
    let mut kept = kept.to_vec();
    kept.sort_unstable();
    let mut first = FIRST_OF_OTHERS;
    for file in kept {
        if first < file {
            // SAFETY: the caller guarantees that this process does not use the files.
            unsafe { close_range(first, file.saturating_sub(1)) }?;
        }
        first = first.max(file.saturating_add(1));
    }
    // SAFETY: as above.
    unsafe { close_range(first, c_int::MAX) }
}

/// Closes a range of file descriptors. The system call exists since Linux 5.9.
///
/// # Safety
///
/// This process must not use any of the files again.
unsafe fn close_range(first: RawFd, last: RawFd) -> io::Result<()> {
    let (first, last): (c_uint, c_uint) = (first.cast_unsigned(), last.cast_unsigned());
    // SAFETY: the caller guarantees that this process does not use the files.
    let result = unsafe { libc::syscall(libc::SYS_close_range, first, last, 0) };
    if result == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Returns whether this process has other threads than the calling one. Fails if `/proc` is not
/// mounted.
pub(crate) fn has_other_threads() -> io::Result<bool> {
    Ok(fs::read_dir("/proc/self/task")?.count() != 1)
}
