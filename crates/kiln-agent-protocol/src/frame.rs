//! Message framing: each message has a kind, a length and a content.

use std::io::{self, Read, Write};

use thiserror::Error;

/// The maximum size of a content, in bytes.
pub const MAX_CONTENT_SIZE: usize = 64 << 10;

/// The size of the header: the kind (1 byte) and the length (4 bytes, little-endian).
const HEADER_SIZE: usize = 5;

/// Error on a connection, which cannot be used any more.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ProtocolError {
    /// The connection failed, or was closed within a message.
    #[error("the connection was interrupted: {0}")]
    Interrupted(#[from] io::Error),
    /// A message exceeds the maximum size.
    #[error("the message has {size} bytes, more than the maximum of {MAX_CONTENT_SIZE}")]
    TooLarge {
        /// The size of the message, or the size in its header.
        size: usize,
    },
    /// The kind of a message is unknown, or not valid in this direction.
    #[error("unexpected message of kind {kind}")]
    UnknownKind {
        /// The number of the kind.
        kind: u8,
    },
    /// The content of a message is invalid.
    #[error("invalid content in a message of kind {kind}: {source}")]
    Unreadable {
        /// The number of the kind.
        kind: u8,
        /// The cause.
        source: serde_json::Error,
    },
}

/// A message with an unparsed content.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Frame {
    /// The number of the kind.
    pub(crate) kind: u8,
    /// The content.
    pub(crate) content: Vec<u8>,
}

impl Frame {
    /// Reads the next message. Returns `None` if the peer has closed the connection between two
    /// messages.
    pub(crate) fn read(source: &mut impl Read) -> Result<Option<Self>, ProtocolError> {
        PartialFrame::default().complete(source)
    }
}

/// The received part of a message.
#[derive(Clone, Debug, Default)]
pub(crate) struct PartialFrame {
    /// The bytes so far, which begin with the header.
    bytes: Vec<u8>,
}

impl PartialFrame {
    /// Reads the rest of the message. Returns `None` if the peer has closed the connection between
    /// two messages. After an error of `source`, such as a timeout, another call continues.
    pub(crate) fn complete(
        &mut self,
        source: &mut impl Read,
    ) -> Result<Option<Frame>, ProtocolError> {
        if !self.fill(source, HEADER_SIZE)? {
            return Ok(None);
        }
        // `fill` has read the header, so the pattern always matches.
        let &[kind, a, b, c, d, ..] = self.bytes.as_slice() else {
            return Ok(None);
        };
        let size = usize::try_from(u32::from_le_bytes([a, b, c, d])).unwrap_or(usize::MAX);
        if size > MAX_CONTENT_SIZE {
            return Err(ProtocolError::TooLarge { size });
        }
        self.fill(source, HEADER_SIZE.saturating_add(size))?;
        let content = self.bytes.split_off(HEADER_SIZE);
        self.bytes.clear();
        Ok(Some(Frame { kind, content }))
    }

    /// Reads until the message has `size` bytes. Returns `false` if the connection ends before the
    /// first byte.
    fn fill(&mut self, source: &mut impl Read, size: usize) -> io::Result<bool> {
        let mut filled = self.bytes.len();
        self.bytes.resize(size.max(filled), 0);
        let result = loop {
            let Some(room) = self.bytes.get_mut(filled..).filter(|room| !room.is_empty()) else {
                break Ok(true);
            };
            match source.read(room) {
                Ok(0) if filled == 0 => break Ok(false),
                Ok(0) => break Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(count) => filled = filled.saturating_add(count),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => break Err(error),
            }
        };
        self.bytes.truncate(filled);
        result
    }
}

/// Sends a message with a single write, so that header and content are in one packet.
pub(crate) fn write(sink: &mut impl Write, kind: u8, content: &[u8]) -> Result<(), ProtocolError> {
    let size = content.len();
    let too_large = ProtocolError::TooLarge { size };
    if size > MAX_CONTENT_SIZE {
        return Err(too_large);
    }
    let length = u32::try_from(size).map_err(|_| too_large)?;
    let mut bytes = Vec::with_capacity(HEADER_SIZE.saturating_add(size));
    bytes.push(kind);
    bytes.extend_from_slice(&length.to_le_bytes());
    bytes.extend_from_slice(content);
    sink.write_all(&bytes)?;
    Ok(sink.flush()?)
}
