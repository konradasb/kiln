//! Start of a `kiln` process.

use std::ffi::OsString;
use std::hash::{BuildHasher, RandomState};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::{self, Child, Command, ExitStatus};
use std::thread;
use std::time::{Duration, Instant};

use kiln_unix_socket::connect_now;
use rustix::process::{Pid, Signal, kill_process};

use crate::{Client, Error};

/// Time limit for a new process to become ready. This normally takes a few milliseconds, and longer
/// only on an overloaded host.
const READY_TIMEOUT: Duration = Duration::from_secs(10);

/// Interval between two readiness checks.
const INTERVAL: Duration = Duration::from_micros(500);

/// Time limit for a killed process to release the socket. The kernel closes the files of such a
/// process one after another. A `kiln` process waits for the same time for its socket.
const RELEASE_TIMEOUT: Duration = Duration::from_millis(500);

/// Interval between two checks whether the socket was released. Each one is a connection that a
/// running process has to accept.
const RELEASE_INTERVAL: Duration = Duration::from_millis(20);

/// Time limit for the response of a process that serves at the socket.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(1);

/// Time limit for the end of a process after SIGTERM. Kiln reacts only after its wait for a socket
/// in use.
const END_TIMEOUT: Duration = Duration::from_secs(1);

/// The exit code of Kiln for an invalid command line.
const INVALID_ARGUMENTS: i32 = 2;

/// Error of the start of a `kiln` process.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LaunchError {
    /// The program cannot be started.
    #[error("cannot start {}: {source}", program.display())]
    NotStarted {
        /// The program.
        program: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// Another process already serves at the socket.
    #[error("another process already serves at {}", socket.display())]
    SocketInUse {
        /// The socket.
        socket: PathBuf,
    },
    /// The process ended before it was ready. Its standard error contains the reason.
    #[error("Kiln ended before it was ready: {status}{}", advice(*status))]
    Ended {
        /// The exit status.
        status: ExitStatus,
    },
    /// The process was not ready within the time limit, and was killed.
    #[error("Kiln was not ready after {} s", READY_TIMEOUT.as_secs())]
    TimedOut,
}

/// Returns what to do about an exit status, as the end of a sentence.
fn advice(status: ExitStatus) -> &'static str {
    if status.code() == Some(INVALID_ARGUMENTS) {
        ". It refused its arguments. The program must have the version of this SDK or a later one"
    } else {
        ""
    }
}

/// The process that serves at a socket.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Server {
    /// There is none.
    None,
    /// The new process.
    New,
    /// Another process.
    Other,
}

/// Starts Kiln, and returns once the process serves at the socket.
pub(crate) fn launch(command: &mut Command, socket: &Path) -> Result<Child, LaunchError> {
    wait_until_it_is_free(socket)?;
    // A path that begins with a hyphen would be an option if it were an argument of its own.
    let mut option = OsString::from("--socket=");
    option.push(socket);
    // Another process can take the socket in the meantime. The process reports this ID, which a
    // wrapper such as sudo passes on, unlike open files and environment variables.
    let id = new_launch_id();
    let launch_id = format!("--launch-id={id}");
    command.arg("serve").arg(option).arg(launch_id);
    let process = command.spawn();
    let mut process = process.map_err(|source| LaunchError::NotStarted {
        program: command.get_program().into(),
        source,
    })?;
    let served = wait_until_it_serves(&mut process, socket, &id);
    if served.is_err() {
        end(&mut process);
    }
    served.map(|()| process)
}

/// Returns an ID that no other launch has.
fn new_launch_id() -> String {
    // The keys of `RandomState` are random. A fork of this program could have the same ones.
    let number = RandomState::new().hash_one((process::id(), Instant::now()));
    format!("{number:016x}")
}

/// Waits until no process serves at the socket, for a limited time.
fn wait_until_it_is_free(socket: &Path) -> Result<(), LaunchError> {
    let started = Instant::now();
    while serves(socket) {
        if started.elapsed() >= RELEASE_TIMEOUT {
            return Err(LaunchError::SocketInUse {
                socket: socket.to_owned(),
            });
        }
        thread::sleep(RELEASE_INTERVAL);
    }
    Ok(())
}

/// Waits until the process serves at the socket.
fn wait_until_it_serves(process: &mut Child, socket: &Path, id: &str) -> Result<(), LaunchError> {
    let started = Instant::now();
    let mut is_taken = false;
    loop {
        match server_at(socket, id) {
            Server::New => return Ok(()),
            // The new process waits for the socket for a short time, and then ends.
            Server::Other => is_taken = true,
            Server::None => {}
        }
        if let Ok(Some(status)) = process.try_wait() {
            return Err(if is_taken {
                LaunchError::SocketInUse {
                    socket: socket.to_owned(),
                }
            } else {
                LaunchError::Ended { status }
            });
        }
        if started.elapsed() > READY_TIMEOUT {
            return Err(LaunchError::TimedOut);
        }
        thread::sleep(if is_taken { RELEASE_INTERVAL } else { INTERVAL });
    }
}

/// Returns which process serves at a socket. The new one has this launch ID.
fn server_at(socket: &Path, id: &str) -> Server {
    let client = Client::new(socket).with_timeout(ANSWER_TIMEOUT);
    match client.version() {
        Ok(version) if version.launch_id.as_deref() == Some(id) => Server::New,
        // A process that ends closes its connections.
        Err(Error::NotConnected { .. } | Error::Interrupted(_)) => Server::None,
        // The new process is idle and responds in time. On an overloaded host, it is asked again.
        Ok(_) | Err(_) => Server::Other,
    }
}

/// Ends a process that is not ready.
fn end(process: &mut Child) {
    if let Ok(None) = process.try_wait() {
        // A wrapper such as sudo passes this signal on to Kiln, which then removes its socket.
        let _ = kill_process(Pid::from_child(process), Signal::TERM);
    }
    let started = Instant::now();
    while let Ok(None) = process.try_wait()
        && started.elapsed() < END_TIMEOUT
    {
        thread::sleep(INTERVAL);
    }
    // The kill fails if the process has already ended.
    let _ = process.kill();
    let _ = process.wait();
}

/// Returns whether a process serves at a socket. A killed process leaves its socket file behind.
fn serves(socket: &Path) -> bool {
    match connect_now(socket) {
        Ok(_) => true,
        // Only a listening process has an accept queue, which is full.
        Err(error) => error.kind() == ErrorKind::WouldBlock,
    }
}

#[cfg(test)]
mod tests;
