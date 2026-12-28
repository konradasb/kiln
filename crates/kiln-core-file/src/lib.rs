//! ELF core files of a guest, for debuggers of its kernel.
//!
//! Debuggers such as `crash` and `drgn` read the physical memory of a machine from an ELF core
//! file. The file starts with a [`header`] and an [`Index`], which consists of the table of the
//! memory ranges and the registers. The memory follows. `drgn` accepts the parts in any order, but
//! `crash` needs the table at the start.
#![forbid(unsafe_code)]

mod kernel_note;
mod note;
mod processor;
mod received_size;

#[cfg(test)]
mod tests;

pub use kernel_note::{
    KERNEL_NOTE_SIZE, KERNEL_NOTE_START, kernel_note, kernel_release, may_be_kernel_note,
};
pub use processor::{Machine, Registers};
pub use received_size::ReceivedSize;

use note::Note;

/// The position of the memory in a file that is written before its index is known. The space before
/// it is sufficient for the registers of more than 2000 vCPUs.
pub const MEMORY_POSITION: u64 = 1 << 20;

/// The size of the header.
pub const HEADER_SIZE: usize = 64;

/// The size of an entry in the table of the segments.
const SEGMENT_SIZE: u16 = 56;

/// The maximum number of memory ranges in a file. The ELF format counts the segments with 16 bits,
/// and the notes are one more segment.
pub const MAX_RANGES: usize = 65_533;

/// The type of a segment with memory.
const SEGMENT_MEMORY: u32 = 1;
/// The type of a segment with notes.
const SEGMENT_NOTES: u32 = 4;

/// A range of the guest memory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MemoryRange {
    /// The physical address in the guest.
    pub address: u64,
    /// The size in bytes.
    pub size: u64,
    /// The position of the content in the file.
    pub position: u64,
    /// The size of the content in the file. The rest of the range consists of zeros.
    pub content_size: u64,
}

/// The table of the segments, and the notes. It directly follows the header.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Index {
    /// The bytes.
    bytes: Vec<u8>,
    /// The number of segments.
    segment_count: u16,
}

impl Index {
    /// Creates the index. Without a `kernel_note`, debuggers do not recognise the file as the
    /// memory of a Linux kernel. The registers are sorted by the index of the CPU.
    ///
    /// Returns `None` if there are more than [`MAX_RANGES`] memory ranges.
    #[must_use]
    pub fn new(
        memory: &[MemoryRange],
        processors: &[Registers],
        kernel_note: Option<&[u8]>,
    ) -> Option<Self> {
        let mut notes = Vec::new();
        for (index, registers) in (1_u32..).zip(processors) {
            Note::of_processor(index, registers).write(&mut notes);
        }
        if let Some(contents) = kernel_note {
            Note::of_kernel(contents).write(&mut notes);
        }
        if memory.len() > MAX_RANGES {
            return None;
        }
        let segment_count = u16::try_from(memory.len()).ok()?.checked_add(1)?;
        let table_size = usize::from(SEGMENT_SIZE).checked_mul(segment_count.into())?;
        let notes_position = u64::try_from(HEADER_SIZE.checked_add(table_size)?).ok()?;
        let notes_size = u64::try_from(notes.len()).ok()?;
        let mut bytes = Vec::with_capacity(table_size.checked_add(notes.len())?);
        write_segment(
            &mut bytes,
            SEGMENT_NOTES,
            [notes_position, 0, notes_size, 0],
        );
        for range in memory {
            let place = [
                range.position,
                range.address,
                range.content_size,
                range.size,
            ];
            write_segment(&mut bytes, SEGMENT_MEMORY, place);
        }
        bytes.extend(notes);
        Some(Self {
            bytes,
            segment_count,
        })
    }

    /// Returns the bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// Writes an entry of the table. `place` is the position in the file, the physical address, the
/// size in the file and the size in memory.
fn write_segment(
    bytes: &mut Vec<u8>,
    kind: u32,
    [position, address, content_size, size]: [u64; 4],
) {
    /// The memory was readable, writable and executable.
    const ALL_ACCESS: u32 = 7;
    let access = if kind == SEGMENT_MEMORY {
        ALL_ACCESS
    } else {
        0
    };
    bytes.extend(kind.to_le_bytes());
    bytes.extend(access.to_le_bytes());
    bytes.extend(position.to_le_bytes());
    // The virtual address is unknown, because each process of the guest has its own.
    bytes.extend(0_u64.to_le_bytes());
    bytes.extend(address.to_le_bytes());
    bytes.extend(content_size.to_le_bytes());
    bytes.extend(size.to_le_bytes());
    // The alignment.
    bytes.extend(0_u64.to_le_bytes());
}

/// Returns the header of a file with this index.
///
/// A file without the header is invalid, so the header is written last where the output allows it.
#[must_use]
pub fn header(machine: Machine, index: &Index) -> [u8; HEADER_SIZE] {
    /// The size of the header as a field.
    const SIZE: u16 = 64;
    /// 64 bits, little-endian, version 1.
    const IDENTIFICATION: [u8; 7] = [0x7f, b'E', b'L', b'F', 2, 1, 1];
    /// The type of a core file.
    const CORE: u16 = 4;
    let mut header = Vec::with_capacity(HEADER_SIZE);
    header.extend(IDENTIFICATION);
    header.resize(16, 0);
    header.extend(CORE.to_le_bytes());
    header.extend(machine.number().to_le_bytes());
    header.extend(1_u32.to_le_bytes());
    // The entry point, which a core file does not have.
    header.extend(0_u64.to_le_bytes());
    // The table directly follows.
    header.extend(u64::from(SIZE).to_le_bytes());
    // The table of the sections and the flags.
    header.extend(0_u64.to_le_bytes());
    header.extend(0_u32.to_le_bytes());
    header.extend(SIZE.to_le_bytes());
    header.extend(SEGMENT_SIZE.to_le_bytes());
    header.extend(index.segment_count.to_le_bytes());
    header.resize(HEADER_SIZE, 0);
    let mut bytes = [0; HEADER_SIZE];
    bytes.copy_from_slice(&header);
    bytes
}
