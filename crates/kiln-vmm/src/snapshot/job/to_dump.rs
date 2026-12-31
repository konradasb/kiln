//! The write of a crash dump, as an ELF core file.
//!
//! A dump to a file uses the live copy of the memory, so the guest is paused only for the last
//! pages. The positions of the memory in the file are fixed, and zeros are holes. A stream cannot
//! have holes. It therefore contains only the parts of the memory with content, and starts with the
//! index of these parts. The start of a file has space for the index, whose registers are known
//! only after the pause.

use std::fs::File;
use std::io::{self, Write};
use std::ops::Range;
use std::os::unix::fs::FileExt;

use kiln_core_file::{
    HEADER_SIZE, Index, KERNEL_NOTE_SIZE, KERNEL_NOTE_START, MAX_RANGES, MEMORY_POSITION,
    MemoryRange, header, kernel_note, kernel_release, may_be_kernel_note,
};
use kiln_memory::{FilePlace, GuestMemory};
use kiln_snapshot::PAGE_SIZE;
use kiln_units::ByteSize;

use super::{SavedDump, SnapshotJob, not_written};
use crate::events::EventSender;
use crate::machine::MACHINE;
use crate::snapshot::stream_files::StreamOutput;
use crate::snapshot::{DumpTarget, SnapshotError, SnapshotFile};

/// The position of the index, directly after the header.
const INDEX_POSITION: u64 = 64;
const _: () = assert!(HEADER_SIZE == 64, "the index directly follows the header");

/// The smallest gap between two parts of a stream. A smaller gap is written as zeros, because each
/// part needs an entry in the index.
const MIN_GAP: u64 = 64 << 10;

impl SnapshotJob {
    /// Writes a crash dump.
    pub(super) fn write_dump(
        &self,
        target: &DumpTarget,
        events: &EventSender,
    ) -> Result<SavedDump, SnapshotError> {
        let written = match target {
            DumpTarget::File(file) => self.write_dump_to_file(file, events),
            DumpTarget::Stream { output, preamble } => {
                self.write_dump_to_stream(output, preamble, events)
            }
        };
        // A cancellation also causes an error of the output, which is not the actual reason.
        if self.is_wanted() {
            written
        } else {
            Err(SnapshotError::Interrupted)
        }
    }

    /// Writes a dump to a regular file. On return, the file is durable.
    fn write_dump_to_file(
        &self,
        file: &File,
        events: &EventSender,
    ) -> Result<SavedDump, SnapshotError> {
        let memory = &self.contents.memory;
        let place = FilePlace {
            file,
            start: MEMORY_POSITION,
        };
        self.release_guest_of_frozen_memory(events)?;
        let parts = self.memory_parts();
        let mut may_continue = self.progress(&parts, events);
        let written = if self.contents.live_copy.is_some() {
            memory.overwrite_parts_of_file(place, parts, &mut may_continue)?
        } else {
            memory.write_parts_to_file(place, parts, &mut may_continue)?
        };
        if written.is_break() {
            return Err(SnapshotError::Interrupted);
        }
        // The guest can plug and unplug memory as soon as it runs again.
        let ranges: Vec<MemoryRange> = memory
            .usable_ranges()
            .filter_map(|range| {
                let position = memory.position_in_whole_file(range.start)?;
                Some(MemoryRange {
                    address: range.start.as_u64(),
                    size: range.size.as_u64(),
                    position: position.checked_add(MEMORY_POSITION)?,
                    content_size: range.size.as_u64(),
                })
            })
            .collect();
        self.release_guest_of_shared_memory(events)?;
        // The kernel never changes its description, so the guest may already run.
        let note = find_kernel_note(memory, || self.is_wanted());
        let index = self.index_of(&ranges, note.as_deref())?;
        if end_of(&index) > MEMORY_POSITION {
            return Err(failed(io::Error::other("the registers do not fit")));
        }
        // The file is a valid dump only with the header, so the header is last.
        let written = file
            .write_all_at(index.as_bytes(), INDEX_POSITION)
            .and_then(|()| file.write_all_at(&header(MACHINE, &index), 0))
            .and_then(|()| file.sync_all());
        written.map_err(failed)?;
        Ok(description(note.as_deref()))
    }

    /// Writes a dump in one pass, while the guest is paused.
    fn write_dump_to_stream(
        &self,
        output: &File,
        preamble: &[u8],
        events: &EventSender,
    ) -> Result<SavedDump, SnapshotError> {
        let memory = &self.contents.memory;
        let note = find_kernel_note(memory, || self.is_wanted());
        let parts = joined(&self.memory_parts());
        let mut ranges = Vec::new();
        for part in &parts {
            ranges.extend(memory.parts_of_whole_file(part.clone()).map(|range| {
                let size = range.size.as_u64();
                MemoryRange {
                    address: range.start.as_u64(),
                    size,
                    position: 0,
                    content_size: size,
                }
            }));
        }
        // The size of the index does not depend on the positions.
        let end = end_of(&self.index_of(&ranges, note.as_deref())?);
        let start = end.next_multiple_of(PAGE_SIZE);
        let mut position = start;
        for range in &mut ranges {
            range.position = position;
            position = position.saturating_add(range.content_size);
        }
        let index = self.index_of(&ranges, note.as_deref())?;
        let padding = usize::try_from(start.saturating_sub(end)).unwrap_or(0);

        let output = StreamOutput::new(output, || self.is_wanted());
        let mut output = output.map_err(failed)?;
        let mut write = |bytes: &[u8]| output.write_all(bytes).map_err(failed);
        write(preamble)?;
        write(&header(MACHINE, &index))?;
        write(index.as_bytes())?;
        write(&vec![0; padding])?;
        let may_continue = self.progress(&parts, events);
        let sent = memory.read_parts_of_whole_file(parts, may_continue, |_, data| write(data))?;
        if sent.is_break() {
            return Err(SnapshotError::Interrupted);
        }
        self.release_guest(events)?;
        Ok(description(note.as_deref()))
    }

    /// Returns the index of a dump.
    fn index_of(
        &self,
        ranges: &[MemoryRange],
        note: Option<&[u8]>,
    ) -> Result<Index, SnapshotError> {
        let registers = self.contents.state.processor_registers();
        let index = Index::new(ranges, &registers, note);
        index.ok_or_else(|| failed(io::Error::other("the memory has too many separate parts")))
    }
}

/// Searches the memory for the description of the Linux kernel, which debuggers need. Ends early
/// once `is_wanted` returns false.
fn find_kernel_note(memory: &GuestMemory, is_wanted: impl Fn() -> bool) -> Option<Vec<u8>> {
    /// The number of pages between two checks for a cancellation: 256 MiB.
    const PAGES_AT_ONCE: u64 = 1 << 16;
    let mut page_count: u64 = 0;
    let mut page = vec![0; KERNEL_NOTE_SIZE];
    let parts = memory.parts_with_content().into_iter();
    for range in parts.flat_map(|part| memory.parts_of_whole_file(part)) {
        let mut left = range.size.as_u64();
        let mut address = range.start;
        while left > 0 {
            // The guest determines which addresses have content, so the pages are counted.
            if page_count.is_multiple_of(PAGES_AT_ONCE) && !is_wanted() {
                return None;
            }
            page_count = page_count.saturating_add(1);
            // The first bytes suffice for almost all pages.
            let start: Option<[u8; KERNEL_NOTE_START]> = memory.read(address).ok();
            if start.is_some_and(|start| may_be_kernel_note(&start))
                && memory.read_bytes(address, &mut page).is_ok()
                && let Some(note) = kernel_note(&page)
            {
                return Some(note.to_vec());
            }
            address = address.checked_add(ByteSize::from_bytes(PAGE_SIZE))?;
            left = left.saturating_sub(PAGE_SIZE);
        }
    }
    None
}

/// Returns the end of the index in the file.
fn end_of(index: &Index) -> u64 {
    let size = u64::try_from(index.as_bytes().len()).unwrap_or(u64::MAX);
    INDEX_POSITION.saturating_add(size)
}

/// Joins parts with small gaps between them, until their number fits into the index.
fn joined(parts: &[Range<u64>]) -> Vec<Range<u64>> {
    /// The memory has few regions, and a part that spans several of them needs an entry for each.
    const MAX_PARTS: usize = MAX_RANGES / 2;
    let mut min_gap = MIN_GAP;
    loop {
        let mut joined: Vec<Range<u64>> = Vec::new();
        for part in parts {
            match joined.last_mut() {
                Some(last) if part.start.saturating_sub(last.end) < min_gap => last.end = part.end,
                _ => joined.push(part.clone()),
            }
        }
        if joined.len() <= MAX_PARTS {
            return joined;
        }
        min_gap = min_gap.saturating_mul(2);
    }
}

/// Returns the description of a dump with this note.
fn description(note: Option<&[u8]>) -> SavedDump {
    SavedDump {
        kernel: note.and_then(kernel_release),
    }
}

/// Returns the error for a failed write.
fn failed(source: io::Error) -> SnapshotError {
    not_written(SnapshotFile::Dump)(source)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use kiln_memory::{Backing, RamRange};
    use kiln_units::GuestAddress;

    use super::*;

    #[test]
    fn the_search_for_the_kernel_can_be_cancelled_at_any_address() {
        // The content starts at such an address if the guest has not used the pages before.
        let ram = RamRange {
            start: GuestAddress::new(1 << 20),
            size: ByteSize::from_mib(2),
        };
        let memory = GuestMemory::new(&[ram], Backing::Private).unwrap();
        memory.write(ram.start, &7_u64).unwrap();
        let check_count = Cell::new(0);
        let note = find_kernel_note(&memory, || {
            check_count.set(check_count.get() + 1);
            false
        });
        assert_eq!((note, check_count.get()), (None, 1));
    }
}
