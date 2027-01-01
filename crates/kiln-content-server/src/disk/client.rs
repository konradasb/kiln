//! The state of one VM that uses an image.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::ops::Range;
use std::sync::Arc;

use kiln_disk_protocol::{Part, Pieces, ServerMessage};

use crate::runs::UniqueRuns;
use crate::signal::Signal;

/// The number of unsent reports from which on a failure has no text of its own.
const MAX_TEXTS: usize = 1024;

/// The text of these failures.
const OMITTED_TEXT: &str = "the piece cannot be fetched";

/// A VM that uses an image. The state of the image contains it.
///
/// Unsent reports use a limited amount of memory, even if the VM receives none of them: each piece
/// becomes ready once, the VM cannot request a piece again before it has received all reports, and
/// the number of texts is limited.
#[derive(Debug)]
pub(super) struct Client {
    /// Whether the guest waits for each piece.
    waiting: Vec<bool>,
    /// The pieces that the guest waits for, oldest first. Some can be obsolete.
    wanted: UniqueRuns,
    /// The unsent reports, oldest first.
    reports: VecDeque<Report>,
    /// Interrupts the thread of the connection after a new report.
    signal: Arc<Signal>,
}

/// A report about consecutive pieces.
#[derive(Debug)]
struct Report {
    /// The pieces.
    pieces: Range<u64>,
    /// The error, if the pieces could not be fetched. Otherwise they are ready.
    failure: Option<Cow<'static, str>>,
}

impl Client {
    /// Creates a client for an image with this number of pieces.
    pub(super) fn new(count: usize, signal: Arc<Signal>) -> Self {
        Self {
            waiting: vec![false; count],
            wanted: UniqueRuns::new(count),
            reports: VecDeque::new(),
            signal,
        }
    }

    /// Requests a piece that the guest waits for.
    pub(super) fn want(&mut self, piece: u64) {
        if let Some(waiting) = self.waiting_mut(piece) {
            *waiting = true;
            self.wanted.push(piece);
        }
    }

    /// Removes the next piece that the guest waits for from the requests.
    pub(super) fn next_wanted(&mut self) -> Option<u64> {
        while let Some(piece) = self.wanted.pop() {
            if self.is_waiting_for(piece) {
                return Some(piece);
            }
        }
        None
    }

    /// Interrupts the thread of the connection, so that it checks the image.
    pub(super) fn interrupt(&self) {
        self.signal.raise();
    }

    /// Returns whether the guest waits for a piece.
    pub(super) fn is_waiting_for(&mut self, piece: u64) -> bool {
        self.waiting_mut(piece).is_some_and(|waiting| *waiting)
    }

    /// Reports that a piece is ready.
    pub(super) fn report_ready(&mut self, piece: u64) {
        self.report(piece, None);
    }

    /// Reports that a piece could not be fetched.
    pub(super) fn report_failure(&mut self, piece: u64, message: String) {
        let has_text = self.reports.len() < MAX_TEXTS;
        let text = has_text.then_some(Cow::Owned(message));
        self.report(piece, Some(text.unwrap_or(Cow::Borrowed(OMITTED_TEXT))));
    }

    /// Adds a report. Adjacent pieces with the same result become one report, which raises the
    /// signal once: a new VM receives a report of each piece that is ready, possibly of millions.
    /// The thread of the connection never waits while a report is unsent.
    fn report(&mut self, piece: u64, failure: Option<Cow<'static, str>>) {
        if let Some(waiting) = self.waiting_mut(piece) {
            *waiting = false;
        }
        let end = piece.saturating_add(1);
        match self.reports.back_mut() {
            Some(last) if last.pieces.end == piece && last.failure == failure => {
                last.pieces.end = end;
            }
            _ => {
                self.reports.push_back(Report {
                    pieces: piece..end,
                    failure,
                });
                self.signal.raise();
            }
        }
    }

    /// Removes the next report, and returns its message.
    pub(super) fn next_report(&mut self, pieces: &Pieces) -> Option<ServerMessage> {
        let report = self.reports.pop_front()?;
        let part = pieces.part(&report.pieces);
        let Some(message) = report.failure else {
            return Some(ServerMessage::Ready(part));
        };
        let Part { position, size } = part;
        Some(ServerMessage::Unavailable {
            position,
            size,
            message: message.into_owned(),
        })
    }

    /// Returns the flag of a piece.
    fn waiting_mut(&mut self, piece: u64) -> Option<&mut bool> {
        self.waiting.get_mut(usize::try_from(piece).ok()?)
    }
}

#[cfg(test)]
mod tests {
    use std::iter::from_fn;
    use std::os::fd::AsFd;

    use super::*;

    #[test]
    fn a_report_raises_the_signal_once() {
        let signal = Arc::new(Signal::new().unwrap());
        let mut client = Client::new(10, Arc::clone(&signal));
        for piece in [0, 1, 2, 5, 6] {
            client.report_ready(piece);
        }
        let mut count = [0; 8];
        assert_eq!(rustix::io::read(signal.as_fd(), &mut count), Ok(8));
        assert_eq!(u64::from_ne_bytes(count), 2);
    }

    #[test]
    fn unsent_failures_use_limited_memory() {
        const COUNT: u64 = 10_000;
        let pieces = Pieces::new(COUNT * 4096, 4096).unwrap();
        let mut client = Client::new(10_000, Arc::new(Signal::new().unwrap()));
        for piece in 0..COUNT {
            client.report_failure(piece, format!("piece {piece}: the store is gone"));
        }
        assert_eq!(client.reports.len(), MAX_TEXTS + 1);
        // The VM still learns about all pieces.
        let reports: Vec<_> = from_fn(|| client.next_report(&pieces)).collect();
        let last = pieces.part(&(1024..COUNT));
        let expected = ServerMessage::Unavailable {
            position: last.position,
            size: last.size,
            message: OMITTED_TEXT.to_owned(),
        };
        assert_eq!(reports.last(), Some(&expected));
    }
}
