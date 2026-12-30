//! The messages of both sides.

use std::fmt::{self, Display, Formatter};
use std::ops::Range;

use serde::{Deserialize, Serialize};

/// The maximum size of an outline. It contains the spec of the VM, which the API limits as well.
pub(crate) const MAX_OUTLINE_BYTES: u64 = 4 << 20;

/// The maximum size of the machine state.
pub(crate) const MAX_STATE_BYTES: u64 = 256 << 20;

/// The first message of the source. Later versions may add fields to it, which earlier versions
/// ignore.
#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct Hello {
    /// The version of the protocol. The name of the field identifies the protocol.
    #[serde(rename = "kiln_migration")]
    pub(crate) protocol: u32,
    /// The frequency in [`Offer::counter_hz`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) counter_hz: Option<u64>,
}

/// The description of a VM, with which the destination decides whether it accepts the VM.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Offer {
    /// Everything that the destination needs to check its host and to allocate the memory. This
    /// crate does not interpret it.
    pub outline: Vec<u8>,
    /// The frequency of the time stamp counter or system counter of the guest, in Hz. Kiln 1.0 does
    /// not send it, and ignores it.
    pub counter_hz: Option<u64>,
}

/// Every message of the source after the first.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub(crate) enum Message {
    /// The outline of the VM, which follows the line.
    Outline {
        /// The length of the outline.
        bytes: u64,
    },
    /// Content of parts of the guest memory, which follows the line in the same order.
    Pages {
        /// The parts.
        parts: Vec<Part>,
    },
    /// Parts of the guest memory that contain zeros now.
    Zeros {
        /// The parts.
        parts: Vec<Part>,
    },
    /// Content of sectors of an overlay, which follows the line in the same order. Kiln 1.0 does
    /// not know this message and the next two, and refuses an outline that announces them.
    Sectors {
        /// The position of the disk in the list of copied overlays.
        disk: u32,
        /// The sectors.
        parts: Vec<Part>,
    },
    /// Sectors of an overlay that contain zeros, and hide the content of the base.
    ZeroSectors {
        /// The position of the disk in the list of copied overlays.
        disk: u32,
        /// The sectors.
        parts: Vec<Part>,
    },
    /// The request to make all sectors durable that were sent so far. The destination answers with
    /// [`Reply::Synced`].
    Sync {},
    /// The machine state, which follows the line. The memory and the overlays are complete.
    State {
        /// The length of the state.
        bytes: u64,
    },
    /// The start of the contents of a disk. Gaps between its data are zeros.
    Disk {
        /// The ID of the disk.
        id: String,
        /// The size of the contents.
        bytes: u64,
    },
    /// Content of the current disk, which follows the line.
    Data {
        /// The position in the contents of the disk.
        position: u64,
        /// The length of the content.
        bytes: u64,
    },
    /// The end of the contents.
    End {},
    /// The source has given up the disk images, and will not resume the guest.
    Released {
        /// The state of the guest before the migration, which the destination restores.
        guest: GuestState,
    },
}

/// The maximum number of parts of the memory or an overlay in a message, whose line has a limited
/// length.
pub const MAX_PARTS: usize = 128;

/// The size of a sector in bytes.
pub const SECTOR_BYTES: u64 = 512;

/// The maximum number of sectors in a message. It limits the work of the destination for each
/// message, and the size of its buffer.
pub const MAX_SECTORS: u64 = 2048;

/// A part of the guest memory or an overlay. For the memory, it is the position without the gaps
/// between the regions of the memory, and the length in bytes. For an overlay, it is the first
/// sector and the number of sectors. It is a pair instead of a map, because a message can have many
/// parts.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub(crate) struct Part(u64, u64);

impl Part {
    /// Returns the part for this range of positions.
    pub(crate) fn of(positions: &Range<u64>) -> Self {
        let length = positions.end.saturating_sub(positions.start);
        Self(positions.start, length)
    }

    /// Returns the range of positions, or `None` if its end is not a valid number.
    pub(crate) fn positions(self) -> Option<Range<u64>> {
        Some(self.0..self.0.checked_add(self.1)?)
    }
}

/// The state of a guest before its migration.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GuestState {
    /// The guest was running.
    Running,
    /// The guest was paused.
    Paused,
}

/// A message of the destination.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub(crate) enum Reply {
    /// The destination can run the VM, and has allocated its memory.
    Accepted {},
    /// All sectors that were sent before the request are durable.
    Synced {},
    /// All contents have arrived undamaged, and all copied overlays are durable.
    Received {},
    /// The VM belongs to the destination, and its guest runs if it ran before.
    TakenOver {},
    /// The destination cannot run the VM, and has given up everything that belongs to it.
    Failed(Refusal),
}

/// The reason why the destination cannot run a VM.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Refusal {
    /// The error code, such as `KILN-E0301`.
    pub code: String,
    /// The description for a person.
    pub detail: String,
}

/// The maximum length of the description in a refusal, as text in JSON. The line of a reply has a
/// limited length.
const MAX_DETAIL_BYTES: usize = 3500;

impl Refusal {
    /// Returns the refusal with a description that fits into a reply.
    pub(crate) fn shortened(self) -> Self {
        Self {
            detail: shorten(self.detail),
            ..self
        }
    }
}

/// Returns a description that fits into a reply. The end of a longer one is replaced with an
/// ellipsis.
pub(crate) fn shorten(mut detail: String) -> String {
    let mut length = 0_usize;
    let excess = detail.char_indices().find(|(_, character)| {
        let in_json = match character {
            '\0'..='\u{1f}' | '"' | '\\' => r"\u0000".len(),
            character => character.len_utf8(),
        };
        length = length.saturating_add(in_json);
        length > MAX_DETAIL_BYTES
    });
    if let Some((end, _)) = excess {
        detail.truncate(end);
        detail.push('…');
    }
    detail
}

impl Display for Refusal {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} ({})", self.detail, self.code)
    }
}
