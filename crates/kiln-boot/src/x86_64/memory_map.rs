//! The memory map for the guest, which corresponds to the E820 map of PC firmware.

use kiln_memory::{GuestMemory, RamRange};
use kiln_units::{ByteSize, GuestAddress};

/// The start of the region for firmware and legacy devices in the first MiB of a PC. Kernels search
/// this region for tables, and do not use it as RAM.
const FIRMWARE_START: GuestAddress = GuestAddress::new(0xa_0000);

/// The end of the region for firmware and legacy devices.
const FIRMWARE_END: GuestAddress = GuestAddress::new(0x10_0000);

/// An entry of the memory map.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct MapEntry {
    /// The address range.
    pub(super) range: RamRange,
    /// The type of the range.
    pub(super) kind: MapKind,
}

/// The type of an address range.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum MapKind {
    /// RAM for unrestricted use.
    Usable,
    /// A range that the guest must not use as RAM.
    Reserved,
}

impl MapKind {
    /// Returns the E820 number of the type.
    pub(super) fn number(self) -> u32 {
        match self {
            Self::Usable => 1,
            Self::Reserved => 2,
        }
    }
}

/// Returns the memory map at boot. The guest discovers hotplugged memory through the respective
/// device.
pub(super) fn memory_map(memory: &GuestMemory) -> Vec<MapEntry> {
    memory
        .boot_ranges()
        .flat_map(|range| {
            [
                (GuestAddress::default(), FIRMWARE_START, MapKind::Usable),
                (FIRMWARE_START, FIRMWARE_END, MapKind::Reserved),
                (FIRMWARE_END, GuestAddress::new(u64::MAX), MapKind::Usable),
            ]
            .into_iter()
            .filter_map(move |(start, end, kind)| {
                let range = overlap(range, start, end)?;
                Some(MapEntry { range, kind })
            })
        })
        .collect()
}

/// Returns the part of a range between two addresses, if there is one.
fn overlap(range: RamRange, start: GuestAddress, end: GuestAddress) -> Option<RamRange> {
    let start = start.max(range.start);
    let end = end.min(range.start.checked_add(range.size)?);
    let size = end.checked_offset_from(start)?;
    (size > ByteSize::ZERO).then_some(RamRange { start, size })
}

#[cfg(test)]
mod tests {
    use kiln_memory::{Backing, x86_64_layout};

    use super::*;

    #[test]
    fn the_map_contains_all_ram_with_a_reserved_firmware_region() {
        let layout = x86_64_layout(ByteSize::from_gib(4));
        let memory = GuestMemory::new(&layout, Backing::Memfd).unwrap();
        let map: Vec<_> = memory_map(&memory)
            .into_iter()
            .map(|entry| {
                let end = entry.range.start.checked_add(entry.range.size).unwrap();
                (entry.range.start.as_u64(), end.as_u64(), entry.kind)
            })
            .collect();
        assert_eq!(
            map,
            [
                (0, 0xa_0000, MapKind::Usable),
                (0xa_0000, 0x10_0000, MapKind::Reserved),
                (0x10_0000, 0xc000_0000, MapKind::Usable),
                (0x1_0000_0000, 0x1_4000_0000, MapKind::Usable),
            ]
        );
    }
}
