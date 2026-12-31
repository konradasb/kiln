//! Detection of padding in ELF files.
//!
//! Zero-initialised variables (`.bss`) occupy no space in the file if they are at the end of a
//! segment. In Linux, other sections follow in the same segment, so the file contains zeros as
//! padding: 5 MiB in the kernel of the lab. The section header table identifies these regions, so
//! the loader does not have to read them.

use std::fs::File;
use std::io::ErrorKind;
use std::ops::Range;
use std::os::unix::fs::FileExt;

use zerocopy::{FromBytes, FromZeros, Immutable, IntoBytes, KnownLayout};

use super::{Header, Segment};
use crate::BootError;

/// The type of a section without data in the file, `SHT_NOBITS`.
const SECTION_NO_BITS: u32 = 8;

/// The flag of a section that occupies memory at run time, `SHF_ALLOC`.
const FLAG_ALLOCATED: u64 = 1 << 1;

/// The flag of a section with thread-local variables, `SHF_TLS`.
const FLAG_THREAD_LOCAL: u64 = 1 << 10;

/// The maximum number of processed sections. Linux has about 50.
const MAXIMUM_SECTIONS: u16 = 1024;

/// An entry of the section header table, `Elf64_Shdr`.
#[derive(Debug, FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
struct Section {
    /// The offset of the name in the section with the names.
    name: u32,
    /// The section type.
    kind: u32,
    /// The flags.
    flags: u64,
    /// The virtual address.
    virtual_address: u64,
    /// The position in the file.
    position: u64,
    /// The size in memory.
    size: u64,
    /// The index of a related section.
    link: u32,
    /// Additional information, depending on the type.
    information: u32,
    /// The alignment of the address.
    alignment: u64,
    /// The size of the entries, for tables.
    entry_size: u64,
}

/// Returns the virtual addresses of the sections without data in the file, in ascending order. A
/// missing or invalid section header table is not an error. The segments alone determine the
/// content of memory, and loading the padding is only slower.
pub(super) fn unwritten_memory(file: &File, header: &Header) -> Result<Vec<Range<u64>>, BootError> {
    let mut ranges = Vec::new();
    if usize::from(header.section_size) != size_of::<Section>() {
        return Ok(ranges);
    }
    for section in sections(file, header)? {
        // Zero-initialised thread-local variables (`.tbss`) occupy no memory. The next section has
        // the same address, and its data must be loaded.
        let flags = section.flags & (FLAG_ALLOCATED | FLAG_THREAD_LOCAL);
        let is_unwritten = section.kind == SECTION_NO_BITS && flags == FLAG_ALLOCATED;
        if let Some(end) = section.virtual_address.checked_add(section.size)
            && is_unwritten
        {
            ranges.push(section.virtual_address..end);
        }
    }
    ranges.sort_by_key(|range| range.start);
    Ok(ranges)
}

/// Reads the section header table. Returns no sections if the file is too short for it.
fn sections(file: &File, header: &Header) -> Result<Vec<Section>, BootError> {
    let count = header.section_count.min(MAXIMUM_SECTIONS);
    let mut sections: Vec<_> = (0..count).map(|_| Section::new_zeroed()).collect();
    match file.read_exact_at(
        sections.as_mut_slice().as_mut_bytes(),
        header.sections_position,
    ) {
        Ok(()) => Ok(sections),
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => Ok(Vec::new()),
        Err(source) => Err(BootError::ReadKernel { source }),
    }
}

/// Returns the parts of a segment with data in the file, as offsets in the segment.
pub(super) fn written_parts(segment: &Segment, unwritten: &[Range<u64>]) -> Vec<Range<u64>> {
    let mut parts = Vec::new();
    let mut from = 0;
    for range in unwritten {
        let start = range.start.saturating_sub(segment.virtual_address);
        let end = range.end.saturating_sub(segment.virtual_address);
        // Ignore ranges that are not completely within the segment, or overlap the previous one.
        if range.start < segment.virtual_address || start < from || end > segment.file_size {
            continue;
        }
        parts.push(from..start);
        from = end;
    }
    parts.push(from..segment.file_size);
    parts.retain(|part| !part.is_empty());
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a segment of 100 bytes at the virtual address 1000.
    fn segment() -> Segment {
        Segment {
            kind: super::super::SEGMENT_LOAD,
            flags: 0,
            position: 0,
            virtual_address: 1000,
            physical_address: 0,
            file_size: 100,
            memory_size: 200,
            alignment: 1,
        }
    }

    /// Returns the start and the end of the parts of that segment.
    fn parts(unwritten: &[(u64, u64)]) -> Vec<(u64, u64)> {
        let unwritten: Vec<_> = unwritten.iter().map(|&(start, end)| start..end).collect();
        let parts = written_parts(&segment(), &unwritten).into_iter();
        parts.map(|part| (part.start, part.end)).collect()
    }

    #[test]
    fn sections_without_data_are_skipped() {
        assert_eq!(parts(&[]), [(0, 100)]);
        assert_eq!(parts(&[(1010, 1020), (1020, 1030)]), [(0, 10), (30, 100)]);
        assert_eq!(parts(&[(1000, 1010), (1090, 1100)]), [(10, 90)]);
        assert_eq!(parts(&[(1000, 1100)]), []);
    }

    #[test]
    fn sections_outside_the_segment_are_ignored() {
        // Before the segment, across its start, across its end, and after it.
        for range in [
            (0, 1000),
            (990, 1010),
            (1090, 1101),
            (1100, 1200),
            (5000, u64::MAX),
        ] {
            assert_eq!(parts(&[range]), [(0, 100)]);
        }
        // Of two overlapping sections, only the first is used.
        assert_eq!(parts(&[(1010, 1030), (1020, 1040)]), [(0, 10), (30, 100)]);
    }
}
