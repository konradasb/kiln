//! The messages of the protocol.
//!
//! Unknown fields are ignored, so that later versions can add fields. Unknown messages are errors.

use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::PAGE_SIZE;

/// A range of guest memory, by its position in the file `memory` of a full snapshot.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Part {
    /// The start of the range, in bytes.
    pub position: u64,
    /// The size of the range, in bytes.
    pub size: u64,
}

impl Part {
    /// Returns the positions of the range. Returns `None` if the range is empty, does not consist
    /// of whole pages, or exceeds a memory of this size.
    #[must_use]
    pub fn positions(self, memory_size: u64) -> Option<Range<u64>> {
        let end = self.position.checked_add(self.size)?;
        let is_valid = self.size > 0
            && end <= memory_size
            && self.position.is_multiple_of(PAGE_SIZE)
            && self.size.is_multiple_of(PAGE_SIZE);
        is_valid.then_some(self.position..end)
    }
}

impl From<Range<u64>> for Part {
    fn from(positions: Range<u64>) -> Self {
        Self {
            position: positions.start,
            size: positions.end.saturating_sub(positions.start),
        }
    }
}

/// The error of a peer that cannot continue.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Failure {
    /// The error message for the user.
    pub message: String,
}

/// A message from Kiln.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum KilnMessage {
    /// The first message.
    Hello {
        /// The supported protocol versions.
        versions: Vec<u32>,
        /// The ID of the snapshot.
        snapshot: String,
        /// The size of guest memory.
        memory_bytes: u64,
        /// The unit of positions and sizes.
        page_bytes: u64,
        /// The size of the host's huge pages.
        piece_bytes: u64,
        /// The maximum number of unacknowledged `provide` messages.
        window: usize,
    },
    /// A vCPU or a device is waiting for this range.
    Want(Part),
    /// The guest will probably access these ranges, in this order.
    Soon {
        /// The ranges.
        ranges: Vec<Part>,
    },
    /// The data of a `provide` message was read, or is not needed. Kiln does not access the file
    /// again.
    Taken {
        /// The ID of the `provide` message.
        id: u64,
    },
    /// All memory is present.
    Complete {},
    /// Kiln cannot continue.
    Failed(Failure),
}

/// A message from the server.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ServerMessage {
    /// The reply to `hello`.
    Welcome {
        /// The selected protocol version.
        version: u32,
    },
    /// The content of a range is in the file that is attached to this message.
    Provide {
        /// The ID that `taken` will contain.
        id: u64,
        /// The start of the range.
        position: u64,
        /// The size of the range.
        size: u64,
        /// The offset of the content in the file.
        offset: u64,
    },
    /// The range contains only zeros.
    Zeros(Part),
    /// The server cannot continue.
    Failed(Failure),
}
