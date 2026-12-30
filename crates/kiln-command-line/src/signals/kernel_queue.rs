//! Signals as a `kqueue` of macOS, which has no `signalfd`.
//!
//! A queue reports the arrival of a signal even if the signal is blocked, and the signal remains
//! pending. A queue also reports signals that the process ignores.

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};

use nix::errno::Errno;
use nix::libc::timespec;
use nix::sys::event::{EvFlags, EventFilter, FilterFlag, KEvent, Kqueue};
use nix::sys::select::{FD_SETSIZE, FdSet, select};
use nix::sys::signal::{SigSet, Signal};

use super::{Ready, poll_with};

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

    /// Waits until a signal has arrived, or an input has data or has ended.
    ///
    /// `poll` never reports the end of a FIFO on this system, but `select` does. It supports only
    /// file descriptors with low numbers.
    pub(crate) fn wait_with(&self, input: impl AsFd) -> io::Result<Ready> {
        let (signals, input) = (self.as_fd(), input.as_fd());
        let numbers = [signals.as_raw_fd(), input.as_raw_fd()];
        let is_supported = |number| usize::try_from(number).is_ok_and(|number| number < FD_SETSIZE);
        if !numbers.into_iter().all(is_supported) {
            return poll_with(self, input);
        }
        let mut files = FdSet::new();
        files.insert(signals);
        files.insert(input);
        match select(None, &mut files, None, None, None) {
            Ok(_) => Ok(Ready {
                signals: files.contains(signals),
                input: files.contains(input),
            }),
            Err(Errno::EINTR) => Ok(Ready::default()),
            Err(error) => Err(error.into()),
        }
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
