//! The end of a suspension of the host, which Kiln does not detect on Linux. It corrects the clocks
//! of a guest only after the sleep of a Mac (decision 0311).

use std::convert::Infallible;
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::time::Duration;

/// An alarm for the end of a suspension, which no code creates on Linux.
#[derive(Debug)]
pub(crate) struct WakeAlarm(Infallible);

impl WakeAlarm {
    /// Returns `None`.
    #[expect(clippy::unnecessary_wraps, reason = "the calls of macOS can fail")]
    pub(crate) fn new() -> io::Result<Option<Self>> {
        Ok(None)
    }

    /// Resets the alarm.
    pub(crate) fn take(&self) -> io::Result<bool> {
        match self.0 {}
    }
}

impl AsFd for WakeAlarm {
    fn as_fd(&self) -> BorrowedFd<'_> {
        match self.0 {}
    }
}

/// Returns zero, because Kiln does not detect a suspension.
pub(crate) fn time_asleep() -> Duration {
    Duration::ZERO
}
