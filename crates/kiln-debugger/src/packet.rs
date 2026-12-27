//! Packets, the framing of the protocol.
//!
//! A packet is `$BODY#SUM`, where `SUM` is the sum of the bytes of the body, modulo 256. The bytes
//! `#`, `$`, `*` and `}` of a body are escaped. A single byte 3 between two packets interrupts the
//! guest. Each side acknowledges packets with `+`, until the debugger turns this off.

use thiserror::Error;

use crate::hexadecimal::{self, digits};

/// The maximum size of a packet in both directions, which the debugger learns at the start. It is
/// sufficient for 8 KiB of memory.
pub(crate) const MAX_PACKET_SIZE: usize = 16 << 10;

/// The maximum size of received bytes without a complete packet: the packet, its frame, and the
/// escape bytes of binary data.
const MAX_INCOMPLETE_SIZE: usize = 2 * MAX_PACKET_SIZE + 16;

/// The byte that interrupts the guest.
const INTERRUPT: u8 = 3;

/// The byte before an escaped byte.
const ESCAPE: u8 = b'}';

/// The difference between a byte and its escaped form.
const ESCAPE_MASK: u8 = 0x20;

/// A violation of the protocol, after which the connection cannot be used any more.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum ProtocolError {
    /// A packet exceeds the maximum size.
    #[error("the debugger has sent a packet that is too long")]
    PacketTooLong,
}

/// An item that the debugger has sent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Received {
    /// The body of a packet.
    Packet(Vec<u8>),
    /// A packet with a wrong sum.
    Damaged,
    /// The request to repeat the last packet.
    Repeat,
    /// The request to stop the guest.
    Interrupt,
}

/// Received bytes that have not been processed yet.
#[derive(Debug, Default)]
pub(crate) struct Incoming {
    /// The bytes.
    bytes: Vec<u8>,
}

impl Incoming {
    /// Appends received bytes.
    pub(crate) fn push(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    /// Returns the next item, or `None` if it is incomplete.
    pub(crate) fn next(&mut self) -> Result<Option<Received>, ProtocolError> {
        let start = self.bytes.iter().position(|byte| starts_item(*byte));
        self.bytes.drain(..start.unwrap_or(self.bytes.len()));
        let item = match self.bytes.first() {
            None => return Ok(None),
            Some(&INTERRUPT) => Received::Interrupt,
            Some(b'-') => Received::Repeat,
            Some(_) => return self.next_packet(),
        };
        self.bytes.drain(..1);
        Ok(Some(item))
    }

    /// Returns the packet at the start of the bytes.
    fn next_packet(&mut self) -> Result<Option<Received>, ProtocolError> {
        let end = self.bytes.iter().position(|byte| *byte == b'#');
        let packet = end.and_then(|end| {
            let body = self.bytes.get(1..end)?;
            let sum = self.bytes.get(end.checked_add(1)?..end.checked_add(3)?)?;
            Some((read_body(body, sum), end.checked_add(3)?))
        });
        match packet {
            Some((packet, length)) => {
                self.bytes.drain(..length);
                Ok(Some(packet))
            }
            None if self.bytes.len() > MAX_INCOMPLETE_SIZE => Err(ProtocolError::PacketTooLong),
            None => Ok(None),
        }
    }
}

/// Returns whether a byte between two packets has a meaning.
fn starts_item(byte: u8) -> bool {
    matches!(byte, b'$' | b'-' | INTERRUPT)
}

/// Checks the sum of a packet, and removes the escape bytes from its body.
fn read_body(body: &[u8], sum: &[u8]) -> Received {
    if hexadecimal::number(sum) != Some(sum_of(body).into()) {
        return Received::Damaged;
    }
    let mut content = Vec::with_capacity(body.len());
    let mut bytes = body.iter();
    while let Some(byte) = bytes.next() {
        match (*byte, bytes.as_slice().first()) {
            (ESCAPE, Some(escaped)) => {
                content.push(escaped ^ ESCAPE_MASK);
                bytes.next();
            }
            (byte, _) => content.push(byte),
        }
    }
    Received::Packet(content)
}

/// Returns a packet with this body.
pub(crate) fn packet(body: &[u8]) -> Vec<u8> {
    let mut escaped = Vec::with_capacity(body.len().saturating_add(4));
    for byte in body {
        if matches!(byte, b'#' | b'$' | b'*' | b'}') {
            escaped.extend([ESCAPE, byte ^ ESCAPE_MASK]);
        } else {
            escaped.push(*byte);
        }
    }
    let sum = digits(sum_of(&escaped));
    [b"$", &escaped[..], b"#", &sum].concat()
}

/// Returns the sum of a body.
fn sum_of(body: &[u8]) -> u8 {
    body.iter().fold(0, |sum, byte| sum.wrapping_add(*byte))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn all(bytes: &[u8]) -> Vec<Received> {
        let mut incoming = Incoming::default();
        incoming.push(bytes);
        std::iter::from_fn(|| incoming.next().unwrap()).collect()
    }

    #[test]
    fn acknowledgements_and_noise_are_skipped() {
        let items = all(b"+$?#3f+\x03noise-$g#00$m0,1#");
        let expected = [
            Received::Packet(b"?".to_vec()),
            Received::Interrupt,
            Received::Repeat,
            Received::Damaged,
        ];
        assert_eq!(items, expected);
    }

    #[test]
    fn an_endless_packet_is_an_error() {
        let mut incoming = Incoming::default();
        incoming.push(b"$");
        let mut refused = false;
        for _ in 0..100 {
            incoming.push(&[b'a'; 1000]);
            refused |= incoming.next() == Err(ProtocolError::PacketTooLong);
        }
        assert!(refused);
        // Other bytes are not kept.
        let mut incoming = Incoming::default();
        incoming.push(&vec![b'+'; 100_000]);
        assert_eq!(incoming.next(), Ok(None));
        assert_eq!(incoming.bytes, []);
    }

    proptest! {
        #[test]
        fn every_body_survives_in_any_pieces(
            body in proptest::collection::vec(any::<u8>(), 0..200),
            size in 1..50_usize,
        ) {
            let mut incoming = Incoming::default();
            let mut received = Vec::new();
            for piece in packet(&body).chunks(size) {
                incoming.push(piece);
                received.extend(incoming.next().unwrap());
            }
            prop_assert_eq!(received, vec![Received::Packet(body)]);
        }
    }
}
