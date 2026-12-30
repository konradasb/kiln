//! The absence of forks. macOS cannot fork a process with a VM: the child has no access to the
//! hypervisor, and its memory is not shared with the guest.

use std::io::{self, ErrorKind};
use std::os::fd::RawFd;

use rustix::process::Pid;

/// Fails, because forks require Linux.
///
/// # Errors
///
/// Always.
///
/// # Safety
///
/// The function has no requirements on this system. See its documentation for Linux.
pub unsafe fn fork(_kept: &[RawFd], _child: impl FnOnce() -> u8) -> io::Result<Pid> {
    Err(io::Error::new(
        ErrorKind::Unsupported,
        "forks of a process require Linux",
    ))
}

/// Does nothing, because this process never has forked children.
///
/// # Errors
///
/// Never.
pub fn forget_children() -> io::Result<()> {
    Ok(())
}

/// Does nothing, because this process never has forked children.
///
/// # Errors
///
/// Never.
pub fn remember_children() -> io::Result<()> {
    Ok(())
}
