//! The state of one VM that uses an image.

use std::collections::{BTreeMap, VecDeque};
use std::ops::Range;
use std::sync::Arc;

use kiln_disk_protocol::{Pieces, ServerMessage};

use crate::signal::Signal;

/// A VM that uses an image. The state of the image contains it.
///
/// Unsent reports use a limited amount of memory, even if the VM receives none of them: each piece
/// becomes ready once, and only its last failure is kept.
#[derive(Debug)]
pub(super) struct Client {
    /// Whether the guest waits for each piece.
    waiting: Vec<bool>,
    /// The ready pieces that were not reported, as ranges.
    ready: VecDeque<Range<u64>>,
    /// The errors of the pieces that could not be fetched, and were not reported.
    failures: BTreeMap<u64, String>,
    /// Interrupts the thread of the connection after a new report.
    signal: Arc<Signal>,
}

impl Client {
    /// Creates a client for an image with this number of pieces.
    pub(super) fn new(count: usize, signal: Arc<Signal>) -> Self {
        Self {
            waiting: vec![false; count],
            ready: VecDeque::new(),
            failures: BTreeMap::new(),
            signal,
        }
    }

    /// Records that the guest waits for a piece.
    pub(super) fn wait_for(&mut self, piece: u64) {
        if let Some(waiting) = self.waiting_mut(piece) {
            *waiting = true;
        }
    }

    /// Returns whether the guest waits for a piece.
    pub(super) fn is_waiting_for(&mut self, piece: u64) -> bool {
        self.waiting_mut(piece).is_some_and(|waiting| *waiting)
    }

    /// Reports that a piece is ready.
    pub(super) fn report_ready(&mut self, piece: u64) {
        self.end_wait(piece);
        // An unsent failure is obsolete.
        self.failures.remove(&piece);
        let end = piece.saturating_add(1);
        match self.ready.back_mut() {
            Some(last) if last.end == piece => last.end = end,
            _ => self.ready.push_back(piece..end),
        }
        self.signal.raise();
    }

    /// Reports that a piece could not be fetched.
    pub(super) fn report_failure(&mut self, piece: u64, message: String) {
        self.end_wait(piece);
        self.failures.insert(piece, message);
        self.signal.raise();
    }

    /// Removes the next report, and returns its message.
    pub(super) fn next_report(&mut self, pieces: &Pieces) -> Option<ServerMessage> {
        if let Some(range) = self.ready.pop_front() {
            return Some(ServerMessage::Ready(pieces.part(&range)));
        }
        let (piece, message) = self.failures.pop_first()?;
        let part = pieces.part(&(piece..piece.saturating_add(1)));
        Some(ServerMessage::Unavailable {
            position: part.position,
            size: part.size,
            message,
        })
    }

    /// Records that the guest no longer waits for a piece.
    fn end_wait(&mut self, piece: u64) {
        if let Some(waiting) = self.waiting_mut(piece) {
            *waiting = false;
        }
    }

    /// Returns the flag of a piece.
    fn waiting_mut(&mut self, piece: u64) -> Option<&mut bool> {
        self.waiting.get_mut(usize::try_from(piece).ok()?)
    }
}
