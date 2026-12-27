//! Lazy loading of memory from a memory server.
//!
//! The server passes files, and names the position of each range in them. This module reads the
//! content from there (`docs/memory-server-protocol.md`). The server is an external program that
//! can have bugs, crash or stop responding. In every case, the guest reads either the content that
//! the server offered for an address, or is stopped before the access completes.
//!
//! All messages from the server are processed before the next piece is copied, and pieces with a
//! waiting thread are copied first. A server can therefore send any amount of data in advance, and
//! delays a waiting thread by at most one piece.

use std::cmp::min;
use std::collections::VecDeque;
use std::fs::File;
use std::io;
use std::ops::Range;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kiln_memory::{GuestMemory, MemoryError};
use kiln_memory_protocol::{
    Failure, KilnMessage, PAGE_SIZE, PIECE_SIZE, Part, ServerMessage, VERSION, WINDOW,
};
use kiln_message_socket::{MessageSocket, adopt, connect};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;

use crate::Progress;
use crate::pieces::{positions_of, ranges_of};
use destination::Destination;
pub use error::ServerError;
use missing_parts::MissingParts;

mod destination;
mod error;
mod hint;
mod missing_parts;

/// The maximum number of messages processed before other work, so that a server cannot occupy Kiln
/// with messages.
const MESSAGES_AT_ONCE: usize = 2 * WINDOW;

/// The time for the server to receive the final messages.
const FAREWELL: Duration = Duration::from_secs(1);

/// Guest memory with content from a memory server.
#[derive(Debug)]
pub struct ServedMemory {
    /// The guest memory.
    memory: GuestMemory,
    /// The method that writes the content to the guest memory.
    destination: Destination,
    /// The connection to the server.
    connection: MessageSocket<KilnMessage, ServerMessage>,
    /// The missing ranges.
    missing: MissingParts,
    /// The ranges with waiting threads, oldest first.
    wants: Vec<Want>,
    /// The offers of the server, oldest first.
    offers: VecDeque<Offer>,
    /// The time limit of the server for a range with a waiting thread.
    timeout: Duration,
}

/// A range with a waiting thread.
#[derive(Debug)]
struct Want {
    /// The positions of the range.
    positions: Range<u64>,
    /// The time of the access, or of the last progress.
    since: Instant,
}

/// An offer of the server.
#[derive(Debug)]
struct Offer {
    /// The ID of the offer.
    id: u64,
    /// The offered positions of the memory.
    positions: Range<u64>,
    /// The file with the content.
    file: File,
    /// The start position in the file.
    offset: u64,
}

/// The socket of a memory server.
#[derive(Debug)]
pub enum ServerSocket<'path> {
    /// The path of the socket at which the server listens.
    Path(&'path Path),
    /// An open connection to the server.
    Connection(OwnedFd),
}

impl ServedMemory {
    /// Connects to the server at `socket` if necessary, and waits until it has agreed to provide
    /// the memory of the snapshot with this ID. `timeout` applies to the agreement, and later to
    /// each range with a waiting thread.
    ///
    /// The memory must be all zeros and unused. The caller then loads it with
    /// [`Self::provide_all`], or with [`Self::withhold`] and [`Self::provide_until`].
    ///
    /// # Errors
    ///
    /// Fails if no server listens, if an open connection has the wrong type, or if the server does
    /// not agree.
    pub fn connect(
        memory: &GuestMemory,
        snapshot: &str,
        socket: ServerSocket<'_>,
        timeout: Duration,
    ) -> Result<Self, MemoryError> {
        let connection = match socket {
            ServerSocket::Path(path) => {
                connect(path, timeout).map_err(|source| ServerError::Connect {
                    path: path.to_owned(),
                    source,
                })?
            }
            ServerSocket::Connection(connection) => adopt(connection).map_err(ServerError::from)?,
        };
        Self::over(connection, memory, snapshot, timeout)
    }

    /// Does the same over an existing connection, which must be a non-blocking socket of the type
    /// `SOCK_SEQPACKET`.
    ///
    /// # Errors
    ///
    /// Fails if the server does not agree.
    fn over(
        connection: OwnedFd,
        memory: &GuestMemory,
        snapshot: &str,
        timeout: Duration,
    ) -> Result<Self, MemoryError> {
        let ranges = memory.regions();
        let size = ranges.fold(0_u64, |sum, (range, _)| {
            sum.saturating_add(range.size.as_u64())
        });
        let usable = ranges_of(memory);
        let usable = usable.iter().map(|range| positions_of(memory, *range));
        let mut served = Self {
            memory: memory.clone(),
            destination: Destination::Guest,
            connection: MessageSocket::new(connection),
            missing: MissingParts::of(size, usable),
            wants: Vec::new(),
            offers: VecDeque::new(),
            timeout,
        };
        let agreed = served.agree(snapshot);
        agreed.inspect_err(|error| served.report(error))?;
        Ok(served)
    }

    /// Withholds the missing memory, so that an access to it blocks.
    ///
    /// # Errors
    ///
    /// Fails if the host does not let this process withhold memory, which requires Linux 6.8. No
    /// memory is withheld in this case.
    pub fn withhold(&mut self) -> Result<(), MemoryError> {
        self.destination = Destination::withheld(&self.memory)?;
        self.memory
            .declare_missing(self.missing.size_within(&(0..u64::MAX)));
        Ok(())
    }

    /// Sends the working set of the guest to the server as complete pieces. The server can ignore
    /// it.
    pub fn expect(&mut self, positions: impl IntoIterator<Item = Range<u64>>) {
        for hint in hint::of(positions, self.missing.memory_size()) {
            self.connection.queue(hint);
        }
    }

    /// Loads all memory.
    ///
    /// # Errors
    ///
    /// Fails if the server does not provide the memory.
    pub fn provide_all(&mut self) -> Result<(), MemoryError> {
        let all: Vec<_> = self.missing.within(&(0..u64::MAX)).collect();
        for positions in all {
            self.want(positions);
        }
        self.provide_wanted(None)
            .map(drop)
            .inspect_err(|error| self.report(error))
    }

    /// Provides the memory from the server, with priority for ranges with waiting threads, until
    /// none is missing or `stop` is readable.
    ///
    /// # Errors
    ///
    /// Fails if the server fails. The memory then reports the loss
    /// ([`GuestMemory::check_content`]). Threads that access missing memory stay blocked until this
    /// value is dropped, and would then read zeros. The caller must therefore stop the guest first.
    pub fn provide_until(&mut self, stop: impl AsFd) -> Result<Progress, Arc<MemoryError>> {
        let result = self.provide_wanted(Some(stop.as_fd())).map_err(Arc::new);
        if let Err(cause) = &result {
            self.memory.declare_lost(Arc::clone(cause));
            self.report(cause);
        }
        result
    }

    /// Reports a failure to the server, if it is still connected.
    fn report(&mut self, error: &MemoryError) {
        self.connection.queue(KilnMessage::Failed(Failure {
            message: error.to_string(),
        }));
        // A failure to send this message has no remedy.
        let _ = self.connection.flush();
    }

    /// Negotiates the protocol version with the server.
    fn agree(&mut self, snapshot: &str) -> Result<(), MemoryError> {
        self.connection.queue(KilnMessage::Hello {
            versions: vec![VERSION],
            snapshot: snapshot.to_owned(),
            memory_bytes: self.missing.memory_size(),
            page_bytes: PAGE_SIZE,
            piece_bytes: PIECE_SIZE,
            window: WINDOW,
        });
        self.connection.flush().map_err(ServerError::from)?;
        let asked = Instant::now();
        loop {
            match self.connection.receive().map_err(ServerError::from)? {
                Some((ServerMessage::Welcome { version: VERSION }, _)) => return Ok(()),
                Some((ServerMessage::Failed(Failure { message }), _)) => {
                    return Err(ServerError::failed(&message).into());
                }
                Some(_) => {
                    let rule = "the selected version was not offered";
                    return Err(ServerError::Rule(rule).into());
                }
                None => {}
            }
            let rest = self.timeout.saturating_sub(asked.elapsed());
            if rest.is_zero() {
                return Err(self.silent().into());
            }
            self.wait(None, Some(rest))?;
        }
    }

    /// Provides memory until none is missing, or `stop` is readable.
    fn provide_wanted(&mut self, stop: Option<BorrowedFd<'_>>) -> Result<Progress, MemoryError> {
        loop {
            self.settle();
            if self.missing.is_empty() {
                self.memory.declare_whole();
                self.connection.queue(KilnMessage::Complete {});
                self.connection.flush_within(FAREWELL);
                return Ok(Progress::Complete);
            }
            self.connection.flush().map_err(ServerError::from)?;
            if self.wait(stop, self.patience())? {
                return Ok(Progress::Stopped);
            }
            while let Some(address) = self.destination.take_wanted() {
                // Only guest memory is withheld, so the address has a position.
                if let Some(position) = self.memory.position_in_whole_file(address) {
                    let page = page_of(position);
                    if self.missing.has_some_of(&page) {
                        self.want(page);
                    } else {
                        self.destination.provide_again(address)?;
                    }
                }
            }
            self.receive()?;
            self.check_patience()?;
            self.provide_piece()?;
        }
    }

    /// Records an access to a missing address, and requests the range from the server unless it is
    /// already offered.
    fn want(&mut self, positions: Range<u64>) {
        let is_known = |want: &Want| overlap(&want.positions, &positions).is_some();
        // The range may have arrived since the access, and several threads can wait for the same
        // one.
        if !self.missing.has_some_of(&positions) || self.wants.iter().any(is_known) {
            return;
        }
        let mut offers = self.offers.iter().map(|offer| &offer.positions);
        let is_offered =
            offers.any(|offer| offer.start <= positions.start && positions.end <= offer.end);
        if !is_offered {
            let part = Part::from(positions.clone());
            self.connection.queue(KilnMessage::Want(part));
        }
        self.wants.push(Want {
            positions,
            since: Instant::now(),
        });
    }

    /// Processes the messages of the server.
    fn receive(&mut self) -> Result<(), MemoryError> {
        for _ in 0..MESSAGES_AT_ONCE {
            let Some((message, file)) = self.connection.receive().map_err(ServerError::from)?
            else {
                break;
            };
            match (message, file) {
                (
                    ServerMessage::Provide {
                        id,
                        position,
                        size,
                        offset,
                    },
                    Some(file),
                ) => {
                    let positions = self.positions(Part { position, size })?;
                    self.take_offer(Offer {
                        id,
                        positions,
                        file,
                        offset,
                    })?;
                }
                (ServerMessage::Zeros(part), None) => {
                    let positions = self.positions(part)?;
                    for missing in self.missing.within(&positions).collect::<Vec<_>>() {
                        for range in self.memory.parts_of_whole_file(missing) {
                            self.destination.provide_zeros(range)?;
                        }
                    }
                    self.provided(&positions);
                }
                (ServerMessage::Failed(Failure { message }), _) => {
                    return Err(ServerError::failed(&message).into());
                }
                (ServerMessage::Welcome { .. }, _) => {
                    return Err(ServerError::Rule("unexpected second `welcome`").into());
                }
                (ServerMessage::Provide { .. }, None) => {
                    return Err(ServerError::Rule("`provide` without a file").into());
                }
                (ServerMessage::Zeros(_), Some(_)) => {
                    return Err(ServerError::Rule("`zeros` with a file").into());
                }
            }
        }
        Ok(())
    }

    /// Returns the positions of a range in a message.
    fn positions(&self, part: Part) -> Result<Range<u64>, ServerError> {
        let positions = part.positions(self.missing.memory_size());
        positions.ok_or(ServerError::Rule(
            "a range is outside the memory or not aligned to pages",
        ))
    }

    /// Records an offer of the server.
    fn take_offer(&mut self, offer: Offer) -> Result<(), ServerError> {
        // The window counts an offer until the server is told that it was taken.
        let messages = self.connection.unsent();
        let unsent = messages.filter(|message| matches!(message, KilnMessage::Taken { .. }));
        if self.offers.len().saturating_add(unsent.count()) >= WINDOW {
            return Err(ServerError::Rule("more offers than the window allows"));
        }
        if self.offers.iter().any(|other| other.id == offer.id) {
            return Err(ServerError::Rule("duplicate `id` of an offer"));
        }
        self.renew_patience(&offer.positions);
        self.offers.push_back(offer);
        Ok(())
    }

    /// Provides the piece with the highest priority from the offers, if there are any.
    fn provide_piece(&mut self) -> Result<(), MemoryError> {
        let Some((offer, position)) = self.next_piece() else {
            return Ok(());
        };
        let start = position.saturating_sub(position % PIECE_SIZE);
        let piece = start..start.saturating_add(PIECE_SIZE);
        let Some(piece) = overlap(&piece, &offer.positions) else {
            return Ok(());
        };
        for missing in self.missing.within(&piece) {
            let within = missing.start.saturating_sub(offer.positions.start);
            // The position exceeds the maximum file size, so the read would fail.
            let mut from = offer.offset.saturating_add(within);
            for range in self.memory.parts_of_whole_file(missing) {
                self.destination
                    .provide(&self.memory, range, &offer.file, from)?;
                from = from.saturating_add(range.size.as_u64());
            }
        }
        self.provided(&piece);
        Ok(())
    }

    /// Returns the next offer to use, and a missing position in it.
    fn next_piece(&self) -> Option<(&Offer, u64)> {
        let missing_in = |offer: &Offer, positions: &Range<u64>| {
            let both = overlap(&offer.positions, positions)?;
            let missing = self.missing.within(&both).next()?;
            Some(missing.start)
        };
        let wanted = self.wants.iter().find_map(|want| {
            let mut offers = self.offers.iter();
            offers.find_map(|offer| Some((offer, missing_in(offer, &want.positions)?)))
        });
        let mut offers = self.offers.iter();
        wanted.or_else(|| {
            offers.find_map(|offer| Some((offer, missing_in(offer, &offer.positions)?)))
        })
    }

    /// Records that a range is no longer missing.
    fn provided(&mut self, positions: &Range<u64>) {
        let provided = self.missing.size_within(positions);
        self.missing.remove(positions);
        self.memory.declare_provided(provided);
        self.renew_patience(positions);
    }

    /// Removes completed requests and offers, and tells the server which offers were taken.
    fn settle(&mut self) {
        let Self {
            missing,
            wants,
            offers,
            connection,
            ..
        } = self;
        wants.retain(|want| missing.has_some_of(&want.positions));
        offers.retain(|offer| {
            let is_needed = missing.has_some_of(&offer.positions);
            if !is_needed {
                connection.queue(KilnMessage::Taken { id: offer.id });
            }
            is_needed
        });
    }

    /// Restarts the time limit of the ranges for which the server has provided a part.
    fn renew_patience(&mut self, positions: &Range<u64>) {
        let now = Instant::now();
        for want in &mut self.wants {
            if overlap(&want.positions, positions).is_some() {
                want.since = now;
            }
        }
    }

    /// Returns the maximum time to wait for an event, or `None` if no thread waits for memory.
    fn patience(&self) -> Option<Duration> {
        if !self.offers.is_empty() {
            return Some(Duration::ZERO);
        }
        let oldest = self.wants.iter().map(|want| want.since.elapsed()).max();
        oldest.map(|elapsed| self.timeout.saturating_sub(elapsed))
    }

    /// Fails if the server has exceeded the time limit.
    fn check_patience(&self) -> Result<(), ServerError> {
        let is_late = |want: &Want| {
            let mut offers = self.offers.iter();
            want.since.elapsed() >= self.timeout
                && !offers.any(|offer| overlap(&offer.positions, &want.positions).is_some())
        };
        if self.wants.iter().any(is_late) {
            return Err(self.silent());
        }
        Ok(())
    }

    /// Returns the error for a server that does not respond.
    fn silent(&self) -> ServerError {
        ServerError::Silent {
            timeout: self.timeout,
        }
    }

    /// Waits for an event, `stop`, or the end of the timeout. Returns whether `stop` is readable.
    fn wait(
        &self,
        stop: Option<BorrowedFd<'_>>,
        timeout: Option<Duration>,
    ) -> Result<bool, MemoryError> {
        let mut files = vec![PollFd::new(&self.connection, self.connection.awaited())];
        files.extend(
            self.destination
                .as_file()
                .map(|file| PollFd::from_borrowed_fd(file, PollFlags::IN)),
        );
        files.extend(stop.map(|stop| PollFd::from_borrowed_fd(stop, PollFlags::IN)));
        // A timeout that exceeds the maximum of Linux is treated as none.
        let timeout = timeout.and_then(|timeout| Timespec::try_from(timeout).ok());
        match poll(&mut files, timeout.as_ref()) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(error) => return Err(ServerError::Connection(io::Error::from(error)).into()),
        }
        let last = files.last().filter(|_| stop.is_some());
        Ok(last.is_some_and(|stop| !stop.revents().is_empty()))
    }
}

/// Returns the positions of the page that contains this position.
fn page_of(position: u64) -> Range<u64> {
    let start = position.saturating_sub(position % PAGE_SIZE);
    start..start.saturating_add(PAGE_SIZE)
}

/// Returns the intersection of two ranges, unless it is empty.
fn overlap(one: &Range<u64>, other: &Range<u64>) -> Option<Range<u64>> {
    let both = one.start.max(other.start)..min(one.end, other.end);
    (!both.is_empty()).then_some(both)
}

#[cfg(test)]
mod tests;
