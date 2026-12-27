//! The connection to a debugger.

use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;

use kiln_debugger::Session;
use rustix::event::PollFlags;

/// The maximum size of one read, in bytes. A debugger sends at most one packet at a time.
const READ_SIZE: usize = 16 << 10;

/// A connection that does not block.
#[derive(Debug)]
pub(super) struct Connection {
    /// The connection.
    stream: UnixStream,
    /// The rest of the bytes to send before the first packet.
    greeting: Vec<u8>,
    /// Whether the debugger is still there.
    state: ConnectionState,
}

/// The states of a connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ConnectionState {
    /// The debugger can send commands.
    Open,
    /// The debugger has closed the connection, or it is unusable.
    Closed,
}

impl Connection {
    /// Returns a new connection. The debugger receives `greeting` before the first packet.
    pub(super) fn new(stream: UnixStream, greeting: Vec<u8>) -> Self {
        Self {
            stream,
            greeting,
            state: ConnectionState::Open,
        }
    }

    /// Returns the events to wait for.
    pub(super) fn interest(&self, session: &Session) -> PollFlags {
        let mut events = PollFlags::empty();
        events.set(PollFlags::IN, session.accepts_input());
        let has_output = !self.greeting.is_empty() || !session.output().is_empty();
        events.set(PollFlags::OUT, has_output);
        events
    }

    /// Returns whether the session must end.
    pub(super) fn is_closed(&self) -> bool {
        self.state == ConnectionState::Closed
    }

    /// Marks the connection as unusable.
    pub(super) fn close(&mut self) {
        self.state = ConnectionState::Closed;
    }

    /// Passes received bytes to the session.
    pub(super) fn receive(&mut self, session: &mut Session) {
        if self.is_closed() || !session.accepts_input() {
            return;
        }
        let mut bytes = [0; READ_SIZE];
        match self.stream.read(&mut bytes) {
            Ok(0) => self.close(),
            Ok(count) => session.receive(bytes.get(..count).unwrap_or_default()),
            Err(error) if is_temporary(error.kind()) => {}
            Err(_) => self.close(),
        }
    }

    /// Sends the output of the session, as far as this is possible without blocking.
    pub(super) fn send(&mut self, session: &mut Session) {
        while !self.is_closed() {
            let is_greeting = !self.greeting.is_empty();
            let bytes = if is_greeting {
                &self.greeting
            } else {
                session.output()
            };
            if bytes.is_empty() {
                return;
            }
            match self.stream.write(bytes) {
                Ok(count) if is_greeting => {
                    self.greeting.drain(..count.min(self.greeting.len()));
                }
                Ok(count) => session.sent(count),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) if is_temporary(error.kind()) => return,
                Err(_) => self.close(),
            }
        }
    }
}

impl AsFd for Connection {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.stream.as_fd()
    }
}

/// Returns whether an operation can succeed later.
fn is_temporary(error: ErrorKind) -> bool {
    matches!(error, ErrorKind::WouldBlock | ErrorKind::Interrupted)
}
