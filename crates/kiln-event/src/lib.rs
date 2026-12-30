//! An event that one thread signals, and for which another thread waits in an event loop.
//!
//! Linux has `eventfd` for this purpose, and macOS has the user events of `kqueue`. [`Event`] has
//! the same behaviour on both: it is either signalled or not, several signals before
//! [`Event::take`] count as one, and an event loop that watches the file descriptor wakes up for
//! each signal after a take.
#![deny(unsafe_code)]
#![cfg(any(target_os = "linux", target_os = "macos"))]

#[cfg(target_os = "linux")]
mod eventfd;
#[cfg(target_os = "macos")]
mod kernel_queue;

#[cfg(target_os = "linux")]
use eventfd as system;
#[cfg(target_os = "macos")]
use kernel_queue as system;

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};

/// An event. Clones made with [`Self::try_clone`] refer to the same event.
#[derive(Debug)]
pub struct Event(OwnedFd);

impl Event {
    /// Creates an event that is not signalled.
    ///
    /// # Errors
    ///
    /// Fails if the process or the host has too many open files.
    pub fn new() -> io::Result<Self> {
        system::create().map(Self)
    }

    /// Signals the event. Has no effect if it is already signalled.
    pub fn signal(&self) {
        signal_descriptor(self.0.as_fd());
    }

    /// Resets the event, and returns whether it was signalled. Never waits.
    #[expect(
        clippy::must_use_candidate,
        reason = "some callers only reset the event"
    )]
    pub fn take(&self) -> bool {
        // As in `signal_descriptor`, only another kind of file causes an error.
        system::take(self.0.as_fd()).unwrap_or(false)
    }

    /// Returns another file descriptor of the same event.
    ///
    /// # Errors
    ///
    /// Fails if the process or the host has too many open files.
    pub fn try_clone(&self) -> io::Result<Self> {
        self.0.try_clone().map(Self)
    }
}

/// Signals the event with this file descriptor. This is for a signal handler, which cannot hold a
/// reference to an [`Event`]. It is async-signal-safe, and has no effect on other kinds of files.
pub fn signal_descriptor(event: BorrowedFd<'_>) {
    // The descriptor of an event is open and does not block, and an event that is already signalled
    // is not an error. The call therefore fails only for another kind of file.
    let _ = system::signal(event);
}

impl AsFd for Event {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl AsRawFd for Event {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    #[test]
    fn an_event_is_taken_once() {
        let event = Event::new().unwrap();
        assert!(!event.take());
        event.signal();
        event.signal();
        assert!(event.take());
        assert!(!event.take());
    }

    #[test]
    fn a_clone_is_the_same_event() {
        let event = Event::new().unwrap();
        let clone = event.try_clone().unwrap();
        drop(event);
        let other = clone.try_clone().unwrap();
        other.signal();
        assert!(clone.take());
        assert!(!other.take());
    }

    #[test]
    fn a_signal_of_another_thread_is_never_lost() {
        let event = Event::new().unwrap();
        for _ in 0..1000 {
            thread::scope(|scope| {
                scope.spawn(|| event.signal());
            });
            assert!(event.take());
        }
    }
}
