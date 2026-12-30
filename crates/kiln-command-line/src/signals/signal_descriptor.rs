//! Signals as a `signalfd` of Linux.

use std::io;
use std::os::fd::{AsFd, BorrowedFd};

use nix::sys::signal::{SigSet, Signal};
use nix::sys::signalfd::{SfdFlags, SignalFd};

use super::{Ready, poll_with};

/// A file that is readable once one of its signals has arrived.
#[derive(Debug)]
pub(crate) struct SignalFile(SignalFd);

impl SignalFile {
    /// Opens a file for signals, which the caller blocks.
    pub(crate) fn open(signals: &SigSet) -> io::Result<Self> {
        let flags = SfdFlags::SFD_NONBLOCK | SfdFlags::SFD_CLOEXEC;
        Ok(Self(SignalFd::with_flags(signals, flags)?))
    }

    /// Returns the next signal, if one has arrived. The signal is then no longer pending.
    pub(crate) fn next(&self) -> Option<Signal> {
        let signal = self.0.read_signal().ok().flatten()?;
        let signal = i32::try_from(signal.ssi_signo).ok()?;
        Signal::try_from(signal).ok()
    }

    /// Waits until a signal has arrived, or an input has data or has ended.
    pub(crate) fn wait_with(&self, input: impl AsFd) -> io::Result<Ready> {
        poll_with(self, input.as_fd())
    }
}

impl AsFd for SignalFile {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}
