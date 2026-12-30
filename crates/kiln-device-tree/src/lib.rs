//! Flattened device tree that describes the virtual hardware to an aarch64 guest.
//!
//! On aarch64, Linux finds its hardware in a device tree, whose address it receives from the boot
//! loader. The tree has the same purpose as the ACPI tables on x86-64, and also contains the kernel
//! command line and the address of the initramfs. A guest discovers the devices on the PCI bus
//! itself. The tree describes everything else.
//!
//! A machine with ACPI tables has a tree that contains only the boot parameters, with the address
//! of the EFI system table.
//!
//! The crate does not depend on the architecture of the host, so that its tests run everywhere.
#![forbid(unsafe_code)]
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]

mod blob;
mod error;
mod nodes;
mod tree;

use kiln_bus::BusRange;
use kiln_cpu_caches::CacheLevel;
use kiln_efi::EfiParameters;
use kiln_memory::RamRange;

pub use error::DeviceTreeError;

/// The source from which the guest learns its hardware.
#[derive(Clone, Copy, Debug)]
pub enum Hardware<'a> {
    /// The device tree describes the hardware, with the RAM at boot.
    DeviceTree {
        /// The platform devices.
        platform: &'a Platform,
        /// The RAM at boot.
        memory: &'a [RamRange],
    },
    /// ACPI tables describe the hardware. The guest finds them and the RAM through EFI.
    Efi(EfiParameters),
}

/// The virtual hardware that the device tree describes. All interrupts are shared interrupts of the
/// GIC, numbered from 0, and edge-triggered.
#[derive(Clone, Debug)]
pub struct Platform {
    /// The affinity of each vCPU: the value of its register `MPIDR_EL1`.
    pub vcpus: Vec<u64>,
    /// The levels of the caches, starting with the first. The list is empty if they are unknown.
    pub caches: Vec<CacheLevel>,
    /// The interrupt controller.
    pub interrupt_controller: InterruptControllerAddresses,
    /// The addresses of the PCI bus.
    pub pci: PciAddresses,
    /// The serial port, a 16550A.
    pub serial_port: InterruptingDevice,
    /// The real-time clock, a PL031.
    pub clock: BusRange,
    /// The GPIO controller of the power button.
    pub power_button: PowerButton,
    /// The device through which the guest reports a kernel panic (`pvpanic`).
    pub panic_device: BusRange,
    /// The VM identity.
    pub identity: IdentityAddresses,
}

/// The addresses of a `GICv3`.
#[derive(Clone, Copy, Debug)]
pub struct InterruptControllerAddresses {
    /// The distributor.
    pub distributor: BusRange,
    /// The redistributors of all vCPUs.
    pub redistributors: BusRange,
    /// The part that receives message-signalled interrupts.
    pub message_controller: MessageController,
}

/// The part of the interrupt controller that receives message-signalled interrupts.
#[derive(Clone, Copy, Debug)]
pub enum MessageController {
    /// An interrupt translation service (ITS) with these registers.
    TranslationService(BusRange),
    /// A `GICv2m` frame.
    Frame {
        /// The registers.
        registers: BusRange,
        /// The interrupt ID of the first interrupt for messages.
        first_interrupt: u16,
        /// The number of these interrupts.
        interrupt_count: u16,
    },
}

/// The addresses of the PCI bus.
#[derive(Clone, Copy, Debug)]
pub struct PciAddresses {
    /// The configuration spaces, 1 MiB for each bus.
    pub configuration: BusRange,
    /// The address range available for BARs, below 4 GiB.
    pub bars: BusRange,
    /// The address range for 64-bit BARs above the RAM, if there is one.
    pub large_bars: Option<BusRange>,
}

/// A device with registers and one interrupt.
#[derive(Clone, Copy, Debug)]
pub struct InterruptingDevice {
    /// The registers.
    pub registers: BusRange,
    /// The interrupt.
    pub interrupt: u32,
}

/// The power button: a line of a GPIO controller, a PL061.
#[derive(Clone, Copy, Debug)]
pub struct PowerButton {
    /// The GPIO controller.
    pub controller: InterruptingDevice,
    /// The number of the line.
    pub line: u32,
}

/// The addresses and the interrupt of the VM identity.
#[derive(Clone, Copy, Debug)]
pub struct IdentityAddresses {
    /// The page of `VMClock`.
    pub clock: BusRange,
    /// The VM generation ID (`VMGenID`).
    pub generation: BusRange,
    /// The interrupt that signals a change of both.
    pub interrupt: u32,
}

/// The parameters of a boot.
#[derive(Clone, Copy, Debug)]
pub struct BootParameters<'a> {
    /// The kernel command line, without zero bytes.
    pub arguments: &'a str,
    /// The range of the initramfs, if there is one.
    pub initramfs: Option<RamRange>,
    /// Random bytes for the random number generator of the guest. Linux erases them from the tree.
    pub random_seed: [u8; 32],
}

/// Returns the device tree in the flattened format (version 17), which has to be aligned to 8 bytes
/// in guest memory.
///
/// # Errors
///
/// Fails if the tree exceeds the 2 MiB that Linux permits.
pub fn encode(
    hardware: Hardware<'_>,
    parameters: &BootParameters<'_>,
) -> Result<Vec<u8>, DeviceTreeError> {
    blob::encode(&nodes::root(hardware, parameters))
}

#[cfg(test)]
mod tests;
