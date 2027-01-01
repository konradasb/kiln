//! The mapping of BARs at the addresses that the guest assigns.
//!
//! The guest can assign the same addresses to several BARs. The one that was mapped first keeps
//! them, and the next one gets them after the first one has moved.

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError};

use kiln_bus::{BusError, BusRange};
use kiln_units::GuestAddress;

use super::{BAR_COUNT, Bar, BarRanges, Entry, Function, PciBus};
use crate::Slot;

impl PciBus {
    /// Maps the BARs of a function at the addresses that the guest has assigned. The lock is held
    /// meanwhile, so that the last of several concurrent writes determines the addresses.
    pub(super) fn map(&self, slot: Slot) {
        let mut functions = self
            .functions
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(entry) = functions.get_mut(&slot) else {
            return;
        };
        let ranges = entry.function.bars();
        let starts = ranges.map(|range| range.map(|range| range.start));
        if starts == entry.mapped_at {
            return;
        }
        // All BARs that move leave their addresses first, so that two BARs can exchange them.
        let has_withdrawn = self.withdraw_bars(entry, starts);
        self.place_bars(entry, ranges);
        if has_withdrawn {
            self.place_all_bars(&mut functions);
        }
    }

    /// Unmaps the BARs of a function that are not at these addresses. Returns whether there were
    /// any.
    pub(super) fn withdraw_bars(
        &self,
        entry: &mut Entry,
        starts: [Option<u64>; BAR_COUNT],
    ) -> bool {
        let mut has_withdrawn = false;
        for (bar, (place, start)) in entry.mapped_at.iter_mut().zip(starts).enumerate() {
            if let Some(old) = place.take_if(|old| Some(*old) != start) {
                self.bars.remove(old);
                entry.function.place_bar(bar, None);
                has_withdrawn = true;
            }
        }
        has_withdrawn
    }

    /// Maps the BARs that another BAR has kept from their addresses, after one has moved.
    pub(super) fn place_all_bars(&self, functions: &mut BTreeMap<Slot, Entry>) {
        for entry in functions.values_mut() {
            let ranges = entry.function.bars();
            self.place_bars(entry, ranges);
        }
    }

    /// Maps the BARs of a function that are not mapped yet, at these addresses.
    fn place_bars(&self, entry: &mut Entry, ranges: BarRanges) {
        let Entry {
            function,
            mapped_at,
            ..
        } = entry;
        for (bar, (place, range)) in mapped_at.iter_mut().zip(ranges).enumerate() {
            // If the guest assigns overlapping ranges, the BAR that was mapped first keeps its
            // addresses.
            if place.is_none()
                && let Some(range) = range.filter(|range| self.is_in_window(*range))
                && self.insert_bar(bar, range, function).is_ok()
            {
                *place = Some(range.start);
                function.place_bar(bar, Some(GuestAddress::new(range.start)));
            }
        }
    }

    /// Returns whether a range is entirely within one of the windows.
    pub(super) fn is_in_window(&self, range: BusRange) -> bool {
        let windows = [Some(&Self::BAR_ADDRESSES), self.high_addresses.get()];
        windows.into_iter().flatten().any(|window| {
            let offset = range.start.checked_sub(window.start);
            let end = offset.and_then(|offset| offset.checked_add(range.size));
            end.is_some_and(|end| end <= window.size)
        })
    }

    /// Adds a BAR of a function to [`Self::bars`].
    fn insert_bar(
        &self,
        index: usize,
        range: BusRange,
        function: &Arc<dyn Function>,
    ) -> Result<(), BusError> {
        let function = Arc::clone(function);
        self.bars.insert(range, Arc::new(Bar { function, index }))
    }
}
