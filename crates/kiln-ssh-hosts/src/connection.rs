//! Connections to the API of a VM on a host, through `kiln relay`.
//!
//! Each connection is one `ssh` process, whose standard input and output are one end of a pair of
//! sockets. The client has the other end, and uses it like a connection to a Unix socket.
//!
//! ```text
//! client ── socket ── ssh ══ network ══ sshd ── kiln relay ── API socket of the VM
//! ```
//!
//! `kiln relay` prints [`RELAY_READY`] once it is connected to the VM. Everything before this line
//! is from the start-up files of the shell, and is ignored. If the line does not arrive, the
//! request was not sent, and the messages of `ssh` or Kiln contain the reason.

use std::io::{self, ErrorKind};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{ChildStderr, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use kiln_sdk::{Connector, Error as ClientError};
use rustix::event::{PollFd, PollFlags, Timespec};

use crate::host_output::{error_of, no_ssh, read_piece, timeout_until, wait};
use crate::ssh_process::SshProcess;
use crate::{Host, HostError};

/// The line that `kiln relay --announce` prints before the first byte from the VM.
pub const RELAY_READY: &str = "kiln-relay ready";

/// The maximum size in bytes of the output of the start-up files.
const MAX_PREAMBLE_SIZE: usize = 64 << 10;

/// The maximum size in bytes of the messages of a connection.
const MAX_MESSAGES_SIZE: usize = 256 << 10;

/// The interval of checks for events that no file reports: the end of an `ssh` process whose
/// messages another process still holds, and on macOS the end of a half-closed socket.
const CHECK_INTERVAL: Timespec = Timespec {
    tv_sec: 1,
    tv_nsec: 0,
};

/// The time for `ssh` to exit after the end of its output.
const EXIT_TIME: Duration = Duration::from_secs(1);

/// Opens connections to one VM.
#[derive(Debug)]
pub(crate) struct RelayConnector {
    /// The host.
    host: Host,
    /// The name of the VM.
    vm: String,
}

/// A connection that `kiln relay` has not confirmed yet.
struct NewConnection {
    /// The process.
    process: SshProcess,
    /// The end of the client.
    client_end: UnixStream,
    /// The end of the process.
    process_end: UnixStream,
    /// The standard error of the process, until its end.
    errors: Option<ChildStderr>,
    /// The content of the standard error.
    messages: Vec<u8>,
}

/// The state of the client's end of a connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ClientEnd {
    /// The client can still receive data.
    Open,
    /// The client has closed the socket.
    Closed,
}

impl RelayConnector {
    /// Returns a connector for the VM with this name.
    pub(crate) fn new(host: Host, vm: String) -> Self {
        Self { host, vm }
    }

    /// Opens a connection.
    fn open(&self, deadline: Option<Instant>) -> Result<UnixStream, HostError> {
        let host = self.host.name();
        // The limit of the host also applies to requests that can take any time after this.
        let limit = Instant::now().checked_add(self.host.answer_limit());
        let deadline = [deadline, limit].into_iter().flatten().min();
        let mut new = self.start()?;
        match new.wait_until_ready(deadline) {
            Ok(()) => new
                .supervise()
                .map_err(|error| HostError::not_reached(host, error)),
            Err(error) if error.kind() == ErrorKind::TimedOut => Err(HostError::timed_out(host)),
            Err(error) if error.kind() == ErrorKind::UnexpectedEof => Err(new.failure(host)),
            Err(error) => Err(HostError::invalid_answer(host, error)),
        }
    }

    /// Starts the process.
    fn start(&self) -> Result<NewConnection, HostError> {
        let not_reached = |error| HostError::not_reached(self.host.name(), error);
        let (client_end, process_end) = UnixStream::pair().map_err(not_reached)?;
        let file = || Ok(Stdio::from(OwnedFd::from(process_end.try_clone()?)));
        let mut command = self
            .host
            .logged_command(&["relay", "--announce", "--", &self.vm]);
        command
            .stdin(file().map_err(not_reached)?)
            .stdout(file().map_err(not_reached)?)
            .stderr(Stdio::piped());
        let process = SshProcess::start(&mut command);
        let mut process = process.map_err(|error| no_ssh(self.host.name(), &error))?;
        Ok(NewConnection {
            errors: process.files().stderr.take(),
            process,
            client_end,
            process_end,
            messages: Vec::new(),
        })
    }
}

impl Connector for RelayConnector {
    fn connect(&self, deadline: Option<Instant>) -> Result<UnixStream, ClientError> {
        Ok(self.open(deadline)?)
    }
}

impl NewConnection {
    /// Waits for the line of `kiln relay`. Fails with [`ErrorKind::UnexpectedEof`] if the process
    /// has ended.
    fn wait_until_ready(&mut self, deadline: Option<Instant>) -> io::Result<()> {
        let mut output = Vec::new();
        loop {
            let limit = timeout_until(deadline)?;
            let limit = limit.map_or(CHECK_INTERVAL, |limit| limit.min(CHECK_INTERVAL));
            let mut files = vec![PollFd::new(&self.client_end, PollFlags::IN)];
            let errors = self.errors.as_ref();
            files.extend(errors.map(|errors| PollFd::new(errors, PollFlags::IN)));
            wait(&mut files, Some(&limit))?;
            if files.first().is_some_and(|file| !file.revents().is_empty()) {
                read_piece(&mut self.client_end, &mut output, MAX_PREAMBLE_SIZE)?;
                if let Some(rest) = after_ready_line(&output) {
                    // The VM sends nothing before a request.
                    return if rest.is_empty() {
                        Ok(())
                    } else {
                        Err(io::Error::other("unexpected data before the request"))
                    };
                }
            } else if self.has_ended()? {
                return Err(ErrorKind::UnexpectedEof.into());
            }
        }
    }

    /// Reads the available messages, and returns whether the process has ended.
    fn has_ended(&mut self) -> io::Result<bool> {
        read_messages(&mut self.errors, &mut self.messages)?;
        if self.errors.is_none() {
            let deadline = Instant::now().checked_add(EXIT_TIME);
            self.process.wait_until(deadline)?;
        }
        Ok(self.process.status()?.is_some())
    }

    /// Returns the error of a process that has ended.
    fn failure(mut self, host: &str) -> HostError {
        match self.process.status() {
            Ok(Some(status)) => error_of(host, status, &self.messages),
            _ => HostError::not_reached(host, "`ssh` ended early"),
        }
    }

    /// Returns the end of the client. A thread ends the process once the client has closed it.
    fn supervise(self) -> io::Result<UnixStream> {
        let Self {
            process,
            client_end,
            process_end,
            errors,
            messages: _,
        } = self;
        let thread = thread::Builder::new().name("kiln-ssh".to_owned());
        thread.spawn(move || {
            if let Err(error) = wait_for_end(process, &process_end, errors) {
                log::debug!("cannot wait for the end of an SSH connection: {error}");
            }
            // The client receives the end of the connection now, because this was the last copy of
            // the other end.
        })?;
        Ok(client_end)
    }
}

/// Waits until either side has ended. The process is ended on return.
fn wait_for_end(
    mut process: SshProcess,
    process_end: &UnixStream,
    mut errors: Option<ChildStderr>,
) -> io::Result<()> {
    // After the client has closed its sending side, macOS reports the same events as after the end
    // of the client. They would then interrupt every wait.
    let mut is_half_closed = false;
    loop {
        let mut files = Vec::new();
        if !is_half_closed {
            // Without a requested event, macOS does not report the end of the client.
            files.push(PollFd::new(process_end, PollFlags::PRI));
        }
        let errors_file = errors.as_ref();
        files.extend(errors_file.map(|errors| PollFd::new(errors, PollFlags::IN)));
        wait(&mut files, Some(&CHECK_INTERVAL))?;
        let first = files.first().filter(|_| !is_half_closed);
        is_half_closed |= first.is_some_and(|file| !file.revents().is_empty());
        if state_of_client(process_end)? == ClientEnd::Closed {
            return Ok(());
        }
        let mut messages = Vec::new();
        read_messages(&mut errors, &mut messages)?;
        if !messages.is_empty() {
            let text = String::from_utf8_lossy(&messages);
            log::debug!("message of an SSH connection: {text}");
        }
        if errors.is_none() {
            process.wait_until(Instant::now().checked_add(EXIT_TIME))?;
        }
        if process.status()?.is_some() {
            return Ok(());
        }
    }
}

/// Returns the state of the client, given the other end of its socket.
fn state_of_client(process_end: &UnixStream) -> io::Result<ClientEnd> {
    let mut files = [PollFd::new(process_end, PollFlags::OUT)];
    wait(&mut files, Some(&Timespec::default()))?;
    let is_closed = |file: &PollFd<'_>| file.revents().contains(PollFlags::HUP);
    Ok(if files.iter().any(is_closed) {
        ClientEnd::Closed
    } else {
        ClientEnd::Open
    })
}

/// Reads the messages that have arrived. `errors` is empty after their end.
fn read_messages(errors: &mut Option<ChildStderr>, messages: &mut Vec<u8>) -> io::Result<()> {
    while let Some(file) = errors {
        let mut files = [PollFd::new(file, PollFlags::IN)];
        wait(&mut files, Some(&Timespec::default()))?;
        if files.iter().all(|file| file.revents().is_empty()) {
            break;
        }
        if !read_piece(file, messages, MAX_MESSAGES_SIZE)? {
            *errors = None;
        }
    }
    Ok(())
}

/// Returns the output after the line of `kiln relay`, once the line is complete.
fn after_ready_line(output: &[u8]) -> Option<&[u8]> {
    let mut rest = output;
    loop {
        let end = rest.iter().position(|byte| *byte == b'\n')?;
        let (line, after) = rest.split_at_checked(end)?;
        rest = after.get(1..)?;
        if line == RELAY_READY.as_bytes() {
            return Some(rest);
        }
    }
}
