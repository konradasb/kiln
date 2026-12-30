//! A running command in a guest: its events, input and signals.

use std::net::Shutdown;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;

use kiln_agent_protocol::{Control, Ending, FromGuest, FromHost, MAX_CONTENT_SIZE, ProtocolError};
use kiln_unix_socket::BlockingReader;

use super::AgentError;
use crate::timed_stream::is_closed_by_peer;

/// A running command in a guest. The command is killed when this value is dropped, unless it is the
/// program of a VM from a container image.
///
/// Several threads can call the methods concurrently, for example one for output and one for input.
/// A caller that writes a large input must read the output concurrently.
#[derive(Debug)]
pub struct RunningCommand {
    /// The connection to the agent.
    pub(super) connection: UnixStream,
}

/// An event of a running command.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommandEvent {
    /// Data from the standard output, or from the terminal.
    Output(Vec<u8>),
    /// Data from the standard error.
    ErrorOutput(Vec<u8>),
    /// The command ended. This is the last event.
    Ended(Ending),
}

impl RunningCommand {
    /// Waits for the next event of the command. Only one thread should call this method.
    ///
    /// # Errors
    ///
    /// Fails if the command could not be started, or if the connection breaks.
    pub fn next_event(&self) -> Result<CommandEvent, AgentError> {
        Ok(
            match FromGuest::read(&mut BlockingReader(&self.connection))? {
                Some(FromGuest::Output(bytes)) => CommandEvent::Output(bytes),
                Some(FromGuest::ErrorOutput(bytes)) => CommandEvent::ErrorOutput(bytes),
                Some(FromGuest::Ended(ending)) => CommandEvent::Ended(ending),
                Some(FromGuest::Refused(refusal)) => return Err(AgentError::Refused(refusal)),
                _ => return Err(AgentError::UnexpectedMessage),
            },
        )
    }

    /// Writes to the standard input of the command. An empty input has no effect.
    ///
    /// # Errors
    ///
    /// Fails if the connection breaks. A write after the end of the command is not an error.
    pub fn write_input(&self, input: &[u8]) -> Result<(), AgentError> {
        // An empty message would end the input. An empty slice has no chunks.
        input
            .chunks(MAX_CONTENT_SIZE)
            .try_for_each(|part| self.send(&FromHost::Input(part.to_vec())))
    }

    /// Closes the standard input of the command.
    ///
    /// # Errors
    ///
    /// Fails if the connection breaks.
    pub fn end_input(&self) -> Result<(), AgentError> {
        self.send(&FromHost::Input(Vec::new()))
    }

    /// Sends a signal to the command, or resizes its terminal.
    ///
    /// # Errors
    ///
    /// Fails if the connection breaks.
    pub fn control(&self, control: Control) -> Result<(), AgentError> {
        self.send(&FromHost::Control(control))
    }

    /// Closes the connection, even if other threads are using it. A command that is still running
    /// is killed, as on drop.
    pub fn close(&self) {
        // The connection may be closed already.
        let _ = self.connection.shutdown(Shutdown::Both);
    }

    /// Sends a message, unless the command has ended.
    fn send(&self, message: &FromHost) -> Result<(), AgentError> {
        match message.write(&mut &self.connection) {
            // The final event of the command can still be read.
            Err(ProtocolError::Interrupted(error)) if is_closed_by_peer(&error) => Ok(()),
            result => Ok(result?),
        }
    }
}

/// The descriptor is readable when an event is available.
impl AsFd for RunningCommand {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.connection.as_fd()
    }
}
