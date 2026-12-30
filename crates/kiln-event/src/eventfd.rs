//! Events of Linux.

use std::io;
use std::os::fd::{BorrowedFd, OwnedFd};

use rustix::event::{EventfdFlags, eventfd};
use rustix::io::{Errno, read, write};

/// Creates an event.
pub(crate) fn create() -> io::Result<OwnedFd> {
    Ok(eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?)
}

/// Signals an event.
pub(crate) fn signal(event: BorrowedFd<'_>) -> io::Result<()> {
    match write(event, &1_u64.to_ne_bytes()) {
        // The counter is at its limit, so the event is already signalled.
        Ok(_) | Err(Errno::AGAIN) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Resets an event, and returns whether it was signalled.
pub(crate) fn take(event: BorrowedFd<'_>) -> io::Result<bool> {
    let mut count = [0; size_of::<u64>()];
    match read(event, &mut count) {
        Ok(_) => Ok(true),
        Err(Errno::AGAIN) => Ok(false),
        Err(error) => Err(error.into()),
    }
}
