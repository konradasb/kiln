//! Proofs about the addresses of BARs, which the guest chooses.

use std::mem::ManuallyDrop;

use super::*;

impl PciBus {
    /// Returns a bus without a host bridge, whose map of functions would be too large for the
    /// verifier.
    pub(crate) fn without_functions() -> Self {
        Self {
            functions: RwLock::default(),
            bars: Bus::default(),
            memory_controller: None,
            empty_slot_pages: Mutex::default(),
            high_addresses: OnceLock::new(),
        }
    }
}

impl ConfigurationAddress {
    /// Returns the slot and the offset in the configuration space.
    pub(crate) fn parts(self) -> (Slot, u64) {
        (self.slot, self.offset as u64)
    }
}

/// A BAR is accepted only if all of its addresses are in the same window. No address of a BAR can
/// therefore be that of RAM or of another device of the platform.
#[kani::proof]
#[kani::unwind(4)]
fn an_accepted_bar_is_entirely_in_a_window() {
    let bus = ManuallyDrop::new(PciBus::without_functions());
    let any_range = || BusRange {
        start: kani::any(),
        size: kani::any(),
    };
    let above_ram = any_range();
    if kani::any() {
        bus.high_addresses.set(above_ram).unwrap();
    }
    let bar = any_range();
    // The sums of 128 bits cannot overflow.
    let is_inside = |window: &BusRange| {
        let end = |range: &BusRange| u128::from(range.start) + u128::from(range.size);
        window.start <= bar.start && end(&bar) <= end(window)
    };

    let is_in_high_window = bus.high_addresses.get().is_some_and(is_inside);
    let is_expected = is_inside(&PciBus::BAR_ADDRESSES) || is_in_high_window;
    assert_eq!(bus.is_in_window(bar), is_expected);
    kani::cover!(is_in_high_window && bar.size > 0, "a BAR above the RAM");
    kani::cover!(!is_expected, "a refused BAR");
}
