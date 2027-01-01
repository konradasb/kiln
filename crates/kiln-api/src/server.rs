//! API server, which handles all connections on the thread of the caller.

use std::io::{self, ErrorKind};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_unix_socket::{ListenError, SocketPath, listen};
use rustix::event::{PollFd, PollFlags};

use crate::connection::{Connection, Liveness};
use crate::routes;
use crate::upgraded_connection::Line;
use crate::{Problem, Version, VmService};

/// The maximum number of connections. Further clients wait until a connection ends.
const MAX_CONNECTIONS: usize = 64;

/// The maximum number of event streams, which can exist as long as the VM.
pub(crate) const MAX_FOLLOWERS: usize = 40;

/// The maximum number of postponed requests. Together with the event streams, they leave some
/// connections for requests that are answered at once, such as one to stop the VM.
pub(crate) const MAX_POSTPONED: usize = 16;

/// The number of connections from which on the server does not wait longer than [`PATIENCE`] for a
/// client. It is smaller than the number of clients of `kiln expose`, so that idle clients cannot
/// occupy all places there either.
const MAX_UNLIMITED: usize = 40;

/// The time that a client has to send a request or to receive a response while there are many
/// connections.
const PATIENCE: Duration = Duration::from_secs(2);

/// The time after which the server begins with no other connection before the caller has processed
/// the events of the VM. It applies to the existing and to the new connections separately.
const TURN_TIME: Duration = Duration::from_millis(10);

/// The time between two attempts at a postponed request, and between two checks of a half-closed
/// connection. Only a slow or absent memory server delays a pause, so this time is insignificant in
/// comparison.
const REPETITION_INTERVAL: Duration = Duration::from_millis(5);

/// The delay before another attempt to accept clients, if the host lacks resources for a
/// connection. The listening socket remains ready in the meantime.
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);

/// A server for the API on a Unix socket, which is removed on drop.
#[derive(Debug)]
pub struct Server {
    /// The listening socket.
    listener: UnixListener,
    /// The path of the socket file, if the server has to remove it.
    _path: Option<SocketPath>,
    /// The open connections.
    connections: Vec<Connection>,
    /// The time of the next attempt to accept clients, if the last one has failed.
    next_attempt: Option<Instant>,
    /// The time that a client has while there are many connections.
    patience: Duration,
    /// The time for the existing connections, and for the new ones, in each call of
    /// [`Self::serve`].
    turn_time: Duration,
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
            next_attempt: None,
            patience: PATIENCE,
            turn_time: TURN_TIME,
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
            next_attempt: None,
            patience: PATIENCE,
            turn_time: TURN_TIME,
            version,
        })
    }

    /// Returns the files to poll and their events. When one of them is ready, call
    /// [`Server::serve`].
    pub fn files(&self) -> impl Iterator<Item = PollFd<'_>> {
        let can_accept =
            self.connections.len() < MAX_CONNECTIONS && self.time_to_next_attempt().is_none();
        let listener = can_accept.then(|| PollFd::new(&self.listener, PollFlags::IN));
        let connections = self.connections.iter();
        let connections = connections.filter(|connection| !needs_repetition(connection));
        let connections =
            connections.map(|connection| PollFd::new(&connection.stream, connection.awaited()));
        listener.into_iter().chain(connections)
    }

    /// Returns the time after which [`Self::serve`] must be called even if no file is ready. There
    /// is one in these cases:
    ///
    /// - a request is postponed, or has arrived behind other requests of its client;
    /// - a connection that the client has closed or half closed waits for a snapshot;
    /// - a client has a time limit, because there are many connections or its request was refused;
    /// - the last attempt to accept a client has failed.
    #[must_use]
    pub fn time_to_repetition(&self) -> Option<Duration> {
        let mut connections = self.connections.iter();
        if connections.any(Connection::has_more_requests) {
            return Some(Duration::ZERO);
        }
        let needs_repetition = self.connections.iter().any(needs_repetition);
        let repetition = needs_repetition.then_some(REPETITION_INTERVAL);
        let refused = self.connections.iter().filter_map(Connection::deadline);
        let slowest = self.slowest_client().map(|(_, deadline)| deadline);
        let deadline = refused.chain(slowest).min();
        let deadline = deadline.map(|time| time.saturating_duration_since(Instant::now()));
        let times = [repetition, deadline, self.time_to_next_attempt()];
        times.into_iter().flatten().min()
    }

    /// Returns the index of the connection that has waited the longest for its client, and the end
    /// of its time. Returns `None` while there are few connections, which have no time limit.
    fn slowest_client(&self) -> Option<(usize, Instant)> {
        if self.connections.len() <= MAX_UNLIMITED {
            return None;
        }
        let connections = self.connections.iter().enumerate();
        let waiting = connections
            .filter_map(|(index, connection)| Some((index, connection.waiting_since()?)));
        let (index, since) = waiting.min_by_key(|(_, since)| *since)?;
        Some((index, since.checked_add(self.patience)?))
    }

    /// Returns the time during which the server accepts no clients, if the last attempt has failed.
    fn time_to_next_attempt(&self) -> Option<Duration> {
        let time_left = self.next_attempt?.checked_duration_since(Instant::now());
        time_left.filter(|time_left| !time_left.is_zero())
    }

    /// Handles the pending requests without blocking. Also repeats those that were postponed until
    /// the guest is paused, and checks the closed and half-closed connections. [`Self::files`]
    /// contains none of them.
    ///
    /// Returns after a limited time even if the clients always send more, because the caller also
    /// has to serve the VM. The next call then continues with the other clients.
    pub fn serve(&mut self, service: &mut dyn VmService) {
        let begin = Instant::now();
        let mut index = 0;
        while index < self.connections.len() {
            if index > 0 && begin.elapsed() >= self.turn_time {
                self.connections.rotate_left(index);
                break;
            }
            if self.advance(index, service) == Liveness::Open {
                index = index.saturating_add(1);
            } else {
                self.connections.remove(index);
            }
        }
        self.dismiss_slow_clients(service);
        self.accept(service);
        // A snapshot may have completed during these requests.
        let mut index = 0;
        while let Some(connection) = self.connections.get_mut(index) {
            let is_open = !connection.awaits_snapshot()
                || connection.answer_about_snapshot(service) == Liveness::Open
                    && self.advance(index, service) == Liveness::Open;
            if is_open {
                index = index.saturating_add(1);
            } else {
                self.connections.remove(index);
            }
        }
        // The requests may have caused events, so the events are sent last.
        self.connections
            .retain_mut(|connection| connection.send_events(service) == Liveness::Open);
    }

    /// Closes the connections whose clients have exceeded their time, until few connections are
    /// left. The others have no time limit.
    fn dismiss_slow_clients(&mut self, service: &mut dyn VmService) {
        let now = Instant::now();
        while let Some((index, deadline)) = self.slowest_client()
            && deadline <= now
        {
            // The turn may have ended before the server has looked at the connection.
            let liveness = self.advance(index, service);
            let connection = self.connections.get(index);
            let waiting_since = connection.and_then(Connection::waiting_since);
            if liveness == Liveness::Open && waiting_since.is_none_or(|since| since >= now) {
                continue;
            }
            let connection = self.connections.remove(index);
            let detail = format!(
                "the client did not complete its request in time, and the process of the VM has \
                 more than {MAX_UNLIMITED} connections"
            );
            connection.dismiss(&Problem::new(ErrorCode::HostExhausted, detail));
        }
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
            let mut occupancy = Occupancy::default();
            for other in earlier.iter_mut().chain(&mut *later) {
                other.cancel_abandoned_snapshot(service);
                occupancy.add(other);
            }
            routes::answer(service, &self.version, request, line, occupancy)
        })
    }

    /// Accepts new connections, up to the maximum number. The request of a client usually arrives
    /// with its connection, so it is answered before the next client is accepted.
    fn accept(&mut self, service: &mut dyn VmService) {
        if self.time_to_next_attempt().is_some() {
            return;
        }
        let begin = Instant::now();
        while self.connections.len() < MAX_CONNECTIONS {
            let client = self.listener.accept();
            match client.and_then(|(stream, _)| Connection::new(stream)) {
                Ok(connection) => {
                    self.next_attempt = None;
                    let index = self.connections.len();
                    self.connections.push(connection);
                    if self.advance(index, service) == Liveness::Over {
                        self.connections.pop();
                    }
                    // Clients that connect again and again must not keep the thread in this loop.
                    if begin.elapsed() >= self.turn_time {
                        return;
                    }
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    self.next_attempt = None;
                    return;
                }
                Err(error) => {
                    // Only the first failure of a series is logged.
                    if self.next_attempt.is_none() {
                        log::warn!("cannot accept a connection: {error}");
                    }
                    self.next_attempt = Instant::now().checked_add(ACCEPT_PAUSE);
                    self.disconnect_clients(service);
                    return;
                }
            }
        }
    }

    /// Closes the connections, because the process has probably reached its limit of open files.
    /// The clients can connect again.
    fn disconnect_clients(&mut self, service: &mut dyn VmService) {
        self.connections.retain_mut(|connection| {
            // The guest is halted for a postponed request, and continues only after it. The outcome
            // of a handover must be taken, and a migration cannot be cancelled then.
            if connection.is_postponed() || connection.awaits_released_vm(service) {
                return true;
            }
            // No other connection can take the result, which would prevent the next snapshot.
            connection.cancel_snapshot(service);
            false
        });
    }
}

/// The requests of other clients that occupy their connections for a long time.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Occupancy {
    /// The number of event streams whose clients accept the events.
    pub(crate) followers: usize,
    /// The number of postponed requests.
    pub(crate) postponed: usize,
}

impl Occupancy {
    /// Counts a connection.
    fn add(&mut self, connection: &Connection) {
        let count = |is_counted| usize::from(is_counted);
        let followers = count(connection.is_following());
        self.followers = self.followers.saturating_add(followers);
        let postponed = count(connection.is_postponed());
        self.postponed = self.postponed.saturating_add(postponed);
    }
}

/// Returns whether a connection must be checked repeatedly, because no event reports its progress.
fn needs_repetition(connection: &Connection) -> bool {
    connection.is_postponed() || connection.is_half_closed() || connection.is_cancelled_too_late()
}

#[cfg(test)]
mod tests;
