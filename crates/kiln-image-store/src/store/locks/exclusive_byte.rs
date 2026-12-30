//! A lock of one byte that belongs to an open file, and not to a process.

use std::fs::File;
use std::io;
use std::os::fd::AsFd;

use nix::errno::Errno;
use nix::fcntl::{FcntlArg, fcntl};
use nix::libc;

/// Returns the name of the file with the byte at this position.
pub(super) fn file_of(_position: i64) -> &'static str {
    "lock"
}

/// Locks one byte. Returns false if another process has the lock.
pub(super) fn try_lock(file: &File, position: i64) -> io::Result<bool> {
    let constant = |value| i16::try_from(value).map_err(io::Error::other);
    let range = libc::flock {
        l_type: constant(libc::F_WRLCK)?,
        l_whence: constant(libc::SEEK_SET)?,
        l_start: position,
        l_len: 1,
        // Required for a lock that belongs to the open file, and not to the process.
        l_pid: 0,
    };
    match fcntl(file.as_fd(), FcntlArg::F_OFD_SETLK(&range)) {
        Ok(_) => Ok(true),
        Err(Errno::EAGAIN | Errno::EACCES) => Ok(false),
        Err(error) => Err(error.into()),
    }
}
