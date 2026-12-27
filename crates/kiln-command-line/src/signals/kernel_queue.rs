//! Signals as a `kqueue` of macOS, which has no `signalfd`.
//!
//! A queue reports the arrival of a signal even if the signal is blocked, and the signal remains
//! pending. A queue also reports signals that the process ignores.

use std::io;
use std::os::fd::{AsFd, BorrowedFd};

use nix::libc::timespec;
use nix::sys::event::{EvFlags, EventFilter, FilterFlag, KEvent, Kqueue};
use nix::sys::signal::{SigSet, Signal};

/// The timeout of a call that does not wait.
const NO_WAIT: timespec = timespec {
    tv_sec: 0,
    tv_nsec: 0,
};

/// A file that is readable once one of its signals has arrived.
#[derive(Debug)]
pub(crate) struct SignalFile(Kqueue);

impl SignalFile {
    /// Opens a file for signals, which the caller blocks.
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "the set is larger on Linux"
    )]
    pub(crate) fn open(signals: &SigSet) -> io::Result<Self> {
        let queue = Kqueue::new()?;
        let changes: Vec<_> = signals.iter().map(addition_of).collect();
        queue.kevent(&changes, &mut [], Some(NO_WAIT))?;
        Ok(Self(queue))
    }

    /// Returns the next signal, if one has arrived.
    pub(crate) fn next(&self) -> Option<Signal> {
        // The kernel replaces this event.
        let mut events = [addition_of(Signal::SIGINT)];
        let count = self.0.kevent(&[], &mut events, Some(NO_WAIT)).ok()?;
        let [event] = events;
        let signal = i32::try_from(event.ident()).ok()?;
        Signal::try_from(signal).ok().filter(|_| count > 0)
    }
}

/// Returns the request to report a signal each time it arrives.
fn addition_of(signal: Signal) -> KEvent {
    #[expect(clippy::as_conversions, reason = "the type has no other conversion")]
    let number = signal as usize;
    // The flag `EV_CLEAR` resets an event when it is read.
    let flags = EvFlags::EV_ADD | EvFlags::EV_CLEAR;
    KEvent::new(
        number,
        EventFilter::EVFILT_SIGNAL,
        flags,
        FilterFlag::empty(),
        0,
        0,
    )
}

impl AsFd for SignalFile {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}
