//! The nodes of the device tree. Their names and properties are defined by the device tree bindings
//! of Linux (`Documentation/devicetree/bindings`).

mod caches;
mod interrupts;
mod pci;
mod platform_devices;
mod processors;

use kiln_bus::BusRange;
use kiln_efi::EfiParameters;
use kiln_memory::RamRange;

use crate::tree::Node;
use crate::{BootParameters, Hardware, Platform};

/// The numbers by which nodes refer to each other.
mod phandle {
    /// The interrupt controller.
    pub(super) const INTERRUPT_CONTROLLER: u32 = 1;
    /// The part of the interrupt controller that receives messages.
    pub(super) const MESSAGE_CONTROLLER: u32 = 2;
    /// The clock signal of the platform devices.
    pub(super) const CLOCK_SIGNAL: u32 = 3;
    /// The GPIO controller.
    pub(super) const GPIO_CONTROLLER: u32 = 4;
    /// The first cache. All larger numbers belong to caches.
    pub(super) const FIRST_CACHE: u32 = 5;
}

/// Returns the root node.
pub(crate) fn root(hardware: Hardware<'_>, parameters: &BootParameters<'_>) -> Node {
    let root = Node::new("")
        .text("compatible", "linux,dummy-virt")
        .text("model", "Kiln")
        .cells("#address-cells", &[2])
        .cells("#size-cells", &[2]);
    let chosen = chosen(parameters);
    match hardware {
        Hardware::DeviceTree { platform, memory } => describe(root, chosen, platform, memory),
        // Linux uses ACPI tables only if the tree has no other nodes.
        Hardware::Efi(efi) => root.child(refer_to_efi(chosen, &efi)),
    }
}

/// Adds the description of the hardware to the root node.
fn describe(root: Node, chosen: Node, platform: &Platform, memory: &[RamRange]) -> Node {
    let console = platform_devices::serial_port_name(platform);
    let chosen = chosen.text("stdout-path", &format!("/{console}"));
    let root = root
        .cells("interrupt-parent", &[phandle::INTERRUPT_CONTROLLER])
        .child(chosen)
        .child(memory_node(memory))
        .child(processors::processors(platform))
        .child(processors::firmware())
        .child(processors::hypervisor())
        .child(processors::timer())
        .child(interrupts::controller(&platform.interrupt_controller))
        .child(pci::host_bridge(&platform.pci));
    platform_devices::all(platform)
        .into_iter()
        .fold(root, Node::child)
}

/// Returns the node with the boot parameters.
fn chosen(parameters: &BootParameters<'_>) -> Node {
    let node = Node::new("chosen")
        .text("bootargs", parameters.arguments)
        .bytes("rng-seed", parameters.random_seed.to_vec());
    let Some(initramfs) = parameters.initramfs else {
        return node;
    };
    let start = initramfs.start.as_u64();
    let end = start.saturating_add(initramfs.size.as_u64());
    node.numbers("linux,initrd-start", &[start])
        .numbers("linux,initrd-end", &[end])
}

/// The value of `linux,uefi-secure-boot` for firmware without Secure Boot
/// (`efi_secureboot_mode_disabled` in Linux).
const SECURE_BOOT_DISABLED: u32 = 2;

/// Adds the addresses of the EFI tables to the node with the boot parameters. The properties are
/// those that the EFI stub of Linux adds (`Documentation/arch/arm/uefi.rst`).
///
/// `linux,uefi-secure-boot` exists only in a patch of Debian and Ubuntu. Their kernels ignore all
/// EFI tables without this property, and then find no RAM. Other kernels ignore the property.
fn refer_to_efi(chosen: Node, efi: &EfiParameters) -> Node {
    let map = efi.memory_map;
    chosen
        .numbers("linux,uefi-system-table", &[efi.system_table.as_u64()])
        .numbers("linux,uefi-mmap-start", &[map.start.as_u64()])
        .numbers("linux,uefi-mmap-size", &[map.size.as_u64()])
        .cells("linux,uefi-mmap-desc-size", &[efi.descriptor_size])
        .cells("linux,uefi-mmap-desc-ver", &[efi.descriptor_version])
        .cells("linux,uefi-secure-boot", &[SECURE_BOOT_DISABLED])
}

/// Returns the node with the RAM.
fn memory_node(ranges: &[RamRange]) -> Node {
    let first = ranges.first().map_or(0, |range| range.start.as_u64());
    let numbers = ranges
        .iter()
        .flat_map(|range| [range.start.as_u64(), range.size.as_u64()]);
    Node::at("memory", first)
        .text("device_type", "memory")
        .numbers("reg", &numbers.collect::<Vec<_>>())
}

/// Returns a node for a device with registers.
fn device(name: &str, compatible: &[&str], registers: BusRange) -> Node {
    Node::at(name, registers.start)
        .texts("compatible", compatible)
        .numbers("reg", &[registers.start, registers.size])
}
