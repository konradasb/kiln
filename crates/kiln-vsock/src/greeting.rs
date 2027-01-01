//! The request line of a host program, and the reply.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;

use kiln_unix_socket::has_finished;
use rustix::net::{RecvFlags, recv};

/// The length of the longest valid line: `connect 4294967295` with its line ending.
const MAX_LINE_SIZE: usize = 19;

/// Reasons for the refusal of a host program.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Refusal {
    /// The request line is invalid.
    InvalidRequest,
    /// No program in the guest listens on the port.
    PortClosed,
    /// The limit of connections is reached.
    TooManyConnections,
}

/// The state of a request line.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Greeting {
    /// The line is not complete yet.
    Incomplete,
    /// The program requests this port.
    Port(u32),
    /// The line is invalid.
    Invalid,
    /// The program sends no more data, and the line is not complete.
    Gone,
}

impl Greeting {
    /// Reads the line if it is complete. Data after the line remains in the socket.
    pub(crate) fn read(mut stream: &UnixStream) -> Self {
        // The program can finish at any time, so this check precedes the look at its data.
        let is_finished = has_finished(stream);
        let mut bytes = [0; MAX_LINE_SIZE];
        let size = match recv(stream, &mut bytes, RecvFlags::PEEK) {
            Ok((_, 0)) => return Self::Gone,
            Ok((_, size)) => size,
            Err(error) if io::Error::from(error).kind() == io::ErrorKind::WouldBlock => {
                return Self::Incomplete;
            }
            Err(_) => return Self::Gone,
        };
        let seen = bytes.get(..size).unwrap_or_default();
        let greeting = Self::parse(seen);
        if greeting == Self::Incomplete && is_finished {
            return Self::Gone;
        }
        if matches!(greeting, Self::Port(_)) {
            // The remaining data is for the guest.
            let line_size = seen.iter().take_while(|byte| **byte != b'\n').count();
            let line = bytes.get_mut(..=line_size).unwrap_or_default();
            if stream.read_exact(line).is_err() {
                return Self::Gone;
            }
        }
        greeting
    }

    /// Parses the first bytes from a host program.
    fn parse(bytes: &[u8]) -> Self {
        let Some(end) = bytes.iter().position(|byte| *byte == b'\n') else {
            return if bytes.len() < MAX_LINE_SIZE {
                Self::Incomplete
            } else {
                Self::Invalid
            };
        };
        let line = bytes.get(..end).and_then(|line| str::from_utf8(line).ok());
        line.and_then(|line| line.strip_prefix("connect "))
            // `parse` accepts a sign.
            .filter(|port| port.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|port| port.parse().ok())
            .map_or(Self::Invalid, Self::Port)
    }
}

/// Reports the established connection to a host program.
pub(crate) fn welcome(mut stream: &UnixStream) -> io::Result<()> {
    // The write cannot block, because the socket buffer is still empty.
    stream.write_all(b"connected\n")
}

/// Reports a refusal to a host program.
pub(crate) fn refuse(mut stream: &UnixStream, refusal: Refusal) {
    let reason = match refusal {
        Refusal::InvalidRequest => "invalid-request",
        Refusal::PortClosed => "port-closed",
        Refusal::TooManyConnections => "too-many-connections",
    };
    if let Err(error) = stream.write_all(format!("refused {reason}\n").as_bytes()) {
        log::debug!("cannot send the refusal to a host program: {error}");
    }
}

#[cfg(test)]
mod tests {
    use std::net::Shutdown;

    use super::*;

    #[test]
    fn only_a_line_with_a_port_is_valid() {
        for (bytes, expected) in [
            (&b"connect 1024\n"[..], Greeting::Port(1024)),
            (b"connect 4294967295\n", Greeting::Port(u32::MAX)),
            (b"connect 1\nmore", Greeting::Port(1)),
            (b"", Greeting::Incomplete),
            (b"connect 1024", Greeting::Incomplete),
            (b"connect 4294967296\n", Greeting::Invalid),
            (b"connect \n", Greeting::Invalid),
            (b"connect +1\n", Greeting::Invalid),
            (b"connect 1 \n", Greeting::Invalid),
            (b"CONNECT 1\n", Greeting::Invalid),
            (b"\xff\n", Greeting::Invalid),
            (b"0123456789012345678", Greeting::Invalid),
        ] {
            assert_eq!(Greeting::parse(bytes), expected, "{bytes:?}");
        }
    }

    #[test]
    fn data_after_the_line_remains_in_the_socket() {
        let (near, mut far) = UnixStream::pair().unwrap();
        near.set_nonblocking(true).unwrap();
        assert_eq!(Greeting::read(&near), Greeting::Incomplete);
        far.write_all(b"connect ").unwrap();
        assert_eq!(Greeting::read(&near), Greeting::Incomplete);
        far.write_all(b"5\nfirst").unwrap();
        assert_eq!(Greeting::read(&near), Greeting::Port(5));
        let mut rest = [0; 5];
        (&near).read_exact(&mut rest).unwrap();
        assert_eq!(&rest, b"first");
        drop(far);
        assert_eq!(Greeting::read(&near), Greeting::Gone);
    }

    #[test]
    fn a_program_that_ends_within_the_line_is_gone() {
        for shutdown in [Shutdown::Write, Shutdown::Both] {
            let (near, mut far) = UnixStream::pair().unwrap();
            near.set_nonblocking(true).unwrap();
            far.write_all(b"connect 10").unwrap();
            assert_eq!(Greeting::read(&near), Greeting::Incomplete);
            far.shutdown(shutdown).unwrap();
            assert_eq!(Greeting::read(&near), Greeting::Gone);
        }
        // The line can be complete although the program has finished.
        let (near, mut far) = UnixStream::pair().unwrap();
        far.write_all(b"connect 5\n").unwrap();
        drop(far);
        assert_eq!(Greeting::read(&near), Greeting::Port(5));
    }

    /// Linux then reports an error in place of the end of the data.
    #[test]
    fn a_program_that_leaves_data_unread_is_gone() {
        let (near, far) = UnixStream::pair().unwrap();
        near.set_nonblocking(true).unwrap();
        (&near).write_all(b"welcome\n").unwrap();
        drop(far);
        assert_eq!(Greeting::read(&near), Greeting::Gone);
    }
}
