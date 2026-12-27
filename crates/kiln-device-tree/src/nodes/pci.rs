//! The host bridge of the PCI bus.

use kiln_bus::BusRange;

use super::{device, phandle};
use crate::PciAddresses;
use crate::tree::Node;

/// The type of an address range on the PCI bus: 32-bit memory without prefetching.
const MEMORY_32_BIT: u32 = 0x0200_0000;

/// The type of an address range on the PCI bus: 64-bit memory without prefetching.
const MEMORY_64_BIT: u32 = 0x0300_0000;

/// The number of requester IDs of a PCI segment.
const REQUESTER_IDS: u32 = 1 << 16;

/// Returns the node of the host bridge.
pub(super) fn host_bridge(addresses: &PciAddresses) -> Node {
    let PciAddresses {
        configuration,
        bars,
        large_bars,
    } = addresses;
    let windows = [
        (MEMORY_32_BIT, Some(bars)),
        (MEMORY_64_BIT, large_bars.as_ref()),
    ];
    let windows = windows.into_iter().filter_map(|(kind, range)| {
        let BusRange { start, size } = range?;
        // The range has the same address on the PCI bus and in the guest.
        let addresses = [start, start, size].map(|number| number.to_be_bytes());
        Some([&kind.to_be_bytes()[..], addresses.as_flattened()].concat())
    });
    device("pcie", &["pci-host-ecam-generic"], *configuration)
        .text("device_type", "pci")
        .cells("#address-cells", &[3])
        .cells("#size-cells", &[2])
        .bytes("ranges", windows.flatten().collect())
        .cells("bus-range", &[0, 0])
        .flag("dma-coherent")
        // Linux keeps the BAR addresses that Kiln has assigned.
        .cells("linux,pci-probe-only", &[1])
        // The device ID for the translation service is the requester ID.
        .cells(
            "msi-map",
            &[0, phandle::TRANSLATION_SERVICE, 0, REQUESTER_IDS],
        )
}
