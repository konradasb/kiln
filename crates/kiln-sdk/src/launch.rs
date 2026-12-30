//! Start of a `kiln` process.

use std::ffi::OsString;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::thread;
use std::time::{Duration, Instant};

use kiln_unix_socket::connect_now;
use thiserror::Error;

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
    wait_until_it_is_free(socket)?;
    // A path that begins with a hyphen would be an option if it were an argument of its own.
    let mut option = OsString::from("--socket=");
    option.push(socket);
    command.arg("serve").arg(option);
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
    match connect_now(socket) {
        Ok(_) => true,
        // Only a listening process has an accept queue, which is full.
        Err(error) => error.kind() == ErrorKind::WouldBlock,
    }
}

#[cfg(test)]
mod tests {
    use std::iter;
    use std::os::unix::net::UnixListener;
    use std::{env, fs, process};

    use super::*;

    #[test]
    fn a_busy_process_uses_its_socket() {
        let socket = env::temp_dir().join(format!("kiln-sdk-launch-{}", process::id()));
        let listener = UnixListener::bind(&socket).unwrap();
        rustix::net::listen(&listener, 0).unwrap();
        let _waiting: Vec<_> = iter::from_fn(|| connect_now(&socket).ok()).collect();
        let error = launch(&mut Command::new("/nothing"), &socket).unwrap_err();
        assert!(matches!(error, LaunchError::SocketInUse { .. }), "{error}");
        fs::remove_file(socket).unwrap();
    }

    #[test]
    fn a_socket_that_is_released_soon_can_be_used() {
        let socket = env::temp_dir().join(format!("kiln-sdk-released-{}", process::id()));
        let listener = UnixListener::bind(&socket).unwrap();
        let end = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            drop(listener);
        });
        let error = launch(&mut Command::new("/nothing"), &socket).unwrap_err();
        assert!(matches!(error, LaunchError::NotStarted { .. }), "{error}");
        end.join().unwrap();
        fs::remove_file(socket).unwrap();
    }

    #[test]
    fn a_socket_can_begin_with_a_hyphen() {
        let mut command = Command::new("/nothing");
        let error = launch(&mut command, Path::new("-web.sock")).unwrap_err();
        assert!(matches!(error, LaunchError::NotStarted { .. }), "{error}");
        assert!(command.get_args().eq(["serve", "--socket=-web.sock"]));
    }
}
