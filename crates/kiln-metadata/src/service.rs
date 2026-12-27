//! The service for one network interface: its connections, tokens and metadata.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Instant;

use serde_json::Value;

use crate::answer::answer;
use crate::connection::Connection;
use crate::frame::{self, Incoming, Peer, Segment, flags};
use crate::tokens::Tokens;

/// The HTTP port.
const PORT: u16 = 80;

/// The maximum number of connections. Each can hold a response with a copy of all metadata.
const MAX_CONNECTIONS: usize = 16;

/// The maximum number of pending frames that do not belong to a connection.
const MAX_REPLIES: usize = 16;

/// The metadata service of one network interface.
#[derive(Debug)]
pub struct MetadataService {
    /// The metadata document.
    metadata: Arc<Value>,
    /// The issued tokens.
    tokens: Tokens,
    /// The connections, least recently used first.
    connections: VecDeque<Connection>,
    /// Pending frames for the guest that do not belong to a connection.
    replies: VecDeque<Vec<u8>>,
}

impl MetadataService {
    /// Creates a service for a metadata document.
    #[must_use]
    pub fn new(metadata: Arc<Value>) -> Self {
        Self {
            metadata,
            tokens: Tokens::default(),
            connections: VecDeque::new(),
            replies: VecDeque::new(),
        }
    }

    /// Replaces the metadata document. Responses that are already in progress do not change.
    pub fn replace(&mut self, metadata: Arc<Value>) {
        self.metadata = metadata;
    }

    /// Returns whether a frame is addressed to the service. `head` contains at least the first 42
    /// bytes of the frame. The caller passes such a frame to [`Self::receive`] and does not forward
    /// it.
    #[must_use]
    pub fn is_for(head: &[u8]) -> bool {
        frame::is_for_service(head)
    }

    /// Processes a frame, which starts with the Ethernet header.
    pub fn receive(&mut self, frame: &[u8], now: Instant) {
        match Incoming::parse(frame) {
            None => {}
            Some(Incoming::Question { card, address }) => {
                self.reply(frame::tell_card(card, address));
            }
            Some(Incoming::Segment(peer, segment)) => self.take_segment(peer, &segment, now),
        }
    }

    /// Returns whether frames for the guest may be pending.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        !self.replies.is_empty() || !self.connections.is_empty()
    }

    /// Returns the next frame for the guest. The maximum size is an IP packet of 1500 bytes and the
    /// Ethernet header.
    pub fn next_frame(&mut self) -> Option<Vec<u8>> {
        if let Some(reply) = self.replies.pop_front() {
            return Some(reply);
        }
        let mut connections = self.connections.iter_mut().enumerate();
        let (position, frame) = connections
            .find_map(|(position, connection)| Some((position, connection.next_frame()?)))?;
        if self
            .connections
            .get(position)
            .is_some_and(Connection::is_over)
        {
            self.connections.remove(position);
        }
        Some(frame)
    }

    /// Processes a segment, and opens a connection if necessary.
    fn take_segment(&mut self, peer: Peer, segment: &Segment<'_>, now: Instant) {
        let mut connections = self.connections.iter();
        let position = connections.position(|connection| *connection.peer() == peer);
        let known = position.and_then(|position| self.connections.remove(position));
        let mut connection = match known {
            Some(known) if !segment.is_beginning() || known.has_begun_with(segment) => known,
            // The guest may reuse a port after it has discarded the previous connection.
            _ if segment.is_beginning() && peer.own_port() == PORT => {
                Connection::new(peer, segment)
            }
            _ => {
                if !segment.has(flags::RST) {
                    self.reply(peer.frame(&segment.refusal()));
                }
                return;
            }
        };
        if connection.is_reset_by(segment) {
            return;
        }
        connection.receive(segment);
        if let Some(request) = connection.open_request()
            && let Some(answer) = answer(request, &self.metadata, &mut self.tokens, now)
        {
            connection.answer(answer);
        }
        if connection.is_pointless() {
            self.reply(peer.frame(&segment.refusal()));
        } else if !connection.is_over() {
            if self.connections.len() >= MAX_CONNECTIONS {
                self.connections.pop_front();
            }
            self.connections.push_back(connection);
        }
    }

    /// Queues a frame for the guest. At the limit, the frame is dropped, and the guest retries.
    fn reply(&mut self, frame: Vec<u8>) {
        if self.replies.len() < MAX_REPLIES {
            self.replies.push_back(frame);
        }
    }
}

#[cfg(test)]
mod tests;
