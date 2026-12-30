//! Memory mapped from the files of a snapshot and its parents.

use kiln_memory::{GuestMemory, HostPages, MemoryError};
use kiln_snapshot::MemoryChain;

use crate::pieces::{joined, pieces_with_data, positions_of};

/// The maximum number of mappings. Each costs the host some microseconds, and makes every page
/// fault slightly slower. Linux can load the memory lazily without mappings. macOS can only read
/// all of it instead, which takes longer than this many mappings. More of them would extend the
/// pause of the next snapshot, which copies each.
const MAX_PARTS: usize = if cfg!(target_os = "linux") {
    1024
} else {
    16_384
};

/// The result of an attempt to map the files.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mapped {
    /// The memory is mapped. The files must not change until the memory is cleared.
    Whole,
    /// The files alternate too often. The memory is still all zeros.
    TooManyParts,
}

/// Maps all data of the files, so that the host reads each page on its first access and shares it
/// between all guests. The memory must be all zeros and unused. Memory without data in the files
/// does not change, and can consist of huge pages.
///
/// Host pages with data of several files are read at once. This occurs only on macOS, whose pages
/// have 16 KiB.
///
/// # Errors
///
/// Fails if the files cannot be examined, read or mapped. The memory can then have parts of them.
pub fn map_files(memory: &GuestMemory, files: &MemoryChain) -> Result<Mapped, MemoryError> {
    let ranges = joined(&pieces_with_data(memory, files)?);
    let positions = ranges.iter().map(|range| positions_of(memory, *range));
    let parts = positions.flat_map(|positions| files.parts(positions));
    let (mut mapped, mut read) = (Vec::new(), Vec::new());
    for (file, positions) in parts {
        for (pages, positions) in memory.split_at_host_pages(positions) {
            match pages {
                HostPages::Whole => mapped.push((file, positions)),
                HostPages::Partial => read.push((file, positions)),
            }
        }
        if mapped.len() > MAX_PARTS {
            return Ok(Mapped::TooManyParts);
        }
    }
    // The memory accepts data only before the first mapping.
    memory.read_data_of_whole_files(read)?;
    memory.map_whole_files(mapped)?;
    for file in files.files() {
        memory.check_size_of(file)?;
    }
    Ok(Mapped::Whole)
}

#[cfg(test)]
mod tests;
