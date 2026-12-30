//! Layout of the `VMClock` page.
//!
//! The page can also provide the time. Kiln omits it, because the page would then need corrections
//! for as long as the VM runs, and Linux already gets the host's time from KVM.

use zerocopy::{Immutable, IntoBytes};

use crate::{IdentitySeed, PAGE_SIZE};

/// The magic number at the start of the page.
const MAGIC: [u8; 4] = *b"VCLK";

/// The version of the layout.
const VERSION: u16 = 1;

/// The counter ID "invalid", because the page does not provide the time.
const NO_COUNTER: u8 = 0xff;

/// Flag: the page contains the clone counter.
const HAS_COPY: u64 = 1 << 8;

/// Flag: the guest receives a notification when the page changes.
const NOTIFIES: u64 = 1 << 9;

/// The fields of the page. The rest of the page is zero. The fields for the time are zero too,
/// which means that the time is unknown.
#[derive(Debug, Immutable, IntoBytes)]
#[repr(C)]
pub(crate) struct ClockPage {
    /// The magic number.
    magic: [u8; 4],
    /// The size of the page.
    size: u32,
    /// The version of the layout.
    version: u16,
    /// The ID of the counter on which the time is based.
    counter: u8,
    /// The type of the time, such as UTC.
    time_type: u8,
    /// The sequence number, which changes with the contents of the page. An odd number marks an
    /// update in progress. A program that was reading the page of the previous VM sees a different
    /// number, and repeats the read.
    sequence: u32,
    /// The disruption marker. When it changes, the guest discards its calibration of the time
    /// counters.
    disruption: u64,
    /// The flags.
    flags: u64,
    /// The fields for the time.
    time: [u64; 9],
    /// The clone counter.
    copy: u64,
}

impl ClockPage {
    /// Returns the page for a seed.
    pub(crate) fn new(seed: &IdentitySeed) -> Self {
        // All bits of the seed are random, so any 31 of them are suitable.
        let [a, b, c, d, ..] = seed.sequence.to_le_bytes();
        Self {
            magic: MAGIC,
            size: u32::try_from(PAGE_SIZE).unwrap_or(0),
            version: VERSION,
            counter: NO_COUNTER,
            time_type: 0,
            sequence: u32::from_le_bytes([a, b, c, d]) & !1,
            disruption: seed.disruption,
            flags: HAS_COPY | NOTIFIES,
            time: [0; 9],
            copy: seed.copy,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::mem::offset_of;

    use super::*;

    #[test]
    fn the_fields_are_where_the_specification_has_them() {
        // The offsets are those of `vmclock-abi.h` in Linux.
        assert_eq!(offset_of!(ClockPage, counter), 10);
        assert_eq!(offset_of!(ClockPage, sequence), 12);
        assert_eq!(offset_of!(ClockPage, disruption), 16);
        assert_eq!(offset_of!(ClockPage, flags), 24);
        assert_eq!(offset_of!(ClockPage, copy), 104);
        assert_eq!(size_of::<ClockPage>(), 112);
    }

    #[test]
    fn a_page_announces_what_it_contains() {
        let page = ClockPage::new(&IdentitySeed::from_random([1; IdentitySeed::SIZE]));
        assert_eq!((&page.magic, page.version), (b"VCLK", 1));
        // The clone counter is present, the guest receives notifications, and nothing else.
        assert_eq!(page.flags, 0b11_0000_0000);
        assert_eq!((page.counter, page.time), (0xff, [0; 9]));
    }

    #[test]
    fn readers_do_not_wait_for_a_complete_page() {
        let page = ClockPage::new(&IdentitySeed::from_random([0xff; IdentitySeed::SIZE]));
        assert_eq!(page.sequence, u32::MAX - 1);
        assert_eq!(page.copy, u64::MAX);
    }
}
