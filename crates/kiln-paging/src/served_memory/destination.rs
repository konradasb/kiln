//! The transfer of content from a memory server to the guest memory.

use std::fs::File;
use std::os::fd::{AsFd, BorrowedFd};

use kiln_memory::{Backing, GuestMemory, MemoryError, RamRange, WithheldMemory};
use kiln_memory_protocol::PIECE_SIZE;
use kiln_units::{ByteSize, GuestAddress};

use super::ServerError;
use crate::pieces::ranges_of;

/// The maximum number of ranges released from the middle of the withheld memory. Linux keeps a list
/// of the remaining ranges, and a process can have about 65,000.
const MAX_RELEASED: u32 = 4096;

/// The destination of the content.
#[derive(Debug)]
pub(super) enum Destination {
    /// The guest memory itself, which is unused until all content is present.
    Guest,
    /// Staging memory, from which pages or huge pages are moved to the guest memory. This wakes the
    /// waiting threads.
    Withheld {
        /// The withheld guest memory.
        withheld: WithheldMemory,
        /// The staging memory.
        staging: GuestMemory,
        /// The remaining number of ranges that can be released.
        releases_left: u32,
    },
}

impl Destination {
    /// Withholds this memory, so that an access to it blocks.
    pub(super) fn withheld(memory: &GuestMemory) -> Result<Self, MemoryError> {
        let ranges: Vec<_> = memory.regions().map(|(range, _)| range).collect();
        Ok(Self::Withheld {
            staging: GuestMemory::new(&ranges, Backing::Staging)?,
            withheld: WithheldMemory::new(memory, &ranges_of(memory))?,
            releases_left: MAX_RELEASED,
        })
    }

    /// Returns the file that is readable after an access to missing memory.
    pub(super) fn as_file(&self) -> Option<BorrowedFd<'_>> {
        match self {
            Self::Guest => None,
            Self::Withheld { withheld, .. } => Some(withheld.as_fd()),
        }
    }

    /// Returns the next address with a waiting thread, if any.
    pub(super) fn take_wanted(&self) -> Option<GuestAddress> {
        match self {
            Self::Guest => None,
            Self::Withheld { withheld, .. } => withheld.take_wanted(),
        }
    }

    /// Provides a missing range from a position in a file.
    pub(super) fn provide(
        &self,
        memory: &GuestMemory,
        range: RamRange,
        file: &File,
        position: u64,
    ) -> Result<(), MemoryError> {
        let read = |into: &GuestMemory| {
            let read = into.read_from_file(range.start, range.size, file, position);
            read.map_err(|error| match error {
                MemoryError::File { source, .. } => ServerError::Offer(source).into(),
                other => other,
            })
        };
        match self {
            Self::Guest => read(memory),
            Self::Withheld {
                withheld, staging, ..
            } => {
                // A previous attempt can have left data in the staging memory, so the complete
                // range is written.
                read(staging)?;
                withheld.provide(staging, range)
            }
        }
    }

    /// Provides a page again for a thread that waits although the page has arrived.
    pub(super) fn provide_again(&self, address: GuestAddress) -> Result<(), MemoryError> {
        match self {
            Self::Guest => Ok(()),
            Self::Withheld { withheld, .. } => withheld.provide_again(address),
        }
    }

    /// Provides zeros for a missing range.
    pub(super) fn provide_zeros(&mut self, range: RamRange) -> Result<(), MemoryError> {
        let Self::Withheld {
            withheld,
            releases_left,
            ..
        } = self
        else {
            // The memory is already zeros.
            return Ok(());
        };
        let Some([before, whole, after]) =
            around_whole_pieces(range).filter(|_| *releases_left > 0)
        else {
            return withheld.provide_zeros(range);
        };
        *releases_left = releases_left.saturating_sub(1);
        withheld.release(whole)?;
        for rest in [before, after] {
            if rest.size > ByteSize::ZERO {
                withheld.provide_zeros(rest)?;
            }
        }
        Ok(())
    }
}

/// Returns the complete huge pages of a range, with the parts before and after them, or `None` if
/// there are no complete ones.
fn around_whole_pieces(range: RamRange) -> Option<[RamRange; 3]> {
    let start = range.start.as_u64();
    let end = range.start.checked_add(range.size)?.as_u64();
    let first = start.checked_next_multiple_of(PIECE_SIZE)?;
    let last = end.checked_sub(end % PIECE_SIZE)?;
    let between = |start: u64, end: u64| {
        Some(RamRange {
            start: GuestAddress::new(start),
            size: ByteSize::from_bytes(end.checked_sub(start)?),
        })
    };
    let whole = between(first, last).filter(|whole| whole.size > ByteSize::ZERO)?;
    Some([between(start, first)?, whole, between(last, end)?])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_is_split_at_complete_pieces() {
        let around = |start: u64, end: u64| {
            let range = RamRange {
                start: GuestAddress::new(start << 12),
                size: ByteSize::from_bytes((end - start) << 12),
            };
            let parts = around_whole_pieces(range)?;
            Some(parts.map(|part| (part.start.as_u64() >> 12, part.size.as_u64() >> 12)))
        };
        assert_eq!(around(0, 512), Some([(0, 0), (0, 512), (512, 0)]));
        assert_eq!(around(1, 1025), Some([(1, 511), (512, 512), (1024, 1)]));
        assert_eq!(around(1, 1023), None);
        assert_eq!(around(0, 511), None);
        assert_eq!(around(3, 4), None);
    }
}
