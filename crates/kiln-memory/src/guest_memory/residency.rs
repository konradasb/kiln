//! The part of guest memory that the host has provided, and the allocation of the whole memory.

use std::iter;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::{self, Builder};

use kiln_units::ByteSize;

use super::GuestMemory;
use crate::mapping::Mapping;
use crate::{MemoryError, RamRange};

/// The minimum size of the memory that a thread allocates at once.
const MIN_SHARE: usize = 64 << 20;

impl GuestMemory {
    /// Returns whether the memory consists of huge pages that the host has reserved.
    #[must_use]
    pub fn has_reserved_pages(&self) -> bool {
        let mut mappings = self.shared.regions.iter().map(|region| &region.mapping);
        mappings.any(Mapping::has_reserved_pages)
    }

    /// Allocates all memory now instead of at its first use, with at most this number of threads.
    /// The content does not change.
    ///
    /// # Errors
    ///
    /// Fails if the host has too little memory.
    pub fn allocate_all(&self, max_threads: NonZeroUsize) -> Result<(), MemoryError> {
        self.allocate(max_threads, &|| true)
    }

    /// Like [`Self::allocate_all`] with one thread, but stops early once `is_wanted` returns false.
    ///
    /// # Errors
    ///
    /// Fails if the host has too little memory.
    pub fn allocate_while(
        &self,
        is_wanted: &(impl Fn() -> bool + Sync),
    ) -> Result<(), MemoryError> {
        self.allocate(NonZeroUsize::MIN, is_wanted)
    }

    /// Allocates all memory with at most this number of threads, while `is_wanted` returns true.
    fn allocate(
        &self,
        max_threads: NonZeroUsize,
        is_wanted: &(impl Fn() -> bool + Sync),
    ) -> Result<(), MemoryError> {
        // Two threads that need the same page would wait for each other.
        let page_sizes = self
            .shared
            .regions
            .iter()
            .map(|region| region.mapping.page_size());
        let share = ByteSize::from_usize(page_sizes.fold(MIN_SHARE, usize::max));
        let shares = self
            .usable_ranges()
            .flat_map(|range| shares_of(range, share));
        let shares: Vec<_> = shares.collect();
        let next = AtomicUsize::new(0);
        let allocate = || {
            while let Some(share) = shares.get(next.fetch_add(1, Ordering::Relaxed)) {
                if !is_wanted() {
                    break;
                }
                self.touch(*share)?;
            }
            Ok(())
        };
        thread::scope(|scope| {
            let helpers = 1..max_threads.get().min(shares.len());
            // Without a helper, the other threads do its work.
            let helpers: Vec<_> = helpers
                .map_while(|_| Builder::new().spawn_scoped(scope, allocate).ok())
                .collect();
            let mut results = vec![allocate()];
            results.extend(helpers.into_iter().filter_map(|helper| helper.join().ok()));
            results.into_iter().collect()
        })
    }

    /// Returns the whole pages of a range that the guest does not use to the host, like
    /// [`Self::forget`], and returns the size of the memory that the host regains. The guest and
    /// all devices must be at rest.
    ///
    /// A host that keeps the content of freed pages until it needs memory finds zeros in them, so
    /// that [`Self::write_to_file`] omits them.
    ///
    /// # Errors
    ///
    /// Fails if the range is not in RAM, or the host refuses.
    pub fn reclaim(&self, range: RamRange) -> Result<ByteSize, MemoryError> {
        let size = self.access(range.start, range.size, |region, offset| {
            region.mapping.reclaim(offset, range.size.as_usize())
        })?;
        size.map_err(|source| MemoryError::Host {
            action: "reclaim",
            size: range.size,
            source,
        })
    }

    /// Returns the size of the pages of a range that the host has provided. The range must consist
    /// of whole pages.
    ///
    /// For memory that is mapped from a snapshot, this includes pages that are only in the page
    /// cache of the host.
    ///
    /// # Errors
    ///
    /// Fails if the range is not in RAM, or the host refuses.
    #[cfg(test)]
    pub(crate) fn resident_size(&self, range: RamRange) -> Result<ByteSize, MemoryError> {
        let size = self.access(range.start, range.size, |region, offset| {
            region.mapping.resident_size(offset, range.size.as_usize())
        })?;
        size.map_err(|source| MemoryError::Host {
            action: "count the resident pages of",
            size: range.size,
            source,
        })
    }
}

/// Divides a range into parts of this size for the threads.
fn shares_of(range: RamRange, share: ByteSize) -> impl Iterator<Item = RamRange> {
    let mut rest = Some(range);
    iter::from_fn(move || {
        let current = rest?;
        let size = current.size.min(share);
        rest = current
            .size
            .checked_sub(size)
            .filter(|size| *size > ByteSize::ZERO)
            .and_then(|left| {
                Some(RamRange {
                    start: current.start.checked_add(size)?,
                    size: left,
                })
            });
        Some(RamRange {
            start: current.start,
            size,
        })
    })
}

#[cfg(test)]
mod tests;
