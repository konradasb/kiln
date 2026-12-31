//! The helper from the point of view of its VM process.
//!
//! A process has only one VM, so it also has only one helper, which is a global variable.

use std::io::{self, ErrorKind};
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
use super::service::{Answers, Request, serve};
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

/// The connection to the helper, which exits when the connection is closed. A drop does not wait
/// for the exit.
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
    *state() = State::Missing;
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
    let confined = with(|helper| helper.answer())?;
    confined.map(drop).map_err(io::Error::other)
}

/// Lets the helper fork one process for each child. Returns the process IDs, or the error of the
/// host for each child.
///
/// # Errors
///
/// Fails if the helper cannot map the memory, or has ended. No child remains then, unless the
/// answer of the helper arrives just after the time limit.
pub(super) fn fork(copies: SentMemory, children: &[Parcel]) -> io::Result<Vec<io::Result<Pid>>> {
    let answers = with(|helper| helper.fork(copies, children))?;
    let answers = answers.map_err(io::Error::other)?.into_iter();
    let processes = answers.map(|answer| {
        let process = answer.map_err(io::Error::from)?;
        Pid::from_raw(process).ok_or_else(|| ErrorKind::InvalidData.into())
    });
    Ok(processes.collect())
}

/// Performs an operation with the helper of this process.
fn with<T>(operation: impl FnOnce(&mut Helper) -> io::Result<T>) -> io::Result<T> {
    state().perform(operation)
}

impl State {
    /// Performs an operation with the helper. The helper ends if the operation fails, because the
    /// next answer could belong to this request. A request that the helper has refused is not such
    /// a failure.
    fn perform<T>(
        &mut self,
        operation: impl FnOnce(&mut Helper) -> io::Result<T>,
    ) -> io::Result<T> {
        let helper = match self {
            Self::Running(helper) => helper,
            Self::Missing => return Err(io::Error::other("the process has not prepared forks")),
            Self::Failed(reason) => return Err(io::Error::other(reason.clone())),
        };
        operation(helper).inspect_err(|error| *self = Self::Failed(error.to_string()))
    }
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
        // The children send their spans to the exporter of this process.
        let exporter = kiln_trace::recording_files();
        let mut kept = vec![far.as_raw_fd()];
        kept.extend(exporter.map(|file| file.as_raw_fd()));
        let main = || match RightReceiver::connect() {
            Ok(rights) => serve(&far, &rights),
            // The parent notices the end of the connection.
            Err(_) => 1,
        };
        // SAFETY: `serve` uses only its socket, the port, the files that it receives, and the files
        // for spans. The check above ensures that it can allocate memory and write to the log.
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

    /// Requests one process for each child, and returns the answer.
    fn fork(&mut self, copies: SentMemory, children: &[Parcel]) -> io::Result<Answers> {
        self.request(&Request::Fork {
            child_count: children.len(),
            right_count: copies.rights.len(),
            is_mapped_from_files: copies.is_mapped_from_files,
        })?;
        let mut rights = copies.rights.into_iter().peekable();
        while rights.peek().is_some() {
            let some = rights.by_ref().take(MAX_RIGHTS);
            self.rights.send(some.collect())?;
        }
        for child in children {
            messages::send(&self.stream, &child.to_bytes()?, &child.files)?;
        }
        self.answer()
    }

    /// Waits for the answer to a request.
    fn answer(&self) -> io::Result<Answers> {
        let (bytes, _) = messages::receive(&self.stream)?;
        Ok(serde_json::from_slice(&bytes)?)
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        // The kernel keeps the exit code until this process has read it. The VM does not wait for
        // that.
        let process = self.process;
        let reaper = thread("reaper").spawn(move || {
            if let Err(error) = retry_on_intr(|| waitpid(Some(process), WaitOptions::empty())) {
                log::debug!("cannot wait for the helper: {error}");
            }
        });
        if let Err(error) = reaper {
            log::debug!("the helper remains as a zombie process: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::time::Instant;

    use rustix::process::{WaitId, WaitIdOptions, waitid};

    use super::*;

    #[test]
    fn a_refused_fork_does_not_prevent_the_next_one() {
        let (stream, far) = UnixStream::pair().unwrap();
        // This process takes the place of the helper, and exits at once.
        let process = Command::new("true").spawn().unwrap().id();
        let process = Pid::from_raw(process.try_into().unwrap()).unwrap();
        let mut state = State::Running(Helper {
            process,
            stream,
            rights: Handover::begin().unwrap().end().unwrap(),
        });
        let nothing = || SentMemory {
            rights: Vec::new(),
            is_mapped_from_files: false,
        };
        // The answers can precede the requests.
        for answer in [Answers::Err("no memory".to_owned()), Ok(Vec::new())] {
            messages::send(&far, &serde_json::to_vec(&answer).unwrap(), &[]).unwrap();
        }
        let refused = state.perform(|helper| helper.fork(nothing(), &[]));
        assert_eq!(refused.unwrap().unwrap_err(), "no memory");
        let forked = state.perform(|helper| helper.fork(nothing(), &[]));
        assert!(forked.unwrap().unwrap().is_empty());

        // Without a connection, the helper is lost.
        drop(far);
        state.perform(|helper| helper.answer()).unwrap_err();
        assert!(matches!(state, State::Failed(_)));
        // This look at the process does not remove it.
        let look = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        let deadline = Instant::now() + Duration::from_secs(10);
        while waitid(WaitId::Pid(process), look).is_ok() {
            assert!(Instant::now() < deadline, "the helper is a zombie process");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
