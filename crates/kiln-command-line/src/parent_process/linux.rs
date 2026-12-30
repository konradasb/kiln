//! The signal of Linux for the end of the parent process.

use std::io;

use rustix::process::{Signal, set_parent_process_death_signal};

/// Requests this signal for the end of the parent process.
pub(super) fn request_signal(signal: Signal) -> io::Result<()> {
    Ok(set_parent_process_death_signal(Some(signal))?)
}

/// Withdraws the request.
pub(super) fn withdraw_request() -> io::Result<()> {
    Ok(set_parent_process_death_signal(None)?)
}
