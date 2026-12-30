//! The helper from the point of view of its VM process.
//!
//! A process has only one VM, so it also has only one helper, which is a global variable.

use std::io::{self, ErrorKind};
use std::mem;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kiln_fork::port_channel::{Handover, MAX_RIGHTS, RightReceiver, RightSender};
use kiln_memory::SentMemory;
use kiln_thread::thread;
use rustix::io::retry_on_intr;
use rustix::process::{Pid, WaitOptions, waitpid};

use super::parcel::Parcel;
use super::service::{Answer, Request, serve};
use super::{MAIN, messages};

/// The time limit for each part of an answer. The helper answers within milliseconds, unless the
/// host has far too little memory.
const TIMEOUT: Duration = Duration::from_secs(30);

/// The helper of this process.
static HELPER: Mutex<State> = Mutex::new(State::Missing);

/// The state of the helper.
#[derive(Debug)]
enum State {
    /// The process has not needed a helper, or does not need it any more.
    Missing,
    /// The helper waits for requests.
    Running(Helper),
    /// The helper could not be started, or has failed, for this reason.
    Failed(String),
}

/// The connection to the helper, which exits when the connection is closed.
#[derive(Debug)]
struct Helper {
    /// The process.
    process: Pid,
    /// The socket for requests, files and answers.
    stream: UnixStream,
    /// The channel for the guest memory.
    rights: RightSender,
}

/// Returns the state of the helper.
fn state() -> MutexGuard<'static, State> {
    HELPER.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts the helper if this process has none. The process must not have used the hypervisor, and
/// should have no guest memory yet. [`check`] reports a failure.
pub(in crate::machine) fn start() {
    if !matches!(*state(), State::Missing) {
        return;
    }
    // The helper and its children have a copy of the variable, so nothing may hold the lock now.
    let started = Helper::start();
    *state() = match started {
        Ok(helper) => State::Running(helper),
        Err(error) => {
            log::debug!("this process cannot have a forkable VM: {error}");
            State::Failed(error.to_string())
        }
    };
}

/// Checks that the helper is running.
///
/// # Errors
///
/// Fails with the reason if it is not.
pub(super) fn check() -> io::Result<()> {
    with(|_| Ok(()))
}

/// Ends the helper, if there is one.
pub(super) fn end() {
    let previous = mem::replace(&mut *state(), State::Missing);
    let State::Running(Helper { process, .. }) = previous else {
        return;
    };
    // The kernel keeps the exit code until this process has read it. The VM does not wait for that.
    let reaper = thread("reaper").spawn(move || {
        if let Err(error) = retry_on_intr(|| waitpid(Some(process), WaitOptions::empty())) {
            log::debug!("cannot wait for the helper: {error}");
        }
    });
    if let Err(error) = reaper {
        log::debug!("the helper remains as a zombie process: {error}");
    }
}

/// Lets the helper install these rules. [`finish_confinement`] waits for the result.
///
/// # Errors
///
/// Fails if the helper has ended.
pub(super) fn begin_confinement(rules: &[u8]) -> io::Result<()> {
    with(|helper| helper.request(&Request::Confine(rules.to_owned())))
}

/// Waits until the helper is confined.
///
/// # Errors
///
/// Fails if the helper cannot confine itself, or has ended.
pub(super) fn finish_confinement() -> io::Result<()> {
    with(|helper| helper.answer().map(drop))
}

/// Lets the helper fork one process for each child. Returns the process IDs, or the error of the
/// host for each child.
///
/// # Errors
///
/// Fails if the helper cannot map the memory, or has ended.
pub(super) fn fork(copies: SentMemory, children: &[Parcel]) -> io::Result<Vec<io::Result<Pid>>> {
    with(|helper| {
        helper.request(&Request::Fork {
            child_count: children.len(),
            right_count: copies.rights.len(),
            is_mapped_from_files: copies.is_mapped_from_files,
        })?;
        let mut rights = copies.rights.into_iter().peekable();
        while rights.peek().is_some() {
            helper
                .rights
                .send(rights.by_ref().take(MAX_RIGHTS).collect())?;
        }
        for child in children {
            messages::send(&helper.stream, &child.to_bytes()?, &child.files)?;
        }
        let answers = helper.answer()?.into_iter();
        let processes = answers.map(|answer| {
            let process = answer.map_err(io::Error::from)?;
            Pid::from_raw(process).ok_or_else(|| ErrorKind::InvalidData.into())
        });
        Ok(processes.collect())
    })
}

/// Performs an operation with the helper. The helper ends if the operation fails, because the next
/// answer could belong to this request.
fn with<T>(operation: impl FnOnce(&mut Helper) -> io::Result<T>) -> io::Result<T> {
    let mut state = state();
    let helper = match &mut *state {
        State::Running(helper) => helper,
        State::Missing => return Err(io::Error::other("the process has not prepared forks")),
        State::Failed(reason) => return Err(io::Error::other(reason.clone())),
    };
    operation(helper).inspect_err(|error| *state = State::Failed(error.to_string()))
}

impl Helper {
    /// Forks this process.
    fn start() -> io::Result<Self> {
        if MAIN.get().is_none() {
            let problem = "the program has not called `set_main_of_children`";
            return Err(io::Error::other(problem));
        }
        kiln_fork::check_threads()?;
        let (stream, far) = UnixStream::pair()?;
        for timeout in [UnixStream::set_read_timeout, UnixStream::set_write_timeout] {
            timeout(&stream, Some(TIMEOUT))?;
        }
        let handover = Handover::begin()?;
        let kept = [far.as_raw_fd()];
        let main = || match RightReceiver::connect() {
            Ok(rights) => serve(&far, &rights),
            // The parent notices the end of the connection.
            Err(_) => 1,
        };
        // SAFETY: `serve` uses only its socket, the port and the files that it receives. The check
        // above ensures that it can allocate memory and write to the log.
        let process = unsafe { kiln_fork::fork(&kept, main) };
        let rights = handover.end()?;
        Ok(Self {
            process: process?,
            stream,
            rights,
        })
    }

    /// Sends a request.
    fn request(&self, request: &Request) -> io::Result<()> {
        messages::send(&self.stream, &serde_json::to_vec(request)?, &[])
    }

    /// Waits for the answer to a request.
    fn answer(&self) -> io::Result<Vec<Answer>> {
        let (bytes, _) = messages::receive(&self.stream)?;
        let answer: Result<Vec<Answer>, String> = serde_json::from_slice(&bytes)?;
        answer.map_err(io::Error::other)
    }
}
