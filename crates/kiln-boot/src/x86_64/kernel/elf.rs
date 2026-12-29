//! Kernels in the ELF format, such as `vmlinux` of Linux.

mod unwritten_memory;

use std::fs::File;
use std::ops::Range;
use std::os::unix::fs::FileExt;

use kiln_memory::GuestMemory;
use kiln_units::{ByteSize, GuestAddress};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

use super::{Entry, Kernel};
use crate::BootError;
use crate::image_loading::Image;
use crate::kernel::{PlacedKernel, read_structure};
use unwritten_memory::{unwritten_memory, written_parts};

/// The signature of a 64-bit little-endian ELF file.
const IDENTIFICATION: [u8; 6] = [0x7f, b'E', b'L', b'F', 2, 1];

/// The machine number of x86-64, `EM_X86_64`.
const MACHINE_X86_64: u16 = 62;

/// The machine number of i386, `EM_386`. EDK2 declares its firmware as a program for this
/// processor, because the PVH entry point has 32-bit code.
const MACHINE_I386: u16 = 3;

/// The type of a loadable segment, `PT_LOAD`.
const SEGMENT_LOAD: u32 = 1;

/// The type of a note segment, `PT_NOTE`.
const SEGMENT_NOTE: u32 = 4;

/// The maximum number of segments. Linux has about 5. The limit also bounds the memory for the
/// parts of all segments, and the time to read the notes.
const MAXIMUM_SEGMENTS: u16 = 128;

/// The maximum size of the notes. Linux has less than 200 bytes.
const MAXIMUM_NOTES_SIZE: ByteSize = ByteSize::from_kib(64);

/// The owner of the note with the PVH entry point.
const PVH_NOTE_OWNER: &[u8] = b"Xen\0";

/// The type of the note with the PVH entry point, `XEN_ELFNOTE_PHYS32_ENTRY`.
const PVH_NOTE_TYPE: u32 = 18;

/// The ELF header, `Elf64_Ehdr`.
#[derive(Debug, FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
pub(super) struct Header {
    /// The signature, the word size and the byte order.
    identification: [u8; 16],
    /// The file type, such as a program or a library.
    object_type: u16,
    /// The processor architecture.
    machine: u16,
    /// The format version.
    version: u32,
    /// The virtual address of the entry point.
    entry: u64,
    /// The position of the program header table, which lists the segments.
    segments_position: u64,
    /// The position of the section header table.
    sections_position: u64,
    /// Processor-specific flags, unused on x86-64.
    flags: u32,
    /// The size of this header.
    own_size: u16,
    /// The size of an entry in the program header table.
    segment_size: u16,
    /// The number of segments.
    segment_count: u16,
    /// The size of an entry in the section header table.
    section_size: u16,
    /// The number of sections.
    section_count: u16,
    /// The index of the section with the section names.
    names_index: u16,
}

/// An entry of the program header table, `Elf64_Phdr`.
#[derive(Debug, FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
struct Segment {
    /// The segment type.
    kind: u32,
    /// The access permissions.
    flags: u32,
    /// The position in the file.
    position: u64,
    /// The virtual address.
    virtual_address: u64,
    /// The physical address, which is the load address.
    physical_address: u64,
    /// The size in the file.
    file_size: u64,
    /// The size in memory. The part beyond the size in the file is zero.
    memory_size: u64,
    /// The alignment of the addresses.
    alignment: u64,
}

/// Reads the ELF header of a kernel. Returns `None` if the file is not an ELF file for x86-64.
pub(super) fn read_header(file: &File) -> Result<Option<Header>, BootError> {
    read_header_for(file, &[MACHINE_X86_64])
}

/// Reads the ELF header of firmware. Returns `None` if the file is not a 64-bit ELF file for a PC.
pub(super) fn read_firmware_header(file: &File) -> Result<Option<Header>, BootError> {
    read_header_for(file, &[MACHINE_X86_64, MACHINE_I386])
}

/// Reads the ELF header. Returns `None` if the file is not a 64-bit ELF file for one of the
/// machines.
fn read_header_for(file: &File, machines: &[u16]) -> Result<Option<Header>, BootError> {
    let header: Option<Header> = read_structure(file, 0)?;
    Ok(header.filter(|header| {
        header.identification.starts_with(&IDENTIFICATION) && machines.contains(&header.machine)
    }))
}

/// Places the segments at their physical addresses.
pub(super) fn place<'file>(
    memory: &GuestMemory,
    file: &'file File,
    header: &Header,
) -> Result<Kernel<'file>, BootError> {
    if usize::from(header.segment_size) != size_of::<Segment>() {
        return Err(invalid("its program headers have an unexpected size"));
    }
    if header.segment_count > MAXIMUM_SEGMENTS {
        return Err(invalid("it has more than 128 segments"));
    }
    let unwritten = unwritten_memory(file, header)?;
    let mut images = Vec::new();
    let mut segments = Vec::new();
    let mut pvh_entry = None;
    for index in 0..u64::from(header.segment_count) {
        let position = index
            .checked_mul(header.segment_size.into())
            .and_then(|offset| header.segments_position.checked_add(offset))
            .ok_or_else(|| invalid("its program header table is out of bounds"))?;
        let segment: Segment = read_structure(file, position)?
            .ok_or_else(|| invalid("its program header table is truncated"))?;
        match segment.kind {
            SEGMENT_LOAD => {
                let start = GuestAddress::new(segment.physical_address);
                segments.push((start, segment_end(memory, &segment)?));
                for part in written_parts(&segment, &unwritten) {
                    images.push(place_part(memory, file, &segment, part)?);
                }
            }
            SEGMENT_NOTE if pvh_entry.is_none() => pvh_entry = find_pvh_entry(file, &segment)?,
            _ => {}
        }
    }
    if images.is_empty() {
        return Err(invalid("it has no loadable segment"));
    }
    segments.sort_unstable();
    if !segments.is_sorted_by(|before, after| before.1 <= after.0) {
        return Err(invalid("its segments overlap"));
    }
    let (Some(&(start, _)), Some(&(_, end))) = (segments.first(), segments.last()) else {
        return Err(invalid("it has no loadable segment"));
    };
    let entry = match pvh_entry {
        Some(address) => Entry::Pvh(address),
        None => Entry::Linux {
            address: GuestAddress::new(header.entry),
            header: None,
        },
    };
    Ok(Kernel {
        entry,
        placed: PlacedKernel { start, end, images },
    })
}

/// Returns the end address of a segment, and checks that all of the segment is RAM.
fn segment_end(memory: &GuestMemory, segment: &Segment) -> Result<GuestAddress, BootError> {
    if segment.file_size > segment.memory_size {
        return Err(invalid("a segment is larger in the file than in memory"));
    }
    let start = GuestAddress::new(segment.physical_address);
    let size = ByteSize::from_bytes(segment.memory_size);
    // The part beyond the file needs no work, because guest memory is already zeroed.
    memory.host_range(start, size)?;
    start
        .checked_add(size)
        .ok_or_else(|| invalid("a segment is out of bounds"))
}

/// Places a part of a segment. `part` contains offsets in the segment.
fn place_part<'file>(
    memory: &GuestMemory,
    file: &'file File,
    segment: &Segment,
    part: Range<u64>,
) -> Result<Image<'file>, BootError> {
    let out_of_bounds = || invalid("a segment is out of bounds");
    let offset = ByteSize::from_bytes(part.start);
    let image = Image {
        file,
        position: segment
            .position
            .checked_add(part.start)
            .ok_or_else(out_of_bounds)?,
        size: ByteSize::from_bytes(part.end.saturating_sub(part.start)),
        address: GuestAddress::new(segment.physical_address)
            .checked_add(offset)
            .ok_or_else(out_of_bounds)?,
    };
    image.check(memory)?;
    Ok(image)
}

/// Searches a note segment for the PVH entry point.
fn find_pvh_entry(file: &File, segment: &Segment) -> Result<Option<GuestAddress>, BootError> {
    let size = ByteSize::from_bytes(segment.file_size);
    if size > MAXIMUM_NOTES_SIZE {
        return Err(invalid("its notes are larger than 64 KiB"));
    }
    let mut notes = vec![0; size.as_usize()];
    file.read_exact_at(&mut notes, segment.position)
        .map_err(|source| BootError::ReadKernel { source })?;
    Ok(pvh_entry(&notes))
}

/// Returns the PVH entry point from the notes, if there is one.
fn pvh_entry(notes: &[u8]) -> Option<GuestAddress> {
    let mut rest = notes;
    loop {
        let (name_size, after) = u32::read_from_prefix(rest).ok()?;
        let (description_size, after) = u32::read_from_prefix(after).ok()?;
        let (kind, after) = u32::read_from_prefix(after).ok()?;
        let (name, after) = split_padded(after, name_size)?;
        let (description, after) = split_padded(after, description_size)?;
        if name == PVH_NOTE_OWNER && kind == PVH_NOTE_TYPE {
            // The address has 32 bits in the specification, and 64 bits in Linux.
            let (address, _) = u32::read_from_prefix(description).ok()?;
            return Some(GuestAddress::new(address.into()));
        }
        rest = after;
    }
}

/// Splits off the first `size` bytes, and removes the padding to a multiple of 4 bytes. The padding
/// may be missing at the end of the notes.
fn split_padded(bytes: &[u8], size: u32) -> Option<(&[u8], &[u8])> {
    let size = usize::try_from(size).ok()?;
    let (field, rest) = bytes.split_at_checked(size)?;
    let padding = size.checked_next_multiple_of(4)?.abs_diff(size);
    Some((field, rest.get(padding..).unwrap_or_default()))
}

/// Creates the error for a violation of the ELF format.
fn invalid(problem: &'static str) -> BootError {
    BootError::InvalidKernel { problem }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// Returns a note with padding.
    fn note(name: &[u8], kind: u32, description: &[u8]) -> Vec<u8> {
        let mut note = Vec::new();
        for number in [name.len(), description.len()] {
            note.extend(u32::try_from(number).unwrap().to_le_bytes());
        }
        note.extend(kind.to_le_bytes());
        for field in [name, description] {
            note.extend(field);
            note.resize(note.len().next_multiple_of(4), 0);
        }
        note
    }

    #[test]
    fn the_pvh_entry_is_found_among_other_notes() {
        let notes = [
            note(b"GNU\0", PVH_NOTE_TYPE, &[1; 20]),
            note(b"Xen\0", 17, &[2, 0, 0]),
            note(b"Xen\0", PVH_NOTE_TYPE, &0x02be_d770_u64.to_le_bytes()),
        ]
        .concat();
        assert_eq!(pvh_entry(&notes), Some(GuestAddress::new(0x02be_d770)));
        let (first, _) = notes.split_at(notes.len() - 24);
        assert_eq!(pvh_entry(first), None);
    }

    proptest! {
        #[test]
        fn arbitrary_notes_do_not_cause_a_panic(notes: Vec<u8>) {
            let _ = pvh_entry(&notes);
        }
    }
}
