//! The files that a server passes to VM processes.
//!
//! A guest can have taken over its VM process, so the process must not be able to change a file
//! that other VMs use.

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::PermissionsExt;

use rustix::fs::{OFlags, fcntl_getfl};

/// The write permissions of the group and of all other users.
const WRITABLE_BY_OTHERS: u32 = 0o022;

/// Opens a file again for reading. The result has its own status flags, such as `O_DIRECT`, which a
/// process can change for all users of a descriptor. This requires `/proc`, and also works for a
/// file without a path.
pub(crate) fn reopen(file: impl AsFd) -> io::Result<File> {
    File::open(format!("/proc/self/fd/{}", file.as_fd().as_raw_fd()))
}

/// Opens a file like [`reopen`], and protects it like [`protect`].
pub(crate) fn reopen_protected(file: impl AsFd) -> io::Result<File> {
    let file = reopen(file)?;
    protect(&file)?;
    Ok(file)
}

/// Returns whether a descriptor allows writing.
pub(crate) fn is_writable(file: impl AsFd) -> io::Result<bool> {
    Ok(fcntl_getfl(file)?.intersects(OFlags::WRONLY | OFlags::RDWR))
}

/// Removes the write permissions of all users except the owner. Otherwise, a process with a
/// descriptor for reading could open the file for writing through `/proc`, even if the file has no
/// path. Files from `memfd_create` have these permissions by default.
pub(crate) fn protect(file: &File) -> io::Result<()> {
    let mut permissions = file.metadata()?.permissions();
    let mode = permissions.mode();
    if mode & WRITABLE_BY_OTHERS == 0 {
        return Ok(());
    }
    permissions.set_mode(mode & !WRITABLE_BY_OTHERS);
    file.set_permissions(permissions)
}
