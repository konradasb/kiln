//! API server, which handles all connections on the thread of the caller.

use std::io::{self, ErrorKind};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::time::Duration;

use kiln_unix_socket::{ListenError, SocketPath, listen};
use rustix::event::{PollFd, PollFlags};

use crate::connection::{Connection, Liveness};
use crate::routes;
use crate::upgraded_connection::Line;
use crate::{Version, VmService};

/// The maximum number of connections. Further clients wait until a connection ends.
const MAX_CONNECTIONS: usize = 64;

/// The time between two attempts at a postponed request. Only a slow or absent memory server delays
/// a pause, so this time is insignificant in comparison.
const REPETITION_INTERVAL: Duration = Duration::from_millis(5);

/// A server for the API on a Unix socket, which is removed on drop.
#[derive(Debug)]
pub struct Server {
    /// The listening socket.
    listener: UnixListener,
    /// The path of the socket file, if the server has to remove it.
    _path: Option<SocketPath>,
    /// The open connections.
    connections: Vec<Connection>,
    /// The version document of this process.
    version: Version,
}

impl Server {
    /// Creates the socket, which only the user of this process can connect to. A stale socket of a
    /// killed process is replaced. `version` is the document that clients receive about this
    /// process.
    ///
    /// # Errors
    ///
    /// Fails if another process is listening on the socket, or the socket cannot be created.
    pub fn bind(path: &Path, version: Version) -> Result<Self, ListenError> {
        let (listener, path) = listen(path)?;
        Ok(Self {
            listener,
            _path: Some(path),
            connections: Vec::new(),
            version,
        })
    }

    /// Serves on an existing listening socket, whose creator also removes it.
    ///
    /// # Errors
    ///
    /// Fails if the socket cannot be configured.
    pub fn with_listener(listener: UnixListener, version: Version) -> io::Result<Self> {
        // Most programming languages create blocking sockets.
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            _path: None,
            connections: Vec::new(),
            version,
        })
    }

    /// Returns the files to poll and their events. When one of them is ready, call
    /// [`Server::serve`].
    pub fn files(&self) -> impl Iterator<Item = PollFd<'_>> {
        let has_room = self.connections.len() < MAX_CONNECTIONS;
        let listener = has_room.then(|| PollFd::new(&self.listener, PollFlags::IN));
        let connections = self.connections.iter();
        let connections = connections.filter(|connection| !connection.is_postponed());
        let connections =
            connections.map(|connection| PollFd::new(&connection.stream, connection.awaited()));
        listener.into_iter().chain(connections)
    }

    /// Returns the time after which [`Self::serve`] must be called even if no file is ready. There
    /// is one while a request is postponed.
    #[must_use]
    pub fn time_to_repetition(&self) -> Option<Duration> {
        let is_postponed = self.connections.iter().any(Connection::is_postponed);
        is_postponed.then_some(REPETITION_INTERVAL)
    }

    /// Handles all pending requests without blocking. Also repeats those that were postponed until
    /// the guest is paused, whose connections are not among [`Self::files`].
    pub fn serve(&mut self, service: &mut dyn VmService) {
        let mut index = 0;
        while index < self.connections.len() {
            if self.advance(index, service) == Liveness::Open {
                index = index.saturating_add(1);
            } else {
                self.connections.remove(index);
            }
        }
        self.accept(service);
        // A snapshot may have completed during these requests.
        self.connections.retain_mut(|connection| {
            if !connection.awaits_snapshot() {
                return true;
            }
            if connection.answer_about_snapshot(service) == Liveness::Over {
                return false;
            }
            let answer = &mut |request: &_, line: Line<'_>| {
                routes::answer(service, &self.version, request, line)
            };
            connection.advance(answer) == Liveness::Open
        });
        // The requests may have caused events, so the events are sent last.
        self.connections
            .retain_mut(|connection| connection.send_events(service) == Liveness::Open);
    }

    /// Returns whether a response is outstanding.
    #[must_use]
    pub fn has_output(&self) -> bool {
        self.connections.iter().any(Connection::has_answer)
    }

    /// Makes as much progress as possible on the connection with this index.
    ///
    /// A client can cancel a snapshot by closing its connection, and send the next request on
    /// another one at once. The snapshot is therefore cancelled before each request.
    fn advance(&mut self, index: usize, service: &mut dyn VmService) -> Liveness {
        let (earlier, others) = self.connections.split_at_mut(index);
        let Some((connection, later)) = others.split_first_mut() else {
            return Liveness::Over;
        };
        connection.advance(&mut |request: &_, line: Line<'_>| {
            for other in earlier.iter_mut().chain(&mut *later) {
                other.cancel_abandoned_snapshot(service);
            }
            routes::answer(service, &self.version, request, line)
        })
    }

    /// Accepts new connections, up to the maximum number. The request of a client usually arrives
    /// with its connection, so it is answered before the next client is accepted.
    fn accept(&mut self, service: &mut dyn VmService) {
        while self.connections.len() < MAX_CONNECTIONS {
            let client = self.listener.accept();
            match client.and_then(|(stream, _)| Connection::new(stream)) {
                Ok(connection) => {
                    let index = self.connections.len();
                    self.connections.push(connection);
                    if self.advance(index, service) == Liveness::Over {
                        self.connections.pop();
                    }
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => return,
                Err(error) => {
                    // The process has probably reached its limit of open files. Disconnected
                    // clients can connect again.
                    log::warn!("cannot accept a connection: {error}");
                    // The guest is halted for a postponed request, and continues only after it.
                    self.connections.retain(Connection::is_postponed);
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
