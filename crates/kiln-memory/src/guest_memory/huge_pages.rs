//! Repair of the huge pages that forks have split.
//!
//! A fork shares each huge page between two processes. If one of them writes to it, Linux splits
//! the mapping of this process, and copies only 4 KiB. The small pages stay after the other process
//! has ended. The guest then runs slower, and the next fork has to copy 512 entries of the page
//! table instead of one.

use kiln_units::{ByteSize, GuestAddress};

use super::GuestMemory;
use crate::RamRange;
use crate::present_pages::PieceUse;

/// The size of a huge page.
const HUGE_PAGE: ByteSize = ByteSize::from_mib(2);

/// The result of [`GuestMemory::repair_huge_page`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Repair {
    /// The memory is a huge page again.
    Done,
    /// The memory is already a huge page that belongs only to this process.
    NotNeeded,
    /// Another process still shares the memory, or the host is using it.
    NotYet,
    /// The memory cannot become a huge page, for example because the guest has returned a part.
    Impossible,
}

impl GuestMemory {
    /// Returns the start of each huge page, in ascending order. The result is empty if the host
    /// does not provide this information, or in a forked process. Requires a previous call of
    /// [`Self::open_page_table`].
    #[must_use]
    pub fn huge_pages(&self) -> Vec<GuestAddress> {
        let Some(table) = self.shared.present.get() else {
            return Vec::new();
        };
        let mut starts = Vec::new();
        for region in &self.shared.regions {
            let Some(addresses) = region.mapping.splittable_addresses() else {
                continue;
            };
            for huge in table.huge_among(&addresses).unwrap_or_default() {
                let pages = huge.step_by(HUGE_PAGE.as_usize());
                starts.extend(pages.filter_map(|page| {
                    let offset = page.checked_sub(addresses.start)?;
                    region.range.start.checked_add(ByteSize::from_bytes(offset))
                }));
            }
        }
        starts
    }

    /// Makes a huge page from the memory at `start`, which was the start of a huge page earlier.
    /// The content does not change, and the guest can run. If the guest accesses the memory during
    /// the copy, the access waits.
    ///
    /// This never uses more memory: all pages must exist, and must belong only to this process.
    #[must_use]
    pub fn repair_huge_page(&self, start: GuestAddress) -> Repair {
        let range = RamRange {
            start,
            size: HUGE_PAGE,
        };
        let repair = self.access(range.start, range.size, |region, offset| {
            let addresses = region.mapping.splittable_addresses()?;
            let address = addresses.start.checked_add(u64::try_from(offset).ok()?)?;
            // The memory after the region belongs to another part of this process.
            if address.checked_add(HUGE_PAGE.as_u64())? > addresses.end {
                return None;
            }
            match self.shared.present.get()?.use_of(address)? {
                PieceUse::Huge => Some(Repair::NotNeeded),
                PieceUse::Shared => Some(Repair::NotYet),
                PieceUse::Other => Some(Repair::Impossible),
                PieceUse::Small => region.mapping.collapse(offset),
            }
        });
        repair.unwrap_or(Repair::Impossible)
    }
}

#[cfg(test)]
mod tests;
