//! Lazy loading of memory from a memory server.
//!
//! The server passes files, and names the position of each range in them. This module reads the
//! content from there (`docs/memory-server-protocol.md`). The server is an external program that
//! can have bugs, crash or stop responding. In every case, the guest reads either the content that
//! the server offered for an address, or is stopped before the access completes.
//!
//! After a crash, another server can continue ([`Link`]). The accesses of the guest wait, and are
//! requested again. The unread offers are dropped, because the next server does not know that their
//! files are in use.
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
    Failure, KilnMessage, PAGE_SIZE, PIECE_SIZE, Part, ServerMessage, WINDOW,
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;

use crate::Progress;
use crate::pieces::{positions_of, ranges_of};
use destination::Destination;
pub use error::ServerError;
use link::Link;
use missing_parts::MissingParts;

mod destination;
mod error;
mod hint;
mod link;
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
    link: Link,
    /// The missing ranges.
    missing: MissingParts,
    /// The ranges with waiting threads, oldest first.
    wants: Vec<Want>,
    /// The offers of the server, oldest first.
    offers: VecDeque<Offer>,
    /// The working set of the guest, for the next server.
    expected: Vec<Range<u64>>,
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
    /// The time of its arrival.
    arrived: Instant,
}

/// The socket of a memory server.
#[derive(Debug)]
pub enum ServerSocket<'path> {
    /// The path of the socket at which the server listens. After a restart, the next server must
    /// listen there too.
    Path(&'path Path),
    /// An open connection to the server, which another server cannot continue.
    Connection(OwnedFd),
}

/// A message of the server, with its file.
type Received = (ServerMessage, Option<File>);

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
        let ranges = memory.regions();
        let size = ranges.fold(0_u64, |sum, (range, _)| {
            sum.saturating_add(range.size.as_u64())
        });
        let usable = ranges_of(memory);
        let usable = usable.iter().map(|range| positions_of(memory, *range));
        Ok(Self {
            memory: memory.clone(),
            destination: Destination::Guest,
            link: Link::establish(socket, snapshot, size, timeout)?,
            missing: MissingParts::of(size, usable),
            wants: Vec::new(),
            offers: VecDeque::new(),
            expected: Vec::new(),
            timeout,
        })
    }

    /// Returns whether this process connects to the path of the socket again if the server closes
    /// the connection. The thread that provides the memory needs a permission for this.
    #[must_use]
    pub fn can_reconnect(&self) -> bool {
        self.link.can_reconnect()
    }

    /// Returns the time limit of the server for a range with a waiting thread.
    #[must_use]
    pub fn timeout(&self) -> Duration {
        self.timeout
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
        self.expected = positions.into_iter().collect();
        self.send_expected();
    }

    /// Sends the missing part of the working set to the server.
    fn send_expected(&mut self) {
        let missing = self.expected.iter().cloned();
        let missing = missing.filter(|positions| self.missing.has_some_of(positions));
        for hint in hint::of(missing, self.missing.memory_size()) {
            self.link.queue(hint);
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
        self.link.report(&error.to_string());
    }

    /// Provides memory until none is missing, or `stop` is readable.
    fn provide_wanted(&mut self, stop: Option<BorrowedFd<'_>>) -> Result<Progress, MemoryError> {
        loop {
            self.settle();
            if self.missing.is_empty() {
                self.memory.declare_whole();
                self.link.queue(KilnMessage::Complete {});
                self.link.flush_within(FAREWELL);
                return Ok(Progress::Complete);
            }
            self.link.flush()?;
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
            if self.link.reconnect()? {
                self.brief_server();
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
            self.link.queue(KilnMessage::Want(part));
        }
        self.wants.push(Want {
            positions,
            since: Instant::now(),
        });
    }

    /// Tells a server that continues the work of another one what the guest has, and what it needs.
    fn brief_server(&mut self) {
        // The ranges that follow can include present memory, which the server then does not fetch.
        for message in hint::of_present(self.missing.present_pieces()) {
            self.link.queue(message);
        }
        for want in &self.wants {
            let mut missing = self.missing.within(&want.positions);
            if let Some(first) = missing.next() {
                let last = missing.last().map_or(first.end, |last| last.end);
                let part = Part::from(first.start..last);
                self.link.queue(KilnMessage::Want(part));
            }
        }
        self.send_expected();
    }

    /// Processes the messages of the server.
    fn receive(&mut self) -> Result<(), MemoryError> {
        for _ in 0..MESSAGES_AT_ONCE {
            let (message, file) = match self.link.receive() {
                Ok(Some(received)) => received,
                Ok(None) => break,
                Err(ServerError::Closed) => {
                    self.link.lose()?;
                    self.drop_offers();
                    break;
                }
                Err(error) => return Err(error.into()),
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
                        arrived: Instant::now(),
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
        let messages = self.link.unsent();
        let unsent = messages.filter(|message| matches!(message, KilnMessage::Taken { .. }));
        if self.offers.len().saturating_add(unsent.count()) >= WINDOW {
            return Err(ServerError::Rule("more offers than the window allows"));
        }
        if self.offers.iter().any(|other| other.id == offer.id) {
            return Err(ServerError::Rule("duplicate `id` of an offer"));
        }
        // The time limit restarts only when the content is provided. A server could otherwise crash
        // after each offer, and the thread would wait forever.
        self.offers.push_back(offer);
        Ok(())
    }

    /// Drops the offers of a lost server. The time for which an offer has waited for this process
    /// does not count towards the time limit of the next server.
    fn drop_offers(&mut self) {
        let now = Instant::now();
        for want in &mut self.wants {
            let mut offers = self.offers.iter();
            let first = offers.find(|offer| overlap(&offer.positions, &want.positions).is_some());
            if let Some(offer) = first {
                let waited = now.duration_since(offer.arrived.max(want.since));
                want.since = want.since.checked_add(waited).unwrap_or(now);
            }
        }
        self.offers.clear();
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
            link,
            ..
        } = self;
        wants.retain(|want| missing.has_some_of(&want.positions));
        offers.retain(|offer| {
            let is_needed = missing.has_some_of(&offer.positions);
            if !is_needed {
                link.queue(KilnMessage::Taken { id: offer.id });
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

    /// Returns the maximum time to wait for an event, or `None` if there is no limit.
    fn patience(&self) -> Option<Duration> {
        if !self.offers.is_empty() {
            return Some(Duration::ZERO);
        }
        let oldest = self.wants.iter().map(|want| want.since.elapsed()).max();
        let patience = oldest.map(|elapsed| self.timeout.saturating_sub(elapsed));
        [patience, self.link.time_to_next_step()]
            .into_iter()
            .flatten()
            .min()
    }

    /// Fails if the server has exceeded the time limit.
    fn check_patience(&self) -> Result<(), ServerError> {
        let is_late = |want: &Want| {
            let mut offers = self.offers.iter();
            want.since.elapsed() >= self.timeout
                && !offers.any(|offer| overlap(&offer.positions, &want.positions).is_some())
        };
        if self.wants.iter().any(is_late) {
            return Err(self.link.late());
        }
        Ok(())
    }

    /// Waits for an event, `stop`, or the end of the timeout. Returns whether `stop` is readable.
    fn wait(
        &self,
        stop: Option<BorrowedFd<'_>>,
        timeout: Option<Duration>,
    ) -> Result<bool, MemoryError> {
        let mut files: Vec<_> = self.link.awaited().into_iter().collect();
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
#[cfg(target_os = "linux")]
mod tests;
