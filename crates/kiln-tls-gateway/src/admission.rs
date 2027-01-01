//! Which clients are connected to the VM, and which of them gives up its place for another one.
//!
//! The gateway does not know whether a client sends a short request, such as one to stop the VM, or
//! keeps its connection for hours, such as a console. It only knows how long the client has had its
//! place. Some places are therefore reserved for clients that have recently got theirs: if the
//! others occupy them too, one of the others is disconnected. The wait for a place thus ends after
//! [`Limits::short_time`] at the latest.

use std::time::{Duration, Instant};

use crate::connection::Connection;

/// The numbers of clients, and the times after which a client can lose its place.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    /// The maximum number of clients that are not connected to the VM yet. They complete the TLS
    /// handshake, or wait for a place.
    pub(crate) newcomers: usize,
    /// The maximum number of clients that are connected to the VM.
    pub(crate) places: usize,
    /// The number of places that clients can keep for longer than `short_time`.
    pub(crate) lasting: usize,
    /// The time during which no other client can take a place, unless its client reads nothing.
    pub(crate) short_time: Duration,
    /// The time after which another client can take the place of one that accepts no data.
    pub(crate) stall_time: Duration,
}

/// The limits of `kiln expose`.
///
/// A single `kiln forward` can have 256 connections, as many as the guest agent serves. The
/// reserved places are as many as the connections that the API server accepts.
pub(crate) const LIMITS: Limits = Limits {
    newcomers: 64,
    places: 320,
    lasting: 256,
    short_time: Duration::from_secs(10),
    stall_time: Duration::from_secs(10),
};

/// Where a client can be added.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Place {
    /// There is a free place.
    Free,
    /// The connection with this index must be closed first. It has no further use, or its client
    /// reads nothing.
    OfUnused(usize),
    /// The connection with this index must be closed first. It is one of too many lasting ones.
    OfLasting(usize),
}

/// The number of files that the process has open besides those of the clients. It includes a
/// reserve, for example for signals.
const OTHER_FILES: usize = 32;

impl Limits {
    /// Returns [`LIMITS`], or lower ones in the same proportions if the process can open only
    /// `open_files` files. Otherwise, the clients could exceed this number, and the gateway would
    /// have to disconnect all of them.
    pub(crate) fn for_open_files(open_files: Option<u64>) -> Self {
        // A client has an open file, and another one while it is connected to the VM.
        let needed = LIMITS.newcomers + 2 * LIMITS.places;
        let available = open_files.and_then(|count| usize::try_from(count).ok());
        let available = available.map_or(needed, |count| count.saturating_sub(OTHER_FILES));
        let scaled = |limit: usize| (limit * available.min(needed) / needed).max(1);
        Self {
            newcomers: scaled(LIMITS.newcomers),
            places: scaled(LIMITS.places),
            lasting: scaled(LIMITS.lasting),
            ..LIMITS
        }
    }

    /// Returns the place for a client that has just connected. It can replace only a client without
    /// a verified certificate, because its own is not verified yet.
    pub(crate) fn place_for_newcomer(&self, connections: &[Connection]) -> Option<Place> {
        let newcomers = connections.iter().filter(|client| !client.has_place());
        if newcomers.count() < self.newcomers {
            return Some(Place::Free);
        }
        // The list begins with the oldest client.
        let oldest = connections.iter().position(Connection::is_unverified);
        oldest.map(Place::OfUnused)
    }

    /// Returns the place for a client with a verified certificate, or `None` if it has to wait.
    pub(crate) fn place_for_verified(&self, connections: &[Connection]) -> Option<Place> {
        let clients = connections.iter().enumerate();
        let clients = clients.filter(|(_, client)| client.has_place());
        if clients.clone().count() < self.places {
            return Some(Place::Free);
        }
        let has_ended = |client: &Connection| client.deadline().is_some();
        let has_stalled = |client: &Connection| {
            let since = client.stalled_since();
            since.is_some_and(|since| since.elapsed() >= self.stall_time)
        };
        let mut unused = clients.clone().filter(|(_, client)| has_ended(client));
        let mut stalled = clients.clone().filter(|(_, client)| has_stalled(client));
        if let Some((index, _)) = unused.next().or_else(|| stalled.next()) {
            return Some(Place::OfUnused(index));
        }
        let is_lasting = |since: Instant| since.elapsed() >= self.short_time;
        let lasting = clients.filter(|(_, client)| client.place_since().is_some_and(is_lasting));
        if lasting.clone().count() <= self.lasting {
            return None;
        }
        let most_idle = lasting.min_by_key(|(_, client)| client.last_transfer());
        most_idle.map(|(index, _)| Place::OfLasting(index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clients_do_not_exceed_the_limit_of_open_files() {
        let limits = |open_files| {
            let limits = Limits::for_open_files(open_files);
            (limits.newcomers, limits.places, limits.lasting)
        };
        assert_eq!(limits(None), (64, 320, 256));
        assert_eq!(limits(Some(1024)), (64, 320, 256));
        // The default of macOS.
        assert_eq!(limits(Some(256)), (20, 101, 81));
        assert_eq!(limits(Some(0)), (1, 1, 1));
    }
}
