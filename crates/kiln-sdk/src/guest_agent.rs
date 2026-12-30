//! Runs commands in a guest, copies files and connects to servers, with the guest agent.

use std::io::ErrorKind;
use std::net::Shutdown;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use kiln_agent_protocol::{
    AttachedProgram, Command, Control, Ending, Entry, EntryKind, FromGuest, FromHost,
    MAX_CONTENT_SIZE, PORT, ProtocolError, Reason, Refusal, Request, TerminalSize,
};
use kiln_file_copy::{CopyError, Destination, Piece};
use kiln_units::ByteSize;
use thiserror::Error;

use crate::timed_stream::{Limits, TimedStream, deadline_after};
use crate::vsock::{GuestVsock, VsockError};

mod connection;

pub use connection::GuestConnection;

/// Default time limit for the agent to become ready.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// Default maximum size of the output that [`GuestAgent::run`] collects. It is large enough for the
/// output of ordinary commands, and small enough for the memory of a host that runs many of them.
const DEFAULT_MAX_OUTPUT: ByteSize = ByteSize::from_mib(16);

/// Error of a request to the guest agent.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum AgentError {
    /// The agent is not reachable: it is not installed, or does not listen yet.
    #[error("cannot connect to the guest agent: {0}")]
    NotReached(#[from] VsockError),
    /// The connection broke, or the program at the other end is not the agent.
    #[error("the connection to the guest agent failed: {0}")]
    Broken(#[from] ProtocolError),
    /// The agent closed the connection early, or sent an unexpected message.
    #[error("the guest agent closed the connection early or sent an unexpected message")]
    UnexpectedMessage,
    /// The agent refused the request.
    #[error("the guest agent refused the request: {}", .0.message)]
    Refused(Refusal),
    /// No program in the guest listens on the TCP port.
    #[error("no program in the guest listens on TCP port {port} of the loopback address")]
    PortClosed {
        /// The port.
        port: u16,
    },
    /// The agent in the guest does not know the request.
    #[error("the guest agent is too old for {operation}, which requires kiln-agent {version}")]
    TooOld {
        /// The operation.
        operation: &'static str,
        /// The first version of the agent with this operation.
        version: &'static str,
    },
    /// The command wrote more output than [`GuestAgent::with_max_output`] permits, and was killed.
    #[error("the command wrote more than {max_output} of output")]
    OutputTooLarge {
        /// The maximum size of both outputs together.
        max_output: ByteSize,
        /// The beginning of the standard output.
        output: Vec<u8>,
        /// The beginning of the standard error.
        error_output: Vec<u8>,
    },
    /// The guest sent more data than [`GuestAgent::with_max_copy_size`] permits. A part of the copy
    /// remains.
    #[error("the guest sent more than the maximum of {max_size} for a copy")]
    CopyTooLarge {
        /// The maximum size.
        max_size: ByteSize,
    },
    /// A file could not be read or written on the host.
    #[error(transparent)]
    NotCopied(CopyError),
}

impl From<CopyError> for AgentError {
    fn from(error: CopyError) -> Self {
        match error {
            CopyError::TooLarge { max_size } => Self::CopyTooLarge { max_size },
            error => Self::NotCopied(error),
        }
    }
}

/// The agent in a guest: the program `kiln-agent`, which must be running in the guest.
///
/// ```no_run
/// use std::path::Path;
/// use kiln_sdk::{GuestAgent, GuestCommand};
///
/// let agent = GuestAgent::new(Path::new("/run/web.vsock"));
/// agent.copy_in(Path::new("site"), "/srv")?;
/// let result = agent.run(&GuestCommand {
///     program: "ls".to_owned(),
///     arguments: vec!["/srv/site".to_owned()],
///     ..GuestCommand::default()
/// })?;
/// println!("{}", String::from_utf8_lossy(&result.output));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// The guest is untrusted. It controls the content of all results, but nothing it sends is written
/// outside the paths chosen by the caller.
#[derive(Clone, Debug)]
pub struct GuestAgent {
    /// The vsock of the guest.
    vsock: GuestVsock,
    /// Time limit for the agent to become ready.
    timeout: Duration,
    /// Maximum size of the collected output of a command.
    max_output: ByteSize,
    /// Maximum size of a copy from the guest.
    max_copy_size: Option<ByteSize>,
}

/// Output and exit status of a command in the guest.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommandResult {
    /// Standard output.
    pub output: Vec<u8>,
    /// Standard error.
    pub error_output: Vec<u8>,
    /// How the command ended.
    pub ending: Ending,
}

impl GuestAgent {
    /// Returns the agent of the guest whose vsock is served at `socket`. For a VM on another host,
    /// use [`Client::guest_agent`](crate::Client::guest_agent).
    #[must_use]
    pub fn new(socket: &Path) -> Self {
        Self::of(GuestVsock::Socket(socket.to_owned()))
    }

    /// Returns the agent of the guest with this vsock.
    pub(crate) fn of(vsock: GuestVsock) -> Self {
        Self {
            vsock,
            timeout: DEFAULT_TIMEOUT,
            max_output: DEFAULT_MAX_OUTPUT,
            max_copy_size: None,
        }
    }

    /// Sets the time limit for the agent to become ready, for example in a guest that is still
    /// booting. The default is 10 seconds. For [`connect`](Self::connect), the limit includes the
    /// start of the server. The operations of the agent have no time limit.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Sets the maximum size of the output that [`run`](Self::run) keeps in memory, for the
    /// standard output and the standard error together. The default is 16 MiB.
    #[must_use]
    pub fn with_max_output(mut self, max_output: ByteSize) -> Self {
        self.max_output = max_output;
        self
    }

    /// Sets the maximum size of a copy from the guest, which is unlimited by default. The size
    /// includes the content of all files, and 4 KiB for each file, directory and link in a copied
    /// directory.
    #[must_use]
    pub fn with_max_copy_size(mut self, max_copy_size: ByteSize) -> Self {
        self.max_copy_size = Some(max_copy_size);
        self
    }

    /// Waits until the agent is ready.
    ///
    /// # Errors
    ///
    /// Fails if the agent is not ready within the time limit.
    pub fn wait_until_ready(&self) -> Result<(), AgentError> {
        self.open().map(drop)
    }

    /// Runs a command without input, and collects its output.
    ///
    /// # Errors
    ///
    /// Fails if the command cannot be started, or writes more output than
    /// [`with_max_output`](Self::with_max_output) permits. An unsuccessful command is not an error;
    /// see [`CommandResult::ending`].
    pub fn run(&self, command: &Command) -> Result<CommandResult, AgentError> {
        let running = self.start(command)?;
        running.end_input()?;
        let (mut output, mut error_output) = (Vec::new(), Vec::new());
        let mut remaining = self.max_output.as_usize();
        loop {
            let (collected, bytes) = match running.next_event()? {
                CommandEvent::Output(bytes) => (&mut output, bytes),
                CommandEvent::ErrorOutput(bytes) => (&mut error_output, bytes),
                CommandEvent::Ended(ending) => {
                    return Ok(CommandResult {
                        output,
                        error_output,
                        ending,
                    });
                }
            };
            collected.extend(bytes.iter().take(remaining));
            let Some(rest) = remaining.checked_sub(bytes.len()) else {
                return Err(AgentError::OutputTooLarge {
                    max_output: self.max_output,
                    output,
                    error_output,
                });
            };
            remaining = rest;
        }
    }

    /// Starts a command, for callers that provide input or process the output as it arrives.
    ///
    /// # Errors
    ///
    /// Fails if the agent is not ready within the time limit. If the command does not exist,
    /// [`RunningCommand::next_event`] returns the error.
    pub fn start(&self, command: &Command) -> Result<RunningCommand, AgentError> {
        let connection = self.open()?;
        let request = FromHost::Request(Request::Run(command.clone()));
        request.write(&mut &connection)?;
        Ok(RunningCommand { connection })
    }

    /// Attaches to the program of a VM from a container image, and starts it. The program must wait
    /// for this, and accepts only one client. If the connection ends, the program continues, and
    /// writes its output to the console of the VM.
    ///
    /// # Errors
    ///
    /// Fails if the agent is not ready within the time limit. If the program cannot be started,
    /// [`RunningCommand::next_event`] returns the error.
    pub fn attach(&self, terminal: Option<TerminalSize>) -> Result<RunningCommand, AgentError> {
        let connection = self.open()?;
        FromHost::Request(Request::Attach { terminal }).write(&mut &connection)?;
        Ok(RunningCommand { connection })
    }

    /// Attaches to the program of a VM from a container image while the program is running. Also
    /// returns whether the program has a terminal and accepts input. The first event is the next
    /// output, and the console log of the VM contains the earlier output.
    ///
    /// The program accepts one client at a time. If the connection ends, the program continues. The
    /// guest also closes the connection of a client that reads no output for several seconds.
    ///
    /// # Errors
    ///
    /// Fails if the agent does not answer within the time limit, and with [`AgentError::TooOld`] if
    /// it does not support the request. The reason of a refusal is [`Reason::NoProgram`] if the VM
    /// is not from a container image, and [`Reason::Busy`] if another client is attached.
    pub fn attach_running(
        &self,
        terminal: Option<TerminalSize>,
    ) -> Result<(AttachedProgram, RunningCommand), AgentError> {
        let connection = self.open()?;
        let prepared = connection.set_nonblocking(true);
        prepared.map_err(VsockError::Interrupted)?;
        let limits = Limits::until(deadline_after(self.timeout));
        let mut connection = TimedStream::new(connection, limits);
        FromHost::Request(Request::AttachRunning { terminal }).write(&mut connection)?;
        let answer = FromGuest::read(&mut connection).map_err(|error| match error {
            ProtocolError::Interrupted(error) if error.kind() == ErrorKind::TimedOut => {
                VsockError::TimedOut.into()
            }
            error => AgentError::from(error),
        })?;
        match answer {
            Some(FromGuest::Attached(program)) => {
                let connection = connection.into_blocking();
                let connection = connection.map_err(VsockError::Interrupted)?;
                Ok((program, RunningCommand { connection }))
            }
            Some(FromGuest::Refused(refusal)) if refusal.reason == Reason::InvalidRequest => {
                Err(AgentError::TooOld {
                    operation: "clients of a running program",
                    version: "1.1",
                })
            }
            Some(FromGuest::Refused(refusal)) => Err(AgentError::Refused(refusal)),
            _ => Err(AgentError::UnexpectedMessage),
        }
    }

    /// Copies a file or directory tree into the guest. If `to` is an existing directory, the copy
    /// is created inside it.
    ///
    /// # Errors
    ///
    /// Fails if the source cannot be read or the destination cannot be written. A partial copy may
    /// remain.
    pub fn copy_in(&self, from: &Path, to: &str) -> Result<(), AgentError> {
        self.send_files(to, name_of(from)?, |connection| {
            kiln_file_copy::send(from, |piece| {
                let message = match piece {
                    Piece::Entry(entry) => FromHost::Entry(entry),
                    Piece::Content(content) => FromHost::Input(content.to_vec()),
                };
                Ok(message.write(&mut &*connection)?)
            })
        })
    }

    /// Writes a file in the guest with this content and these permissions, such as `0o644`. An
    /// existing file is replaced. The directory must exist. To read a file, [`run`](Self::run)
    /// `cat`.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be written. A part of it may remain.
    pub fn write_file(&self, path: &str, content: &[u8], mode: u32) -> Result<(), AgentError> {
        // Without a name, the agent refuses a path that is a directory.
        self.send_files(path, String::new(), |mut connection| {
            let entry = Entry {
                path: Vec::new(),
                mode,
                kind: EntryKind::File,
            };
            FromHost::Entry(entry).write(&mut connection)?;
            for part in content.chunks(MAX_CONTENT_SIZE) {
                FromHost::Input(part.to_vec()).write(&mut connection)?;
            }
            Ok(())
        })
    }

    /// Sends files to a path in the guest. `name` is that of the copy in an existing directory.
    fn send_files(
        &self,
        to: &str,
        name: String,
        send: impl FnOnce(&UnixStream) -> Result<(), AgentError>,
    ) -> Result<(), AgentError> {
        let connection = &self.open()?;
        let send_all = || {
            let path = to.to_owned();
            let request = Request::WriteFiles { path, name };
            FromHost::Request(request).write(&mut &*connection)?;
            send(connection)?;
            Ok(FromHost::Input(Vec::new()).write(&mut &*connection)?)
        };
        match send_all() {
            // The agent closed the connection, and probably sent the reason before.
            Err(AgentError::Broken(error)) => match FromGuest::read(&mut &*connection) {
                Ok(Some(FromGuest::Refused(refusal))) => Err(AgentError::Refused(refusal)),
                _ => Err(error.into()),
            },
            Err(error) => Err(error),
            Ok(()) => match FromGuest::read(&mut &*connection)? {
                Some(FromGuest::Ended(_)) => Ok(()),
                Some(FromGuest::Refused(refusal)) => Err(AgentError::Refused(refusal)),
                _ => Err(AgentError::UnexpectedMessage),
            },
        }
    }

    /// Copies a file or directory tree out of the guest. If `to` is an existing directory, the copy
    /// is created inside it.
    ///
    /// The guest controls the amount of data, which has no limit by default. See
    /// [`with_max_copy_size`](Self::with_max_copy_size).
    ///
    /// # Errors
    ///
    /// Fails if the source cannot be read, the destination cannot be written, or the copy exceeds
    /// its maximum size. A partial copy may remain.
    pub fn copy_out(&self, from: &str, to: &Path) -> Result<(), AgentError> {
        let mut destination = Destination::new(to, &name_of(Path::new(from))?)?;
        if let Some(max_size) = self.max_copy_size {
            destination = destination.with_max_size(max_size);
        }
        let mut connection = &self.open()?;
        let path = from.to_owned();
        FromHost::Request(Request::ReadFiles { path }).write(&mut connection)?;
        loop {
            match FromGuest::read(&mut connection)? {
                Some(FromGuest::Entry(entry)) => destination.add(&entry)?,
                Some(FromGuest::Output(content)) => destination.write(&content)?,
                Some(FromGuest::Ended(_)) => return Ok(()),
                Some(FromGuest::Refused(refusal)) => return Err(AgentError::Refused(refusal)),
                _ => return Err(AgentError::UnexpectedMessage),
            }
        }
    }

    /// Opens a connection to the agent.
    fn open(&self) -> Result<UnixStream, AgentError> {
        Ok(self.vsock.connect(PORT, self.timeout)?)
    }
}

/// Returns the final component of a path, which is the name of the copy.
fn name_of(path: &Path) -> Result<String, CopyError> {
    let name = path.file_name().map(|name| name.to_str());
    match name {
        Some(Some(name)) => Ok(name.to_owned()),
        Some(None) => Err(CopyError::UnreadableName(path.to_owned())),
        None => Err(CopyError::InvalidName(path.display().to_string())),
    }
}

/// A running command in a guest. The command is killed when this value is dropped, unless it is the
/// program of a VM from a container image.
///
/// Several threads can call the methods concurrently, for example one for output and one for input.
/// A caller that writes a large input must read the output concurrently.
#[derive(Debug)]
pub struct RunningCommand {
    /// The connection to the agent.
    connection: UnixStream,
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
        Ok(match FromGuest::read(&mut &self.connection)? {
            Some(FromGuest::Output(bytes)) => CommandEvent::Output(bytes),
            Some(FromGuest::ErrorOutput(bytes)) => CommandEvent::ErrorOutput(bytes),
            Some(FromGuest::Ended(ending)) => CommandEvent::Ended(ending),
            Some(FromGuest::Refused(refusal)) => return Err(AgentError::Refused(refusal)),
            _ => return Err(AgentError::UnexpectedMessage),
        })
    }

    /// Writes to the standard input of the command, up to [`MAX_CONTENT_SIZE`] per call. An empty
    /// input has no effect.
    ///
    /// # Errors
    ///
    /// Fails if the connection breaks. A write after the end of the command is not an error.
    pub fn write_input(&self, input: &[u8]) -> Result<(), AgentError> {
        if input.is_empty() {
            return Ok(());
        }
        self.send(&FromHost::Input(input.to_vec()))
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
            Err(ProtocolError::Interrupted(error))
                if [ErrorKind::BrokenPipe, ErrorKind::ConnectionReset].contains(&error.kind()) =>
            {
                Ok(())
            }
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

#[cfg(test)]
mod tests;
