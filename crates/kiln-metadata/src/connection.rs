//! TCP connections.
//!
//! In TCP, each byte and the SYN and FIN flags have a sequence number, which starts at a random
//! value and can wrap around. This module calculates with *positions* instead: 0 is the SYN flag, 1
//! is the first byte of the response, and the FIN flag follows the last byte. Positions never wrap
//! around. They are converted when a segment is received or sent.

use crate::answer::MAX_REQUEST_SIZE;
use crate::frame::{Peer, Segment, flags};

/// The maximum segment size in both directions. Such a segment fits into a packet of 1500 bytes,
/// which every network supports.
const MAX_SEGMENT_SIZE: u16 = 1460;

/// The minimum segment size that a guest can request. A smaller value would allow a guest to cause
/// many frames with one request. Linux has the same limit.
const MIN_SEGMENT_SIZE: u16 = 88;

/// The maximum segment size for a guest that does not specify one.
const DEFAULT_SEGMENT_SIZE: u16 = 536;

/// A TCP connection, which carries one request.
#[derive(Debug)]
pub(crate) struct Connection {
    /// The addresses of the connection.
    peer: Peer,
    /// The sequence number of position 0 in both directions. The service reuses the initial number
    /// of the guest. Unpredictable numbers protect against off-path attackers, who do not exist
    /// here.
    start: u32,
    /// The next sequence number expected from the guest.
    expected: u32,
    /// The received part of the request.
    request: Vec<u8>,
    /// The response, once the request is complete.
    answer: Option<Vec<u8>>,
    /// The position up to which the guest has acknowledged the response.
    acknowledged: u32,
    /// The next position to send.
    next: u32,
    /// The highest value that `next` has had.
    highest_next: u32,
    /// The receive window of the guest in bytes.
    window: u16,
    /// The maximum segment size of the guest.
    segment_size: u16,
    /// Whether an acknowledgment is pending.
    owes_acknowledgment: bool,
    /// Whether the data after `acknowledged` may be retransmitted. This is allowed once for each
    /// position, because the guest responds to duplicate data in the same way as to a loss.
    can_repeat: bool,
    /// Whether the guest has sent its FIN flag.
    has_guest_ended: bool,
}

impl Connection {
    /// Creates a connection from its first segment.
    pub(crate) fn new(peer: Peer, first: &Segment<'_>) -> Self {
        let segment_size = first.max_segment_size.unwrap_or(DEFAULT_SEGMENT_SIZE);
        Self {
            peer,
            start: first.sequence,
            expected: first.sequence.wrapping_add(1),
            request: Vec::new(),
            answer: None,
            acknowledged: 0,
            next: 0,
            highest_next: 0,
            window: first.window,
            segment_size: segment_size.clamp(MIN_SEGMENT_SIZE, MAX_SEGMENT_SIZE),
            owes_acknowledgment: false,
            can_repeat: true,
            has_guest_ended: false,
        }
    }

    /// Returns the addresses of the connection.
    pub(crate) fn peer(&self) -> &Peer {
        &self.peer
    }

    /// Returns whether a segment is the first segment of this connection, and not of a new
    /// connection with the same addresses.
    pub(crate) fn has_begun_with(&self, segment: &Segment<'_>) -> bool {
        segment.is_beginning() && segment.sequence == self.start
    }

    /// Returns the received data, unless the response already exists.
    pub(crate) fn open_request(&self) -> Option<&[u8]> {
        self.answer.is_none().then_some(&*self.request)
    }

    /// Sets the response. Data that the guest sends afterwards is discarded.
    pub(crate) fn answer(&mut self, answer: Vec<u8>) {
        self.request = Vec::new();
        self.answer = Some(answer);
    }

    /// Returns whether the guest has closed the connection without a complete request.
    pub(crate) fn is_pointless(&self) -> bool {
        self.has_guest_ended && self.answer.is_none()
    }

    /// Returns whether both directions are closed and acknowledged.
    pub(crate) fn is_over(&self) -> bool {
        let is_answered = self.answer.is_some() && self.acknowledged > self.end();
        is_answered && self.has_guest_ended && !self.owes_acknowledgment
    }

    /// Processes a segment other than a valid RST segment.
    pub(crate) fn receive(&mut self, segment: &Segment<'_>) {
        if segment.has(flags::SYN) {
            // A repeated SYN means that the guest has not received the reply.
            if self.highest_next <= 1 {
                self.next = 0;
            }
            return;
        }
        if segment.has(flags::ACK) {
            self.note_acknowledgment(segment);
            self.take_payload(segment);
        }
    }

    /// Returns whether a segment aborts the connection.
    pub(crate) fn is_reset_by(&self, segment: &Segment<'_>) -> bool {
        segment.has(flags::RST) && segment.sequence == self.expected
    }

    /// Processes the acknowledgment number and the window of a segment.
    fn note_acknowledgment(&mut self, segment: &Segment<'_>) {
        let position = segment.acknowledgment.wrapping_sub(self.start);
        if position > self.highest_next || position < self.acknowledged {
            // The acknowledgment is outdated or invalid.
            return;
        }
        let says_nothing_new = position == self.acknowledged
            && segment.window == self.window
            && segment.payload.is_empty()
            && !segment.has(flags::FIN);
        if position > self.acknowledged {
            self.acknowledged = position;
            self.next = self.next.max(position);
            self.can_repeat = true;
        } else if says_nothing_new && (self.can_repeat || segment.sequence != self.expected) {
            // A duplicate acknowledgment means that data was lost. An old sequence number marks a
            // keepalive probe, which is never a response to duplicate data.
            self.next = position;
            self.can_repeat = false;
        }
        self.window = segment.window;
    }

    /// Processes the data of a segment.
    fn take_payload(&mut self, segment: &Segment<'_>) {
        let is_ending = segment.has(flags::FIN);
        let known = self.expected.wrapping_sub(segment.sequence);
        if known == 0 && segment.payload.is_empty() && !is_ending {
            return;
        }
        self.owes_acknowledgment = true;
        // The start of the data may be a retransmission. Data after a gap is dropped, and the guest
        // retransmits it.
        let known = usize::try_from(known).unwrap_or(usize::MAX);
        let Some(new) = segment.payload.get(known..) else {
            return;
        };
        let taken = new.get(..self.room()).unwrap_or(new);
        if self.answer.is_none() {
            self.request.extend(taken);
        }
        // The conversion cannot fail, because a segment has less than 64 KiB.
        let count = u32::try_from(taken.len()).unwrap_or(0);
        self.expected = self.expected.wrapping_add(count);
        if is_ending && taken.len() == new.len() && !self.has_guest_ended {
            self.has_guest_ended = true;
            self.expected = self.expected.wrapping_add(1);
        }
    }

    /// Returns the receive window in bytes.
    fn room(&self) -> usize {
        MAX_REQUEST_SIZE.saturating_sub(self.request.len())
    }

    /// Returns the position of the FIN flag, after the last byte of the response.
    fn end(&self) -> u32 {
        let size = self.answer.as_ref().map_or(0, Vec::len);
        u32::try_from(size).unwrap_or(0).saturating_add(1)
    }

    /// Returns the next frame for the guest, if one is pending and the window of the guest permits
    /// it.
    pub(crate) fn next_frame(&mut self) -> Option<Vec<u8>> {
        let (flags, range) = self.next_part().or_else(|| {
            let nothing = (flags::ACK, 0..0);
            self.owes_acknowledgment.then_some(nothing)
        })?;
        let is_first = flags & flags::SYN != 0;
        let payload = self.answer.as_deref().unwrap_or_default();
        let payload = payload.get(range).unwrap_or_default();
        let segment = Segment {
            sequence: self.start.wrapping_add(self.next),
            acknowledgment: self.expected,
            flags,
            window: u16::try_from(self.room()).unwrap_or(u16::MAX),
            max_segment_size: is_first.then_some(MAX_SEGMENT_SIZE),
            payload,
        };
        let frame = self.peer.frame(&segment);
        let counted = flags & (flags::SYN | flags::FIN) != 0;
        let size = u32::try_from(payload.len()).unwrap_or(0);
        self.next = self
            .next
            .saturating_add(size)
            .saturating_add(counted.into());
        self.highest_next = self.highest_next.max(self.next);
        self.owes_acknowledgment = false;
        Some(frame)
    }

    /// Returns the flags and the byte range of the response for the next segment.
    fn next_part(&self) -> Option<(u8, std::ops::Range<usize>)> {
        let Some(offset) = self.next.checked_sub(1) else {
            return Some((flags::SYN | flags::ACK, 0..0));
        };
        let answer = self.answer.as_ref()?;
        if self.next >= self.end() {
            return (self.next == self.end()).then_some((flags::FIN | flags::ACK, 0..0));
        }
        let on_their_way = self.next.saturating_sub(self.acknowledged);
        let room = u32::from(self.window).saturating_sub(on_their_way);
        let size = usize::try_from(room.min(self.segment_size.into())).ok()?;
        let start = usize::try_from(offset).ok()?;
        let end = start.saturating_add(size).min(answer.len());
        (start < end).then_some((flags::PSH | flags::ACK, start..end))
    }
}
