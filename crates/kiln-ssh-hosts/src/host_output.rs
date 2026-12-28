//! The output of a command that `kiln` runs on a host.

use std::io::{self, Read};
use std::os::fd::AsFd;
use std::process::{ExitStatus, Stdio};
use std::time::Instant;

use kiln_api::Problem;
use kiln_error_codes::ErrorCode;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use serde::Deserialize;

use crate::HostError;
use crate::ssh_process::SshProcess;

/// The maximum size of the output in bytes, which is that of a response of the API.
const MAX_OUTPUT_SIZE: usize = 16 << 20;

/// The maximum size of the messages in bytes.
const MAX_MESSAGES_SIZE: usize = 256 << 10;

/// The maximum length in bytes of a message that is not from Kiln.
const MAX_REASON_LENGTH: usize = 1024;

/// The size of a single read in bytes.
const PIECE_SIZE: usize = 16 << 10;

/// The exit code of `ssh` if there is no connection.
const NO_CONNECTION: i32 = 255;

/// The exit code of a shell if a program does not exist.
const NO_PROGRAM: i32 = 127;

/// The exit code of `kiln` for invalid arguments.
const INVALID_ARGUMENTS: i32 = 2;

/// The output of a successful command on a host.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HostOutput {
    /// The standard output.
    pub output: Vec<u8>,
    /// The messages of Kiln on the host for its user, such as warnings.
    pub messages: Vec<String>,
}

/// A message of Kiln in JSON, as in `docs/tracing.md`.
#[derive(Debug, Deserialize)]
struct LogLine {
    /// The text.
    message: String,
    /// The error code, if the message is the failure of the command.
    code: Option<String>,
    /// The fix of the failure.
    fix: Option<String>,
}

/// The output and the messages that have arrived.
#[derive(Debug, Default)]
struct Received {
    /// The standard output.
    output: Vec<u8>,
    /// The standard error.
    messages: Vec<u8>,
}

/// Runs a command until its end. `host` is the name of the host for errors.
pub(crate) fn run(
    host: &str,
    command: &mut std::process::Command,
    deadline: Option<Instant>,
) -> Result<HostOutput, HostError> {
    let command = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut process = SshProcess::start(command).map_err(|error| no_ssh(host, &error))?;
    let failed = |error: io::Error| match error.kind() {
        io::ErrorKind::TimedOut => HostError::timed_out(host),
        io::ErrorKind::FileTooLarge => HostError::invalid_answer(host, error),
        _ => HostError::not_reached(host, error),
    };
    let received = receive(&mut process, deadline).map_err(failed)?;
    let status = process.wait_until(deadline).map_err(failed)?;
    let status = status.ok_or_else(|| HostError::timed_out(host))?;
    result(host, status, received)
}

/// Returns the error for an `ssh` program that cannot be started.
pub(crate) fn no_ssh(host: &str, error: &io::Error) -> HostError {
    HostError::not_reached(host, format!("cannot run `ssh`: {error}"))
}

/// Receives the output until its end, and the messages that arrive until then.
fn receive(process: &mut SshProcess, deadline: Option<Instant>) -> io::Result<Received> {
    let files = process.files();
    let (output, messages) = (files.stdout.take(), files.stderr.take());
    let mut output = output.ok_or(io::ErrorKind::BrokenPipe)?;
    let mut messages = messages.ok_or(io::ErrorKind::BrokenPipe)?;
    let mut received = Received::default();
    let mut has_messages = true;
    loop {
        let limit = timeout_until(deadline)?;
        let mut files = vec![PollFd::new(&output, PollFlags::IN)];
        files.extend(has_messages.then(|| PollFd::new(&messages, PollFlags::IN)));
        wait(&mut files, limit.as_ref())?;
        let is_ready =
            |file: Option<&PollFd<'_>>| file.is_some_and(|file| !file.revents().is_empty());
        let (new_output, new_messages) = (is_ready(files.first()), is_ready(files.get(1)));
        if new_messages {
            has_messages = read_piece(&mut messages, &mut received.messages, MAX_MESSAGES_SIZE)?;
        }
        if new_output && !read_piece(&mut output, &mut received.output, MAX_OUTPUT_SIZE)? {
            break;
        }
    }
    // The messages may never end: some versions of `ssh` leave the file open in the background
    // process of a shared connection. The last ones arrive before the end of the process.
    process.wait_until(deadline)?;
    while has_messages && is_readable(&messages)? {
        has_messages = read_piece(&mut messages, &mut received.messages, MAX_MESSAGES_SIZE)?;
    }
    Ok(received)
}

/// Returns the time until the deadline, or an error after it.
pub(crate) fn timeout_until(deadline: Option<Instant>) -> io::Result<Option<Timespec>> {
    let Some(deadline) = deadline else {
        return Ok(None);
    };
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(io::ErrorKind::TimedOut.into());
    }
    // A timeout that is too long for the system is equivalent to none.
    Ok(Timespec::try_from(remaining).ok())
}

/// Waits for an event of one of the files.
pub(crate) fn wait(files: &mut [PollFd<'_>], timeout: Option<&Timespec>) -> io::Result<()> {
    match poll(files, timeout) {
        Ok(_) | Err(Errno::INTR) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Returns whether a read of the file would not wait.
fn is_readable(file: impl AsFd) -> io::Result<bool> {
    let mut files = [PollFd::new(&file, PollFlags::IN)];
    wait(&mut files, Some(&Timespec::default()))?;
    Ok(files.iter().any(|file| !file.revents().is_empty()))
}

/// Reads once from a file that is ready. Returns whether there can be more.
pub(crate) fn read_piece(
    file: &mut impl Read,
    received: &mut Vec<u8>,
    max_size: usize,
) -> io::Result<bool> {
    let mut piece = [0; PIECE_SIZE];
    let count = match file.read(&mut piece) {
        Err(error) if error.kind() == io::ErrorKind::Interrupted => return Ok(true),
        count => count?,
    };
    received.extend_from_slice(piece.get(..count).unwrap_or_default());
    if received.len() > max_size {
        let message = format!("the size exceeds {max_size} bytes");
        return Err(io::Error::new(io::ErrorKind::FileTooLarge, message));
    }
    Ok(count > 0)
}

/// Returns the result of a command that has ended.
fn result(host: &str, status: ExitStatus, received: Received) -> Result<HostOutput, HostError> {
    if status.success() {
        let lines = LogLine::all_in(&received.messages).into_iter();
        return Ok(HostOutput {
            output: received.output,
            messages: lines.map(|line| line.message).collect(),
        });
    }
    Err(error_of(host, status, &received.messages))
}

/// Returns the error for an unsuccessful end of `ssh`, given its standard error.
pub(crate) fn error_of(host: &str, status: ExitStatus, messages: &[u8]) -> HostError {
    let problems: Vec<_> = LogLine::all_in(messages)
        .into_iter()
        .filter_map(LogLine::into_problem)
        .collect();
    if !problems.is_empty() {
        return HostError::failed(host, problems);
    }
    let reason = reason_in(messages);
    let reason = if reason.is_empty() {
        format!("`ssh` ended with {status}")
    } else {
        reason
    };
    match status.code() {
        Some(NO_CONNECTION) | None => HostError::not_reached(host, reason),
        Some(NO_PROGRAM) => HostError::no_kiln(host),
        Some(INVALID_ARGUMENTS) => HostError::too_old(host, reason),
        Some(_) => HostError::invalid_answer(host, reason),
    }
}

/// Returns the last lines of a text that is not from Kiln.
fn reason_in(messages: &[u8]) -> String {
    let start = messages.len().saturating_sub(MAX_REASON_LENGTH);
    let end = messages.get(start..).unwrap_or_default();
    String::from_utf8_lossy(end).trim().replace("\r\n", "\n")
}

impl LogLine {
    /// Returns the messages of Kiln in a text, which can also contain those of other programs.
    fn all_in(messages: &[u8]) -> Vec<Self> {
        let lines = messages.split(|byte| *byte == b'\n');
        lines
            .filter_map(|line| serde_json::from_slice(line).ok())
            .collect()
    }

    /// Returns the failure of the command, if the message is one.
    fn into_problem(self) -> Option<Problem> {
        let code = self.code?;
        // A newer Kiln can have codes that this version does not know.
        let known = code.parse().unwrap_or(ErrorCode::Internal);
        Some(Problem {
            code,
            fix: self.fix,
            ..Problem::new(known, self.message)
        })
    }
}
