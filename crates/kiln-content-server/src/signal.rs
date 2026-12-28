//! A signal between threads that a thread can await together with a socket.

use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::time::{Duration, Instant};

use rustix::event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll};
use rustix::io::Errno;

/// A signal, which stays raised until it is cleared.
#[derive(Debug)]
pub(crate) struct Signal(OwnedFd);

impl Signal {
    /// Creates a signal that is not raised. Fails if this process has reached its limit of open
    /// files.
    pub(crate) fn new() -> io::Result<Self> {
        let flags = EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK;
        Ok(Self(eventfd(0, flags)?))
    }

    /// Raises the signal.
    pub(crate) fn raise(&self) {
        // This fails only if the counter is at its maximum, and the signal is raised then.
        let _ = rustix::io::write(&self.0, &1_u64.to_ne_bytes());
    }

    /// Clears the signal.
    pub(crate) fn clear(&self) {
        // This fails only if the signal is not raised.
        let _ = rustix::io::read(&self.0, &mut [0; 8]);
    }
}

impl AsFd for Signal {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

/// Waits until one of these events has occurred, and returns the events of each file. Returns
/// `None` at the deadline.
pub(crate) fn wait<const COUNT: usize>(
    events: [(BorrowedFd<'_>, PollFlags); COUNT],
    deadline: Option<Instant>,
) -> io::Result<Option<[PollFlags; COUNT]>> {
    let mut files = events.map(|(file, flags)| PollFd::from_borrowed_fd(file, flags));
    loop {
        let rest = deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
        // A duration that is too long for the system call has no practical limit.
        let limit = rest.and_then(|rest| Timespec::try_from(rest).ok());
        match poll(&mut files, limit.as_ref()) {
            Ok(0) if rest.is_some_and(|rest| rest > Duration::ZERO) => {}
            Ok(0) => return Ok(None),
            Ok(_) => return Ok(Some(files.map(|file| file.revents()))),
            Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}
