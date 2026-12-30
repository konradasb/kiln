//! A snapshot as a stream, for pipes, sockets and other files without a position.
//!
//! A snapshot directory needs random access: `state` is written last, and pages of zeros are holes.
//! A stream has neither, so it holds the same files one after another, as records:
//!
//! - Each record is a line of JSON. A `data` record is followed by its bytes.
//! - `state` comes first. A receiver thus knows the size of the memory, and which files follow,
//!   before it stores anything.
//! - Each block of data has a position in the file. Gaps between the blocks are zeros.
//! - The last record contains the checksum of all previous bytes. A stream without this record is
//!   incomplete.
//!
//! `docs/snapshot-format.md` specifies the format for other programs.

mod receiving;
mod record;
mod snapshot_stream;
mod writer;

use std::io;

use kiln_error_codes::ErrorCode;
use thiserror::Error;

use crate::{ReadError, RecordError};

pub use receiving::{ReceiveError, receive_snapshot};
pub use snapshot_stream::{SnapshotSink, SnapshotStream, is_snapshot_stream};
pub use writer::StreamWriter;

/// The version of the stream format that this crate writes and reads.
pub(crate) const STREAM_FORMAT: u32 = 1;

/// Reasons why a snapshot stream cannot be read.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum StreamError {
    /// The stream cannot be read.
    #[error("cannot read the snapshot stream: {0}")]
    Read(#[from] io::Error),
    /// The first line is not that of a snapshot stream.
    #[error("the input is not a snapshot stream: {0}")]
    NotAStream(String),
    /// A later version of Kiln wrote the stream.
    #[error("the snapshot stream has format {0}, but this version supports only {STREAM_FORMAT}")]
    TooNew(u32),
    /// The file `state` in the stream is invalid.
    #[error("the state in the snapshot stream is invalid: {0}")]
    State(#[from] ReadError),
    /// The stream is truncated, or was modified.
    #[error("the snapshot stream is incomplete or damaged: {0}")]
    Damaged(&'static str),
}

impl StreamError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Read(_) | Self::NotAStream(_) => ErrorCode::SnapshotNotRead,
            Self::TooNew(_) => ErrorCode::SnapshotFormatNotSupported,
            Self::State(error) => error.code(),
            Self::Damaged(_) => ErrorCode::SnapshotDamaged,
        }
    }
}

impl From<RecordError> for StreamError {
    fn from(error: RecordError) -> Self {
        match error {
            RecordError::Read(error) => Self::Read(error),
            RecordError::Damaged(problem) => Self::Damaged(problem),
        }
    }
}

#[cfg(test)]
mod tests;
