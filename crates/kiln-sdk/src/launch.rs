//! Start of a `kiln` process.

use std::io;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::thread;
use std::time::{Duration, Instant};

use thiserror::Error;

/// Time limit for a new process to become ready. This normally takes a few milliseconds, and longer
/// only on an overloaded host.
const READY_TIMEOUT: Duration = Duration::from_secs(10);

/// Interval between two readiness checks.
const INTERVAL: Duration = Duration::from_micros(500);

/// Error of the start of a `kiln` process.
#[derive(Debug, Error)]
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
    #[error("Kiln ended before it was ready: {status}")]
    Ended {
        /// The exit status.
        status: ExitStatus,
    },
    /// The process was not ready within the time limit, and was killed.
    #[error("Kiln was not ready after {} s", READY_TIMEOUT.as_secs())]
    TimedOut,
}

/// Starts Kiln, and returns once the process serves at the socket.
pub(crate) fn launch(command: &mut Command, socket: &Path) -> Result<Child, LaunchError> {
    // Without this check, an existing server would be mistaken for the new process.
    if serves(socket) {
        return Err(LaunchError::SocketInUse {
            socket: socket.to_owned(),
        });
    }
    command.arg("serve").arg("--socket").arg(socket);
    let process = command.spawn();
    let mut process = process.map_err(|source| LaunchError::NotStarted {
        program: command.get_program().into(),
        source,
    })?;
    let served = wait_until_it_serves(&mut process, socket);
    if served.is_err() {
        // The kill fails if the process has already ended.
        let _ = process.kill();
        let _ = process.wait();
    }
    served.map(|()| process)
}

/// Waits until a process serves at the socket.
fn wait_until_it_serves(process: &mut Child, socket: &Path) -> Result<(), LaunchError> {
    let started = Instant::now();
    while !serves(socket) {
        if let Ok(Some(status)) = process.try_wait() {
            return Err(LaunchError::Ended { status });
        }
        if started.elapsed() > READY_TIMEOUT {
            return Err(LaunchError::TimedOut);
        }
        thread::sleep(INTERVAL);
    }
    Ok(())
}

/// Returns whether a process serves at a socket. A killed process leaves its socket file behind.
fn serves(socket: &Path) -> bool {
    UnixStream::connect(socket).is_ok()
}
