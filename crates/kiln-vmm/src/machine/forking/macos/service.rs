//! The helper, which creates the children of its VM.
//!
//! The helper only receives memory and files, and forks. It has no VM, no threads and no guest
//! memory between two requests. It writes to no file, and reports its errors to the VM process.

use std::io::{self, PipeReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use kiln_confinement::Confinement;
use kiln_fork::forget_children;
use kiln_fork::port_channel::RightReceiver;
use kiln_memory::{GuestMemory, SentMemory};
use rustix::process::setsid;
use rustix::stdio::{dup2_stderr, dup2_stdin, dup2_stdout};
use serde::{Deserialize, Serialize};

use super::messages;
use super::parcel::Parcel;
use crate::machine::{MachineError, MemoryLayout};

/// The time limit for a right that the VM process has announced.
const TIMEOUT: Duration = Duration::from_secs(10);

/// A request of the VM process.
#[derive(Debug, Deserialize, Serialize)]
pub(super) enum Request {
    /// Install the sandbox profile with these rules.
    Confine(Vec<u8>),
    /// Fork children. Their memory follows over the other channel, and then one message for each
    /// child.
    Fork {
        /// The number of children.
        child_count: usize,
        /// The number of rights to the regions of the memory.
        right_count: usize,
        /// Whether parts of the memory are mapped from files.
        is_mapped_from_files: bool,
    },
}

/// The process ID of a child, or the error of the host.
pub(super) type Answer = Result<i32, HostError>;

/// The answer to a request: a result for each child, or the reason why the helper has refused the
/// whole request.
pub(super) type Answers = Result<Vec<Answer>, String>;

/// An error of the host.
#[derive(Debug, Deserialize, Serialize)]
pub(super) struct HostError {
    /// The error number of the system call, if any.
    number: Option<i32>,
    /// The description.
    text: String,
}

impl From<io::Error> for HostError {
    fn from(error: io::Error) -> Self {
        Self {
            number: error.raw_os_error(),
            text: error.to_string(),
        }
    }
}

impl From<HostError> for io::Error {
    fn from(error: HostError) -> Self {
        let HostError { number, text } = error;
        number.map_or_else(|| Self::other(text), Self::from_raw_os_error)
    }
}

/// Serves the requests of the VM process until its end. Returns the exit code.
pub(super) fn serve(stream: &UnixStream, rights: &RightReceiver) -> u8 {
    if prepare().is_err() {
        return 1;
    }
    // An error of the connection means that the VM process has ended, or ends this process.
    while let Ok((request, _)) = messages::receive(stream) {
        let Ok(request) = serde_json::from_slice(&request) else {
            return 1;
        };
        // A child waits for a byte from this pipe.
        let Ok((confirmations, mut confirm)) = io::pipe() else {
            return 1;
        };
        let answer: Answers = match request {
            Request::Confine(rules) => {
                let confined = Confinement::from_rules(rules).apply();
                confined
                    .map(|()| Vec::new())
                    .map_err(|error| error.to_string())
            }
            Request::Fork {
                child_count,
                right_count,
                is_mapped_from_files,
            } => {
                let received = receive_memory(rights, right_count, is_mapped_from_files);
                let received = received.and_then(|memory| {
                    let children = (0..child_count).map(|_| {
                        let (bytes, files) = messages::receive(stream)?;
                        Parcel::from_bytes(&bytes, files)
                    });
                    Ok((memory, children.collect::<io::Result<Vec<_>>>()?))
                });
                // The connection is in an unknown state after an error.
                let Ok((memory, children)) = received else {
                    return 1;
                };
                fork_all(&memory, children, &confirmations).map_err(|error| error.to_string())
            }
        };
        let child_count = answer.as_ref().map_or(0, Vec::len);
        let answer = serde_json::to_vec(&answer).unwrap_or_default();
        // The end of this process closes the pipe, so children that the VM process does not know
        // end too.
        if messages::send(stream, &answer, &[]).is_err()
            || confirm.write_all(&vec![1; child_count]).is_err()
        {
            return 1;
        }
    }
    0
}

/// Separates this process from the session and the standard files of its VM process.
fn prepare() -> io::Result<()> {
    // The signals of a terminal are for the VM process, whose end this process notices itself.
    setsid()?;
    // Nothing waits for the children.
    forget_children()?;
    // A program that waits for the end of the output of a VM must not wait for this process. The
    // sandbox of a child permits no other file.
    let (reader, writer) = io::pipe()?;
    dup2_stdin(reader)?;
    dup2_stdout(&writer)?;
    dup2_stderr(writer)?;
    Ok(())
}

/// Receives the copies of the guest memory.
fn receive_memory(
    receiver: &RightReceiver,
    count: usize,
    is_mapped_from_files: bool,
) -> io::Result<SentMemory> {
    let mut rights = Vec::new();
    while rights.len() < count {
        rights.extend(receiver.receive(TIMEOUT)?);
    }
    Ok(SentMemory {
        rights,
        is_mapped_from_files,
    })
}

/// Maps the memory, and forks a process for each child.
fn fork_all(
    memory: &SentMemory,
    children: Vec<Parcel>,
    confirmations: &PipeReader,
) -> Result<Vec<Answer>, MachineError> {
    // All children have the same memory.
    let Some(first) = children.first() else {
        return Ok(Vec::new());
    };
    let mapped = MemoryLayout::of_state(first.state())?.allocate()?;
    mapped.replace_with_copies(memory)?;
    let children = children.into_iter();
    Ok(children
        .map(|child| fork(&mapped, child, confirmations))
        .collect())
}

/// Forks a process for a child.
fn fork(memory: &GuestMemory, child: Parcel, confirmations: &PipeReader) -> Answer {
    let mut kept: Vec<_> = child.files.iter().map(AsRawFd::as_raw_fd).collect();
    kept.push(confirmations.as_raw_fd());
    kept.extend(kiln_trace::recording_files().map(|file| file.as_raw_fd()));
    let memory = memory.clone();
    // SAFETY: the child uses the files in `kept`, which belong to it, except for the files for
    // spans, which all children can use, and the guest memory, which it inherits. This process has
    // no other threads.
    let process = unsafe { kiln_fork::fork(&kept, || child.live(memory, confirmations)) };
    Ok(process?.as_raw_pid())
}
