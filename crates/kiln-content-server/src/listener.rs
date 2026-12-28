//! The socket that accepts the connections of VMs.

use std::fmt::Display;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::thread::{Builder, scope};
use std::time::Duration;

use kiln_message_socket::displayable;
use kiln_unix_socket::{ListenError, SocketPath, listen_for_packets};
use rustix::event::PollFlags;
use rustix::io::Errno;
use rustix::net::{SocketFlags, accept_with};

use crate::error::Panicked;
use crate::signal::wait;
use crate::{Cancellation, ServerError};

/// The delay before another attempt to accept a connection, if the host lacks resources for it.
const PAUSE: Duration = Duration::from_millis(100);

/// A socket at which Kiln finds a server. Its path is removed on drop.
#[derive(Debug)]
pub struct Listener {
    /// The path. It is dropped first, so that a new server never finds the path of a closed socket,
    /// which it would replace.
    _path: SocketPath,
    /// The non-blocking socket.
    socket: OwnedFd,
}

impl Listener {
    /// Creates a socket at a path. The abandoned socket of a killed process is replaced.
    ///
    /// Only the user of this process can connect. To serve VMs of another user, change the owner or
    /// the permissions of the file. A process that can replace the file controls the content of the
    /// VMs, so other users must not have write access to its directory.
    ///
    /// # Errors
    ///
    /// Fails if another process is listening on the socket, or a system call fails.
    pub fn new(path: impl AsRef<Path>) -> Result<Self, ListenError> {
        let (socket, path) = listen_for_packets(path.as_ref())?;
        Ok(Self {
            _path: path,
            socket,
        })
    }

    /// Waits for a connection. Returns `None` after the cancellation.
    fn accept(&self, stop: &Cancellation) -> io::Result<Option<OwnedFd>> {
        while !stop.is_cancelled() {
            let events = [
                (self.socket.as_fd(), PollFlags::IN),
                (stop.as_fd(), PollFlags::IN),
            ];
            wait(events, None)?;
            match accept_with(&self.socket, SocketFlags::CLOEXEC) {
                Ok(connection) => return Ok(Some(connection)),
                // The cancellation was the event, or the client has given up.
                Err(Errno::AGAIN | Errno::INTR | Errno::CONNABORTED) => {}
                Err(error @ (Errno::MFILE | Errno::NFILE | Errno::NOBUFS | Errno::NOMEM)) => {
                    log::error!("cannot accept the connection of a VM: {error}");
                    let _ = stop.wait(PAUSE);
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok(None)
    }

    /// Runs `serve` in a new thread for each connection, until the cancellation. Then removes the
    /// socket, and waits for all connections to end. Logs the errors of the connections as failures
    /// to do `task`.
    pub(crate) fn serve_all(
        self,
        stop: &Cancellation,
        task: &str,
        serve: impl Fn(OwnedFd, &Cancellation) -> Result<(), ServerError> + Sync,
    ) -> io::Result<()> {
        let connections = stop.child()?;
        let handle = |socket| {
            // The panic of a callback ends only the connection that it belongs to.
            let served = catch_unwind(AssertUnwindSafe(|| serve(socket, &connections)));
            match served {
                Ok(Ok(())) => {}
                Ok(Err(error)) => report(task, &error),
                Err(_) => report(task, &Panicked),
            }
        };
        scope(|scope| {
            let result = loop {
                let socket = match self.accept(stop) {
                    Ok(Some(socket)) => socket,
                    Ok(None) => break Ok(()),
                    Err(error) => break Err(error),
                };
                let thread = Builder::new().name("vm-connection".to_owned());
                if let Err(error) = thread.spawn_scoped(scope, || handle(socket)) {
                    // This closes the connection.
                    report(task, &error);
                }
            };
            connections.cancel();
            drop(self);
            result
        })
    }
}

/// Logs an error, which can contain text from a client.
fn report(task: &str, error: &impl Display) {
    log::error!("cannot {task}: {}", displayable(&error.to_string()));
}
