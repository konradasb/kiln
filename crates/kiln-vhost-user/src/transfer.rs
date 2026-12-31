//! The transfer of whole messages over a socket until a deadline.
//!
//! The sockets are non-blocking, so that a peer that sends or receives a message byte by byte
//! cannot exceed the deadline. A received message is untrusted: its size and the number of its
//! files are limited.

use std::io::{self, ErrorKind};
use std::os::fd::{BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::time::Instant;

use kiln_unix_socket::{MAX_PASSED_FILES, is_temporary, receive_with_files, send_with_files};
use rustix::event::{PollFd, PollFlags, Timespec, poll};

use crate::BackEndError;
use crate::message::{HEADER_SIZE, Header, MAX_PAYLOAD};

/// A received message.
#[derive(Debug)]
pub(crate) struct Message {
    /// The header.
    pub(crate) header: Header,
    /// The payload.
    pub(crate) payload: Vec<u8>,
    /// The attached files.
    pub(crate) files: Vec<OwnedFd>,
}

/// Returns two connected sockets: a non-blocking one for this process, and one for the back end.
pub(crate) fn socket_pair() -> io::Result<(UnixStream, UnixStream)> {
    let (own, other) = UnixStream::pair()?;
    own.set_nonblocking(true)?;
    Ok((own, other))
}

/// Waits until one of the files is ready, or until the deadline.
pub(crate) fn wait(files: &mut [PollFd<'_>], deadline: Instant) -> io::Result<()> {
    let left = deadline.saturating_duration_since(Instant::now());
    let timeout = Timespec::try_from(left).map_err(io::Error::other)?;
    match poll(files, Some(&timeout)) {
        Ok(_) | Err(rustix::io::Errno::INTR) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Sends a whole message.
pub(crate) fn send(
    socket: &UnixStream,
    message: &[u8],
    files: &[BorrowedFd<'_>],
    deadline: Instant,
    request: &'static str,
) -> Result<(), BackEndError> {
    let mut rest = message;
    // The files arrive with the first byte.
    let mut files = files;
    while !rest.is_empty() {
        match send_with_files(socket, rest, files) {
            Ok(count) => {
                rest = rest.get(count..).unwrap_or_default();
                files = &[];
            }
            Err(error) if is_temporary(&error) => {
                if Instant::now() >= deadline {
                    return Err(BackEndError::Timeout { request });
                }
                wait(&mut [PollFd::new(socket, PollFlags::OUT)], deadline)
                    .map_err(BackEndError::Connection)?;
            }
            Err(error) if error.kind() == ErrorKind::BrokenPipe => {
                return Err(BackEndError::Closed);
            }
            Err(error) => return Err(BackEndError::Connection(error)),
        }
    }
    Ok(())
}

/// Receives a whole message. `while_waiting` is called before each wait for data.
pub(crate) fn receive(
    socket: &UnixStream,
    deadline: Instant,
    request: &'static str,
    mut while_waiting: impl FnMut(&UnixStream) -> Result<(), BackEndError>,
) -> Result<Message, BackEndError> {
    let mut files = Vec::new();
    let mut fill = |bytes: &mut [u8]| {
        let mut count = 0_usize;
        while let Some(rest) = bytes.get_mut(count..).filter(|rest| !rest.is_empty()) {
            match receive_with_files(socket, rest, &mut files) {
                Ok(0) => return Err(BackEndError::Closed),
                Ok(received) => count = count.saturating_add(received),
                Err(error) if is_temporary(&error) => {
                    if Instant::now() >= deadline {
                        return Err(BackEndError::Timeout { request });
                    }
                    while_waiting(socket)?;
                    wait(&mut [PollFd::new(socket, PollFlags::IN)], deadline)
                        .map_err(BackEndError::Connection)?;
                }
                Err(error) if error.kind() == ErrorKind::ConnectionReset => {
                    return Err(BackEndError::Closed);
                }
                Err(error) => return Err(BackEndError::Connection(error)),
            }
            // Each byte of a message can carry files, which would use up the descriptors of this
            // process.
            if files.len() > MAX_PASSED_FILES {
                return Err(BackEndError::Protocol {
                    problem: "a message has too many files",
                });
            }
        }
        Ok(())
    };
    let mut header = [0; HEADER_SIZE];
    fill(&mut header)?;
    let header: Header = zerocopy::transmute!(header);
    let size = usize::try_from(header.size).unwrap_or(usize::MAX);
    if size > MAX_PAYLOAD {
        return Err(BackEndError::Protocol {
            problem: "a message exceeds the maximum size",
        });
    }
    let mut payload = vec![0; size];
    fill(&mut payload)?;
    Ok(Message {
        header,
        payload,
        files,
    })
}
