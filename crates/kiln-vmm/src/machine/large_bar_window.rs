//! The guest addresses for PCI devices with large BARs.
//!
//! All BARs of virtio devices fit below 4 GiB, but a BAR of a GPU can have 128 GiB. The address of
//! a BAR is a multiple of its size, so these BARs need a large window behind the memory of the
//! guest. The firmware tables declare the window. It is therefore part of a VM from the first boot
//! on, and has room for devices that are added later.
//!
//! EDK2 does not read these tables. It assigns 64-bit BARs from the end of the RAM on, so the
//! window of a VM with firmware starts exactly there (decision 0252).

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

/// The end of the addresses that belong to the other devices: 4 GiB.
const DEVICES_END: u64 = 1 << 32;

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
    /// get them later.
    ///
    /// With firmware, nothing else may be behind the RAM, because EDK2 would assign the same
    /// addresses to BARs. Without the window, all BARs of such a VM have 32 bits.
    pub(super) fn is_needed_by(spec: &VmSpec) -> bool {
        let has_devices = !spec.host_devices.is_empty();
        let has_hotplug = spec.lifecycle.hotplug;
        if spec.boot.firmware.is_none() {
            return has_devices || has_hotplug;
        }
        // Hotplug includes pmem devices, whose images are also behind the RAM.
        let is_ram_last =
            spec.memory.room_to_grow().is_none() && spec.pmem.is_empty() && !has_hotplug;
        has_devices && is_ram_last
    }

    /// Returns the largest window for a guest with this spec and this memory, whose physical
    /// addresses have this size. Returns `None` if there is no room.
    pub(super) fn of_guest(spec: &VmSpec, memory: &GuestMemory, address_bits: u32) -> Option<Self> {
        let end = end_of_ram(memory)?;
        if spec.boot.firmware.is_some() {
            Self::directly_behind(end, address_bits)
        } else {
            Self::aligned_behind(end, address_bits)
        }
    }

    /// Returns the largest window behind an address whose start is a multiple of its size. A BAR of
    /// the same size fits into it.
    fn aligned_behind(end: u64, address_bits: u32) -> Option<Self> {
        let limit = address_limit(address_bits);
        let sizes = (SMALLEST_SIZE_BITS..=LARGEST_SIZE_BITS).rev();
        sizes.map(|bits| 1_u64 << bits).find_map(|size| {
            let start = end.max(DEVICES_END).checked_next_multiple_of(size)?;
            let is_addressable = start.checked_add(size)? <= limit;
            is_addressable.then_some(Self { start, size })
        })
    }

    /// Returns the largest window that starts at the end of the RAM, where EDK2 assigns the first
    /// BAR.
    fn directly_behind(end: u64, address_bits: u32) -> Option<Self> {
        let start = end.max(DEVICES_END);
        let room = address_limit(address_bits).checked_sub(start)?;
        let size = room.min(1 << LARGEST_SIZE_BITS);
        (size >= 1 << SMALLEST_SIZE_BITS).then_some(Self { start, size })
    }

    /// Checks the window in an untrusted state. No released version writes a window that is not
    /// behind all of the memory.
    ///
    /// # Errors
    ///
    /// Fails if the window overlaps the addresses of the RAM, the hotplug memory, the images of the
    /// pmem devices, or the devices below 4 GiB.
    pub(super) fn check_saved(&self, memory: &GuestMemory) -> Result<(), MachineError> {
        if end_of_ram(memory).is_none_or(|end| self.start < end.max(DEVICES_END)) {
            return Err(MachineError::WrongState {
                problem: "the addresses for large BARs are not behind the guest memory",
            });
        }
        self.check_attached_files(memory)
    }

    /// Checks that the images of the pmem devices, which follow the other memory, end before the
    /// window. A later device of the host would otherwise get the same addresses.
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
        Err(MachineError::ImagesTooLarge)
    }

    /// Returns the addresses.
    pub(super) fn addresses(self) -> BusRange {
        let Self { start, size } = self;
        BusRange { start, size }
    }
}

/// Returns the end of the RAM, with the whole range for hotplug memory.
fn end_of_ram(memory: &GuestMemory) -> Option<u64> {
    let pluggable = memory.pluggable().map(|pluggable| pluggable.range);
    let ranges = memory.boot_ranges().chain(pluggable);
    let ends = ranges.map(|range| range.start.as_u64().checked_add(range.size.as_u64()));
    ends.collect::<Option<Vec<_>>>()?.into_iter().max()
}

/// Returns the end of the physical addresses of a guest.
fn address_limit(address_bits: u32) -> u64 {
    1_u64.checked_shl(address_bits).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use kiln_spec::HostDeviceSpec;
    use kiln_units::ByteSize;
    use serde_json::json;

    use super::*;

    /// Returns the start and the size in GiB.
    fn in_gib(window: LargeBarWindow) -> (u64, u64) {
        (window.start >> 30, window.size >> 30)
    }

    /// Returns the window of a guest without firmware.
    fn window(end_gib: u64, address_bits: u32) -> Option<(u64, u64)> {
        LargeBarWindow::aligned_behind(end_gib << 30, address_bits).map(in_gib)
    }

    /// Returns the window of a guest with firmware.
    fn window_with_firmware(end_gib: u64, address_bits: u32) -> Option<(u64, u64)> {
        LargeBarWindow::directly_behind(end_gib << 30, address_bits).map(in_gib)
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

    #[test]
    fn the_window_of_a_guest_with_firmware_starts_at_the_end_of_the_ram() {
        assert_eq!(window_with_firmware(1, 39), Some((4, 508)));
        assert_eq!(window_with_firmware(5, 39), Some((5, 507)));
        assert_eq!(window_with_firmware(5, 46), Some((5, 4096)));
        assert_eq!(window_with_firmware(511, 39), Some((511, 1)));
        assert_eq!(window_with_firmware(512, 39), None);
        assert_eq!(window_with_firmware(1, 32), None);
        assert_eq!(window_with_firmware(1000, 39), None);
    }

    #[test]
    fn firmware_gets_a_window_only_if_the_ram_is_the_last_memory() {
        let mut direct = VmSpec::default();
        assert!(!LargeBarWindow::is_needed_by(&direct));
        direct.lifecycle.hotplug = true;
        assert!(LargeBarWindow::is_needed_by(&direct));

        let mut spec = VmSpec::default();
        spec.boot.firmware = Some(PathBuf::from("/firmware"));
        assert!(!LargeBarWindow::is_needed_by(&spec));
        spec.host_devices.push(HostDeviceSpec {
            id: None,
            address: "0000:01:00.0".parse().unwrap(),
        });
        assert!(LargeBarWindow::is_needed_by(&spec));
        let with = |change: fn(&mut VmSpec)| {
            let mut spec = spec.clone();
            change(&mut spec);
            spec
        };
        let others = [
            with(|spec| spec.lifecycle.hotplug = true),
            with(|spec| spec.memory.max = Some(ByteSize::from_gib(64))),
            with(|spec| {
                let pmem = json!({ "path": "/image" });
                spec.pmem.push(serde_json::from_value(pmem).unwrap());
            }),
        ];
        for mut spec in others {
            assert!(!LargeBarWindow::is_needed_by(&spec), "{spec:?}");
            spec.boot.firmware = None;
            assert!(LargeBarWindow::is_needed_by(&spec), "{spec:?}");
        }
    }
}
