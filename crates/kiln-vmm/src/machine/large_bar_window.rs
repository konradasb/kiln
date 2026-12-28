//! The guest addresses for PCI devices with large BARs.
//!
//! All BARs of virtio devices fit below 4 GiB, but a BAR of a GPU can have 128 GiB. The address of
//! a BAR is a multiple of its size, so these BARs need a large window behind the memory of the
//! guest. The firmware tables declare the window. It is therefore part of a VM from the first boot
//! on, and has room for devices that are added later.

use kiln_bus::BusRange;
use kiln_memory::GuestMemory;
use kiln_spec::VmSpec;
use serde::{Deserialize, Serialize};

use super::MachineError;

/// The largest size of the window, as a power of two: 4 TiB. This is enough for 16 GPUs with BARs
/// of 128 GiB, and the window of a guest with less memory ends at 8 TiB, which all servers can
/// address.
const LARGEST_SIZE_BITS: u32 = 42;

/// The smallest useful size of the window, as a power of two: 1 GiB.
const SMALLEST_SIZE_BITS: u32 = 30;

/// The address range for 64-bit BARs of PCI devices of the host.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LargeBarWindow {
    /// The first address.
    start: u64,
    /// The size in bytes.
    size: u64,
}

impl LargeBarWindow {
    /// Returns whether a VM with this spec needs the window: it has PCI devices of the host, or can
    /// get them later. Firmware assigns the addresses itself, and gets only 32-bit BARs.
    pub(super) fn is_needed_by(spec: &VmSpec) -> bool {
        let can_have_devices = !spec.host_devices.is_empty() || spec.lifecycle.hotplug;
        can_have_devices && spec.boot.firmware.is_none()
    }

    /// Returns the largest window behind the RAM and the hotplug memory of a guest whose physical
    /// addresses have this size. Returns `None` if there is no room.
    pub(super) fn behind(memory: &GuestMemory, address_bits: u32) -> Option<Self> {
        let pluggable = memory.pluggable().map(|pluggable| pluggable.range);
        let ranges = memory.boot_ranges().chain(pluggable);
        let ends = ranges.map(|range| range.start.as_u64().checked_add(range.size.as_u64()));
        let end = ends.collect::<Option<Vec<_>>>()?.into_iter().max()?;
        Self::behind_address(end, address_bits)
    }

    /// Returns the largest window behind an address.
    fn behind_address(end: u64, address_bits: u32) -> Option<Self> {
        let limit = 1_u64.checked_shl(address_bits).unwrap_or(u64::MAX);
        let sizes = (SMALLEST_SIZE_BITS..=LARGEST_SIZE_BITS).rev();
        sizes.map(|bits| 1_u64 << bits).find_map(|size| {
            // The addresses below 4 GiB belong to the other devices.
            let start = end.max(1 << 32).checked_next_multiple_of(size)?;
            let is_addressable = start.checked_add(size)? <= limit;
            is_addressable.then_some(Self { start, size })
        })
    }

    /// Checks that the images of the pmem devices, which follow the other memory, end before the
    /// window.
    ///
    /// # Errors
    ///
    /// Fails if they do not.
    pub(super) fn check_attached_files(&self, memory: &GuestMemory) -> Result<(), MachineError> {
        let files = memory.attached_files().into_iter().map(|file| file.range());
        let mut ends = files.map(|range| range.start.checked_add(range.size));
        if ends.all(|end| end.is_some_and(|end| end.as_u64() <= self.start)) {
            return Ok(());
        }
        Err(MachineError::WrongState {
            problem: "the images of the pmem devices are too large for a guest that can have PCI \
                      devices of the host",
        })
    }

    /// Returns the addresses.
    pub(super) fn addresses(self) -> BusRange {
        let Self { start, size } = self;
        BusRange { start, size }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the start and the size in GiB.
    fn window(end_gib: u64, address_bits: u32) -> Option<(u64, u64)> {
        let window = LargeBarWindow::behind_address(end_gib << 30, address_bits)?;
        Some((window.start >> 30, window.size >> 30))
    }

    #[test]
    fn the_window_is_behind_the_memory_and_within_the_address_size() {
        // A desktop processor, an aarch64 guest and a server.
        assert_eq!(window(1, 39), Some((256, 256)));
        assert_eq!(window(5, 40), Some((512, 512)));
        assert_eq!(window(5, 46), Some((4096, 4096)));
        assert_eq!(window(5000, 52), Some((8192, 4096)));
    }

    #[test]
    fn a_guest_with_more_memory_has_a_smaller_window() {
        assert_eq!(window(300, 39), Some((384, 128)));
        assert_eq!(window(511, 39), Some((511, 1)));
        assert_eq!(window(512, 39), None);
        assert_eq!(window(1, 32), None);
    }
}
