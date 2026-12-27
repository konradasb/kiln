//! Processing of a connection.

use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::time::{Duration, Instant};

use kiln_agent_protocol::{
    Ending, FromGuest, FromHost, ProtocolError, Reason, Refusal, Request, TerminalSize,
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::net::{Shutdown, shutdown};
use thiserror::Error;

use crate::init::supervisor::Attachment;
use crate::server::Services;
use crate::{command, files, tunnel};

/// The time for the host to close a connection after the last message.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(10);

/// Error while processing a request.
#[derive(Debug, Error)]
pub(crate) enum ServiceError {
    /// The operation failed. The error is sent to the host.
    #[error("{}", .0.message)]
    Refused(Refusal),
    /// The connection failed, or the host has violated the protocol.
    #[error(transparent)]
    Connection(#[from] ProtocolError),
    /// The host has closed the connection to a server, which is an ordinary end.
    #[error("the host has closed the connection")]
    HostGone,
}

impl ServiceError {
    /// Creates an error that is sent to the host.
    pub(crate) fn new(reason: Reason, message: impl Into<String>) -> Self {
        let message = message.into();
        Self::Refused(Refusal { reason, message })
    }

    /// Creates an error for a failed system call.
    pub(crate) fn refused(action: &str, error: &io::Error) -> Self {
        Self::new(reason_of(error), format!("cannot {action}: {error}"))
    }
}

/// Returns the category of an I/O error.
pub(crate) fn reason_of(error: &io::Error) -> Reason {
    match error.kind() {
        io::ErrorKind::NotFound => Reason::NotFound,
        io::ErrorKind::PermissionDenied => Reason::NotPermitted,
        _ => Reason::Failed,
    }
}

/// Processes the request of a connection.
///
/// # Errors
///
/// Fails if the result cannot be sent to the host.
pub(crate) fn serve(connection: &File, services: &Services) -> io::Result<()> {
    let result = match FromHost::read(&mut &*connection) {
        Ok(Some(FromHost::Request(Request::Attach { terminal }))) => {
            match attach(connection, terminal, services) {
                // The supervisor sends the result.
                Ok(()) => return Ok(()),
                Err(error) => Err(error),
            }
        }
        Ok(Some(FromHost::Request(request))) => fulfil(&request, connection, services),
        // The host has only checked whether the agent is listening.
        Ok(None) => return Ok(()),
        Ok(Some(_)) => Err(ServiceError::new(
            Reason::InvalidRequest,
            "the first message must be a request",
        )),
        Err(error @ (ProtocolError::Unreadable { .. } | ProtocolError::UnknownKind { .. })) => {
            Err(ServiceError::new(Reason::InvalidRequest, error.to_string()))
        }
        Err(error) => Err(error.into()),
    };
    finish(connection, result)
}

/// Sends the result of an operation to the host, and closes the connection.
///
/// # Errors
///
/// Fails if the result cannot be sent.
pub(crate) fn finish(connection: &File, result: Result<Ending, ServiceError>) -> io::Result<()> {
    let last = match result {
        Ok(ending) => FromGuest::Ended(ending),
        Err(ServiceError::Refused(refusal)) => FromGuest::Refused(refusal),
        Err(ServiceError::Connection(error)) => return Err(io::Error::other(error)),
        Err(ServiceError::HostGone) => return Ok(()),
    };
    last.write(&mut &*connection).map_err(io::Error::other)?;
    close(connection, CLOSE_TIMEOUT)
}

/// Closes a connection after the last message.
///
/// The host may still be sending input. If the connection ended at once, that would fail, and a
/// host that learns of the failure first may never read the last message. The rest of the input is
/// therefore discarded until the host closes the connection.
fn close(mut connection: &File, timeout: Duration) -> io::Result<()> {
    shutdown(connection, Shutdown::Write)?;
    let deadline = Instant::now() + timeout;
    let mut discarded = [0; 4096];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let left = Timespec::try_from(left).map_err(io::Error::other)?;
        let mut sources = [PollFd::new(connection, PollFlags::IN)];
        match poll(&mut sources, Some(&left)) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(error) => return Err(error.into()),
        }
        match connection.read(&mut discarded) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            // The host has closed the connection without reading all of it.
            Err(error) if error.kind() == ErrorKind::ConnectionReset => return Ok(()),
            Err(error) => return Err(error),
        }
    }
}

/// Connects the host to the program of the guest, which starts now.
fn attach(
    connection: &File,
    terminal: Option<TerminalSize>,
    services: &Services,
) -> Result<(), ServiceError> {
    let attachments = services.attachments.as_ref().ok_or_else(|| {
        let message = "no program in the guest waits for a client";
        ServiceError::new(Reason::InvalidRequest, message)
    })?;
    let sender = attachments.lock().ok().and_then(|mut sender| sender.take());
    let sender = sender.ok_or_else(|| {
        let message = "another client has already attached to the program";
        ServiceError::new(Reason::InvalidRequest, message)
    })?;
    let failed = |error: &io::Error| ServiceError::refused("attach to the program", error);
    let connection = connection.try_clone().map_err(|error| failed(&error))?;
    let attachment = Attachment {
        connection,
        terminal,
    };
    sender
        .send(attachment)
        .map_err(|_| failed(&ErrorKind::BrokenPipe.into()))
}

/// Executes a request.
fn fulfil(
    request: &Request,
    connection: &File,
    services: &Services,
) -> Result<Ending, ServiceError> {
    match request {
        Request::Run(command) => command::run(command, connection, &services.environment),
        Request::WriteFiles { path, name } => files::receive(path, name, connection),
        Request::ReadFiles { path } => files::send(path, connection),
        Request::Connect { port } => tunnel::run(*port, connection),
        _ => Err(ServiceError::new(
            Reason::InvalidRequest,
            "this version of the agent does not support the request",
        )),
    }
}

#[cfg(test)]
mod tests;
