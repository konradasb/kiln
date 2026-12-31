//! The order in which offered content is provided, and the time limit of the server.
//!
//! A range with a waiting thread precedes all others. The server exceeds its time limit if it
//! offers nothing for such a range in time. After an offer, any delay is that of this process.

use std::collections::VecDeque;
use std::fs::File;
use std::ops::Range;
use std::time::{Duration, Instant};

use kiln_memory_protocol::{PIECE_SIZE, WINDOW};

use super::ServerError;
use super::missing_parts::{MissingParts, overlap};

/// The ranges with waiting threads, and the offers of the server.
#[derive(Debug)]
pub(super) struct Schedule {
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
pub(super) struct Offer {
    /// The ID of the offer.
    pub(super) id: u64,
    /// The offered positions of the memory.
    pub(super) positions: Range<u64>,
    /// The file with the content.
    pub(super) file: File,
    /// The start position in the file.
    pub(super) offset: u64,
    /// The time of its arrival.
    pub(super) arrived: Instant,
}

impl Schedule {
    /// Returns an empty schedule with this time limit for a range with a waiting thread.
    pub(super) fn new(timeout: Duration) -> Self {
        Self {
            wants: Vec::new(),
            offers: VecDeque::new(),
            timeout,
        }
    }

    /// Returns the time limit of the server for a range with a waiting thread.
    pub(super) fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Returns whether a thread already waits for a part of this range.
    pub(super) fn has_want_for(&self, positions: &Range<u64>) -> bool {
        let is_known = |want: &Want| overlap(&want.positions, positions).is_some();
        self.wants.iter().any(is_known)
    }

    /// Records a range with a waiting thread.
    pub(super) fn add_want(&mut self, positions: Range<u64>) {
        self.wants.push(Want {
            positions,
            since: Instant::now(),
        });
    }

    /// Returns the ranges with waiting threads, oldest first.
    pub(super) fn wanted(&self) -> impl Iterator<Item = &Range<u64>> {
        self.wants.iter().map(|want| &want.positions)
    }

    /// Returns whether one offer contains all of this range.
    pub(super) fn is_offered(&self, positions: &Range<u64>) -> bool {
        let mut offers = self.offers.iter().map(|offer| &offer.positions);
        offers.any(|offer| offer.start <= positions.start && positions.end <= offer.end)
    }

    /// Returns whether there is an offer.
    pub(super) fn has_offers(&self) -> bool {
        !self.offers.is_empty()
    }

    /// Records an offer. The window also counts the completed offers of which the server has not
    /// been told, whose number is `untold`.
    ///
    /// # Errors
    ///
    /// Fails if the server exceeds the window, or if it uses an ID twice.
    pub(super) fn add_offer(&mut self, offer: Offer, untold: usize) -> Result<(), ServerError> {
        if self.offers.len().saturating_add(untold) >= WINDOW {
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
    pub(super) fn drop_offers(&mut self) {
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

    /// Returns the piece with the highest priority, and the offer that contains it. A part of the
    /// piece may already be present.
    pub(super) fn next_piece(&self, missing: &MissingParts) -> Option<(&Offer, Range<u64>)> {
        let missing_in = |offer: &Offer, positions: &Range<u64>| {
            let both = overlap(&offer.positions, positions)?;
            let missing = missing.within(&both).next()?;
            Some(missing.start)
        };
        let wanted = self.wants.iter().find_map(|want| {
            let mut offers = self.offers.iter();
            offers.find_map(|offer| Some((offer, missing_in(offer, &want.positions)?)))
        });
        let mut offers = self.offers.iter();
        let (offer, position) = wanted.or_else(|| {
            offers.find_map(|offer| Some((offer, missing_in(offer, &offer.positions)?)))
        })?;
        let start = position.saturating_sub(position % PIECE_SIZE);
        let piece = start..start.saturating_add(PIECE_SIZE);
        Some((offer, overlap(&piece, &offer.positions)?))
    }

    /// Removes the ranges and the offers without a missing part. Returns the IDs of these offers.
    pub(super) fn remove_complete(&mut self, missing: &MissingParts) -> Vec<u64> {
        self.wants
            .retain(|want| missing.has_some_of(&want.positions));
        let mut complete = Vec::new();
        self.offers.retain(|offer| {
            let is_needed = missing.has_some_of(&offer.positions);
            if !is_needed {
                complete.push(offer.id);
            }
            is_needed
        });
        complete
    }

    /// Restarts the time limit of the ranges for which the server has provided a part.
    pub(super) fn renew_patience(&mut self, positions: &Range<u64>) {
        let now = Instant::now();
        for want in &mut self.wants {
            if overlap(&want.positions, positions).is_some() {
                want.since = now;
            }
        }
    }

    /// Returns the time until the first range exceeds the time limit, or `None` if no thread waits.
    pub(super) fn patience(&self) -> Option<Duration> {
        let oldest = self.wants.iter().map(|want| want.since.elapsed()).max();
        oldest.map(|elapsed| self.timeout.saturating_sub(elapsed))
    }

    /// Returns whether the server has exceeded the time limit.
    pub(super) fn is_late(&self) -> bool {
        self.wants.iter().any(|want| {
            let mut offers = self.offers.iter();
            want.since.elapsed() >= self.timeout
                && !offers.any(|offer| overlap(&offer.positions, &want.positions).is_some())
        })
    }
}

#[cfg(test)]
mod tests {
    use std::iter::once;

    use super::*;

    /// The size of the memory in these tests.
    const SIZE: u64 = 4 * PIECE_SIZE;

    /// Returns an offer of these positions. No test reads its file.
    fn offer(id: u64, positions: Range<u64>) -> Offer {
        Offer {
            id,
            positions,
            file: File::open("/dev/null").unwrap(),
            offset: 0,
            arrived: Instant::now(),
        }
    }

    /// Returns a schedule with these offers and a time limit that no test reaches.
    fn schedule(offers: impl IntoIterator<Item = Offer>) -> Schedule {
        let mut schedule = Schedule::new(Duration::from_secs(3600));
        for offer in offers {
            schedule.add_offer(offer, 0).unwrap();
        }
        schedule
    }

    /// Returns the ID of the next offer, and the piece.
    fn next(schedule: &Schedule, missing: &MissingParts) -> Option<(u64, Range<u64>)> {
        let (offer, piece) = schedule.next_piece(missing)?;
        Some((offer.id, piece))
    }

    #[test]
    fn a_piece_with_a_waiting_thread_is_first() {
        let mut missing = MissingParts::of(SIZE, once(0..SIZE));
        let second = 2 * PIECE_SIZE + 4096..SIZE;
        let mut schedule = schedule([offer(1, 0..2 * PIECE_SIZE), offer(2, second.clone())]);
        assert_eq!(next(&schedule, &missing), Some((1, 0..PIECE_SIZE)));
        schedule.add_want(second.start..second.start + 4096);
        // The piece ends with the offer, or starts with it.
        let wanted = second.start..3 * PIECE_SIZE;
        assert_eq!(next(&schedule, &missing), Some((2, wanted.clone())));
        missing.remove(&wanted);
        assert_eq!(next(&schedule, &missing), Some((1, 0..PIECE_SIZE)));
    }

    #[test]
    fn complete_offers_and_ranges_are_removed() {
        let mut missing = MissingParts::of(SIZE, once(0..SIZE));
        let halves = [offer(1, 0..SIZE / 2), offer(2, SIZE / 2..SIZE)];
        let mut schedule = schedule(halves);
        schedule.add_want(0..4096);
        assert_eq!(schedule.remove_complete(&missing), [0; 0]);
        assert!(schedule.has_want_for(&(0..8192)));
        missing.remove(&(0..SIZE / 2));
        assert_eq!(schedule.remove_complete(&missing), [1]);
        assert!(!schedule.has_want_for(&(0..8192)));
        assert!(schedule.has_offers());
        missing.remove(&(0..SIZE));
        assert_eq!(schedule.remove_complete(&missing), [2]);
        assert_eq!(next(&schedule, &missing), None);
    }

    #[test]
    fn untold_offers_count_towards_the_window() {
        let mut schedule = schedule([offer(1, 0..PIECE_SIZE)]);
        let error = schedule.add_offer(offer(1, 0..PIECE_SIZE), 0).unwrap_err();
        assert!(error.to_string().contains("duplicate"), "{error}");
        let error = schedule.add_offer(offer(2, 0..PIECE_SIZE), WINDOW - 1);
        assert!(error.unwrap_err().to_string().contains("window"));
        schedule
            .add_offer(offer(2, 0..PIECE_SIZE), WINDOW - 2)
            .unwrap();
    }

    #[test]
    fn a_server_is_late_only_without_an_offer() {
        let mut schedule = Schedule::new(Duration::ZERO);
        assert_eq!(schedule.patience(), None);
        assert!(!schedule.is_late());
        schedule.add_want(0..4096);
        assert_eq!(schedule.patience(), Some(Duration::ZERO));
        assert!(schedule.is_late());
        schedule.add_offer(offer(1, 0..PIECE_SIZE), 0).unwrap();
        assert!(!schedule.is_late());
        schedule.drop_offers();
        assert!(schedule.is_late());
    }
}
