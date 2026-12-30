//! Memory mapped from the files of a snapshot and its parents.

use kiln_memory::{GuestMemory, MemoryError};
use kiln_snapshot::MemoryChain;

use crate::pieces::{joined, pieces_with_data, positions_of};

/// The maximum number of mappings. Each costs the host some microseconds, and makes every page
/// fault slightly slower.
const MAX_PARTS: usize = 1024;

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
/// # Errors
///
/// Fails if the files cannot be examined or mapped. Some of them can be mapped in this case.
pub fn map_files(memory: &GuestMemory, files: &MemoryChain) -> Result<Mapped, MemoryError> {
    let ranges = joined(&pieces_with_data(memory, files)?);
    let positions = ranges.iter().map(|range| positions_of(memory, *range));
    let parts = positions.flat_map(|positions| files.parts(positions));
    let parts: Vec<_> = parts.take(MAX_PARTS.saturating_add(1)).collect();
    if parts.len() > MAX_PARTS {
        return Ok(Mapped::TooManyParts);
    }
    for (file, positions) in parts {
        memory.map_whole_file(file, positions)?;
    }
    for file in files.files() {
        memory.check_size_of(file)?;
    }
    Ok(Mapped::Whole)
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests;
