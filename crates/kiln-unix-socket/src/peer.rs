//! The state of the program at the other end of a Unix socket.

use std::io::{self, ErrorKind};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::retry_on_intr;
use rustix::process::Pid;

use crate::system;

/// Returns whether the other program will send no more data. Data that it sent before can still be
/// in the socket.
#[must_use]
pub fn has_finished(stream: &UnixStream) -> bool {
    system::has_finished(stream)
}

/// Returns whether both directions are closed.
#[must_use]
pub fn has_hung_up(stream: &UnixStream) -> bool {
    system::has_hung_up(stream)
}

/// Ends both directions of a connection, also for other threads that use it.
///
/// macOS refuses to end both directions together if the other program has already ended its own.
/// This function then ends the remaining one.
///
/// # Errors
///
/// Fails if both directions have already ended.
pub fn end_connection(stream: &UnixStream) -> io::Result<()> {
    match stream.shutdown(Shutdown::Both) {
        Err(error) if error.kind() == ErrorKind::NotConnected => stream.shutdown(Shutdown::Write),
        result => result,
    }
}

/// Returns the process that has created the other end, or `None` if the system does not know it.
/// For a connection to a listening socket, it is the process that listened first.
#[must_use]
pub fn process_of_peer(stream: &UnixStream) -> Option<Pid> {
    system::process_of_peer(stream)
}

/// Requests an event of a socket. Returns whether the result contains `expected`.
pub(crate) fn has_event(stream: &UnixStream, requested: PollFlags, expected: PollFlags) -> bool {
    let mut files = [PollFd::new(stream, requested)];
    // A signal can interrupt the call although it does not wait.
    let result = retry_on_intr(|| poll(&mut files, Some(&Timespec::default())));
    result.is_ok() && files[0].revents().intersects(expected)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use super::*;

    #[test]
    fn a_connection_ends_after_the_other_program_has_ended_its_direction() {
        for has_ended_before in [false, true] {
            let (here, there) = UnixStream::pair().unwrap();
            if has_ended_before {
                there.shutdown(Shutdown::Write).unwrap();
            }
            end_connection(&here).unwrap();
            assert!(has_finished(&there));
        }
    }

    #[test]
    fn the_end_of_one_direction_differs_from_the_end_of_both() {
        let (mut here, mut there) = UnixStream::pair().unwrap();
        assert!(!has_finished(&here) && !has_hung_up(&here));
        there.write_all(b"last").unwrap();
        assert!(!has_finished(&here) && !has_hung_up(&here));
        there.shutdown(Shutdown::Write).unwrap();
        assert!(has_finished(&here) && !has_hung_up(&here));
        assert!(!has_finished(&there) && !has_hung_up(&there));
        here.read_exact(&mut [0; 4]).unwrap();
        assert!(has_finished(&here) && !has_hung_up(&here));
        here.shutdown(Shutdown::Write).unwrap();
        assert!(has_hung_up(&here) && has_hung_up(&there));
    }

    #[test]
    fn a_closed_socket_has_hung_up() {
        let (mut here, there) = UnixStream::pair().unwrap();
        here.write_all(b"unread").unwrap();
        drop(there);
        assert!(has_finished(&here) && has_hung_up(&here));
    }
}
