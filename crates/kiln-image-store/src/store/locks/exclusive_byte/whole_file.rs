//! A lock of a whole file, for systems without locks of single bytes that belong to an open file.
//!
//! The lock of the store and those of images have separate files, because a command holds both at
//! the same time. Commands that convert different images wait for each other.

use std::fs::File;
use std::io;

use rustix::fs::{FlockOperation, flock};
use rustix::io::Errno;

use super::STORE;

/// Returns the name of the file for the lock at this position.
pub(super) fn file_of(position: i64) -> &'static str {
    if position == STORE {
        "lock"
    } else {
        "lock-of-images"
    }
}

/// Locks the file, whatever the position. Returns false if another process has the lock.
pub(super) fn try_lock(file: &File, _position: i64) -> io::Result<bool> {
    match flock(file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(true),
        Err(Errno::WOULDBLOCK) => Ok(false),
        Err(error) => Err(error.into()),
    }
}
