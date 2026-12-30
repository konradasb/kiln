//! The state of the program at the other end of a Unix socket.

use std::os::unix::net::UnixStream;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::retry_on_intr;

/// Returns whether the program will send no more data. Data that it sent before can still be in the
/// socket.
pub(crate) fn has_finished(stream: &UnixStream) -> bool {
    has_event(stream, PollFlags::RDHUP)
}

/// Returns whether the program has closed both directions.
pub(crate) fn has_hung_up(stream: &UnixStream) -> bool {
    has_event(stream, PollFlags::HUP)
}

/// Returns whether one of these events has occurred.
fn has_event(stream: &UnixStream, events: PollFlags) -> bool {
    let mut files = [PollFd::new(stream, events)];
    // A signal can interrupt the call although it does not wait.
    let result = retry_on_intr(|| poll(&mut files, Some(&Timespec::default())));
    result.is_ok() && files[0].revents().intersects(events)
}
