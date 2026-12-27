//! Creation of a network namespace, the only `unsafe` step of this crate.

use std::io;

use rustix::thread::{UnshareFlags, unshare_unsafe};

/// Moves the current thread to a new network namespace. The kernel removes the namespace when no
/// thread and no file descriptor refers to it.
pub(crate) fn enter_new() -> io::Result<()> {
    // SAFETY: `NEWNET` changes only the network namespace of the current thread. The function is
    // unsafe because of `FILES`, which unshares the file descriptor table and is not used here.
    Ok(unsafe { unshare_unsafe(UnshareFlags::NEWNET) }?)
}
