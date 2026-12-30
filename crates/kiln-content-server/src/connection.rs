//! The connection of a server to one VM.

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::Arc;
use std::thread::{Builder, scope};
use std::time::{Duration, Instant};

use kiln_message_socket::{MessageError, MessageSocket, Sending, adopt, displayable};
use rustix::event::PollFlags;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::{Panicked, catch};
use crate::signal::{Signal, wait};
use crate::{Cancellation, ServerError, SourceError};

/// The time for the VM to send its first message.
const GREETING: Duration = Duration::from_secs(10);

/// The time for the VM to receive the final message.
const FAREWELL: Duration = Duration::from_secs(1);

/// A connection to one VM. While the VM does not receive a message, the server does not process
/// further ones, so a VM cannot fill the memory of the server.
#[derive(Debug)]
pub(crate) struct Connection<Sent, Received> {
    /// The socket.
    socket: MessageSocket<Sent, Received>,
    /// The end of the server.
    stop: Cancellation,
    /// The signal of other threads.
    signal: Arc<Signal>,
    /// Whether the VM has closed the connection. Its last messages can still be unread.
    is_closed: bool,
}

/// An event that a server waits for.
#[derive(Debug)]
pub(crate) enum Event<Received> {
    /// A message from Kiln.
    Message(Received),
    /// The signal of another thread, which is cleared.
    Signal,
}

impl<Sent: Serialize, Received: DeserializeOwned> Connection<Sent, Received> {
    /// Returns the connection over this socket, until `stop`.
    pub(crate) fn new(socket: OwnedFd, stop: &Cancellation) -> Result<Self, ServerError> {
        Ok(Self {
            socket: MessageSocket::new(adopt(socket)?),
            stop: stop.clone(),
            signal: Arc::new(Signal::new()?),
            is_closed: false,
        })
    }

    /// Returns the signal with which another thread can interrupt [`Self::next`].
    pub(crate) fn signal(&self) -> Arc<Signal> {
        Arc::clone(&self.signal)
    }

    /// Waits for the first message.
    pub(crate) fn first(&mut self) -> Result<Received, ServerError> {
        let deadline = Instant::now().checked_add(GREETING);
        loop {
            let events = [
                (self.socket.as_fd(), PollFlags::IN),
                (self.stop.as_fd(), PollFlags::IN),
            ];
            if wait(events, deadline)?.is_none() {
                return Err(ServerError::NoHello);
            }
            if self.stop.is_cancelled() {
                return Err(ServerError::Stopped);
            }
            if let Some(message) = self.socket.receive_without_files()? {
                return Ok(message);
            }
        }
    }

    /// Waits for the next event.
    pub(crate) fn next(&mut self) -> Result<Event<Received>, ServerError> {
        loop {
            let events = [
                (self.socket.as_fd(), PollFlags::IN),
                (self.stop.as_fd(), PollFlags::IN),
                (self.signal.as_fd(), PollFlags::IN),
            ];
            let [_, _, signal] = wait(events, None)?.unwrap_or([PollFlags::empty(); 3]);
            if self.stop.is_cancelled() {
                return Err(ServerError::Stopped);
            }
            if !signal.is_empty() {
                self.signal.clear();
                return Ok(Event::Signal);
            }
            if let Some(message) = self.socket.receive_without_files()? {
                return Ok(Event::Message(message));
            }
        }
    }

    /// Sends a message, optionally with a file. Waits until the VM has received enough earlier
    /// messages. If the VM has closed the connection, the message is dropped, and [`Self::next`]
    /// returns the last messages of the VM first.
    pub(crate) fn send(
        &mut self,
        message: &Sent,
        file: Option<BorrowedFd<'_>>,
    ) -> Result<(), ServerError> {
        while !self.is_closed {
            if self.stop.is_cancelled() {
                return Err(ServerError::Stopped);
            }
            match self.socket.send_now(message, file)? {
                Sending::Sent => return Ok(()),
                Sending::Closed => self.is_closed = true,
                Sending::Full => {
                    let events = [
                        (self.socket.as_fd(), PollFlags::OUT),
                        (self.stop.as_fd(), PollFlags::IN),
                    ];
                    wait(events, None)?;
                }
            }
        }
        Ok(())
    }

    /// Runs a function of the caller in another thread. If the VM closes the connection or the
    /// server stops, `cancellation` tells the function to end early.
    pub(crate) fn run_while_open<T: Send>(
        &self,
        cancellation: &Cancellation,
        function: impl FnOnce() -> Result<T, SourceError> + Send,
    ) -> Result<T, ServerError> {
        let finished = Signal::new()?;
        scope(|scope| {
            let thread = Builder::new().name("open".to_owned());
            let thread = thread.spawn_scoped(scope, || {
                let result = catch(function);
                finished.raise();
                result
            })?;
            let events = [
                // This is the end of the connection. A message has to wait.
                (self.socket.as_fd(), PollFlags::RDHUP),
                (self.stop.as_fd(), PollFlags::IN),
                (finished.as_fd(), PollFlags::IN),
            ];
            let early_end = match wait(events, None) {
                Ok(Some([_, stop, _])) if !stop.is_empty() => Some(ServerError::Stopped),
                Ok(Some([socket, ..])) if !socket.is_empty() => Some(MessageError::Closed.into()),
                Ok(_) => None,
                Err(error) => Some(error.into()),
            };
            if early_end.is_some() {
                cancellation.cancel();
            }
            let result = thread.join().unwrap_or_else(|_| Err(Panicked.into()));
            early_end.map_or_else(|| result.map_err(ServerError::Open), Err)
        })
    }

    /// Sends the final message, if the VM receives it soon.
    pub(crate) fn finish(mut self, message: Sent) {
        self.socket.queue(message);
        self.socket.flush_within(FAREWELL);
    }
}

/// Returns the text of an error for a `failed` message, whose size is limited.
pub(crate) fn failure_text(error: &impl ToString) -> String {
    displayable(&error.to_string())
}
