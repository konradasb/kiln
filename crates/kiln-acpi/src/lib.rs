//! ACPI tables that describe the virtual hardware to the guest.
//!
//! A guest discovers the devices on the PCI bus itself. The tables describe everything else: the
//! vCPUs, the interrupt controller, the addresses of the PCI bus, the platform devices, the power
//! button, the VM identity, and the method for reset and power-off. Kiln has none of the power
//! management registers of a PC, so the tables declare a hardware-reduced ACPI platform.
//!
//! The tables are supported for x86-64 and aarch64. The crate does not depend on the architecture
//! of the host, so that its tests run everywhere.
#![forbid(unsafe_code)]
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]

mod aml;
mod cache_topology;
mod error;
mod fixed;
mod interrupts;
mod message_routing;
mod namespace;
mod pci;
mod processors;
mod resources;
mod root;
mod slots;
mod table;
mod table_area;
mod timer;

use kiln_bus::BusRange;
use kiln_cpu_caches::CacheLevel;
use kiln_memory::{GuestMemory, RamRange};
use kiln_units::{ByteSize, GuestAddress};

pub use error::AcpiError;
pub use processors::ProcessorHotplug;
pub use slots::SlotRegisters;

use table_area::TableArea;

/// The virtual hardware that the tables describe.
#[derive(Clone, Debug)]
pub struct Platform {
    /// The hardware that differs between the architectures.
    pub architecture: Architecture,
    /// The addresses of the PCI bus.
    pub pci: PciAddresses,
    /// The other platform devices.
    pub devices: Vec<PlatformDevice>,
    /// The edge-triggered interrupt of the power button.
    pub power_button: u32,
    /// The addresses of the VM identity.
    pub identity: IdentityAddresses,
    /// The registers for the hotplug of PCI devices, if the VM supports it. The guest then has a
    /// device for each PCI slot, which Linux reports in one line of the kernel log.
    pub slots: Option<SlotRegisters>,
    /// The interrupt pins of PCI devices. Devices that use only messages are not in the list.
    pub pins: Vec<PinRoute>,
    /// The hotplug of vCPUs, if the machine supports it.
    pub processors: Option<ProcessorHotplug>,
}

impl Platform {
    /// Returns the platform with this number of usable vCPUs at boot. Has no effect without hotplug
    /// of vCPUs.
    #[must_use]
    pub fn with_usable_vcpus(mut self, count: u32) -> Self {
        if let Some(hotplug) = &mut self.processors {
            hotplug.usable_at_boot = count;
        }
        self
    }
}

/// The hardware that differs between the architectures.
#[derive(Clone, Debug)]
pub enum Architecture {
    /// The hardware of a PC.
    X86_64(PcHardware),
    /// The hardware of an Arm server, whose firmware interface PSCI resets the VM and powers it
    /// off.
    Aarch64(ArmHardware),
}

/// The processors, the interrupt controller and the power control of a PC.
#[derive(Clone, Debug)]
pub struct PcHardware {
    /// The number of vCPUs. The local APIC ID of a vCPU is its index.
    pub vcpu_count: u32,
    /// The address of the I/O APIC, whose pins are the interrupts from 0.
    pub io_apic: u64,
    /// The port that resets the VM.
    pub reset: ResetPort,
    /// The ports that power the VM off.
    pub power: PowerPorts,
}

/// The processors and the interrupt controller of an Arm server.
#[derive(Clone, Debug)]
pub struct ArmHardware {
    /// The affinity of each vCPU: the value of its register `MPIDR_EL1`.
    pub vcpus: Vec<u64>,
    /// The levels of the CPU caches, starting with the first. The list is empty if they are
    /// unknown.
    pub caches: Vec<CacheLevel>,
    /// The interrupt controller. The interrupts of devices are its interrupt IDs, from 32.
    pub interrupt_controller: GicAddresses,
}

/// The addresses of a `GICv3`.
#[derive(Clone, Copy, Debug)]
pub struct GicAddresses {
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
    /// An interrupt translation service (ITS), whose registers start at this address.
    TranslationService {
        /// The address.
        start: u64,
    },
    /// A `GICv2m` frame.
    Frame {
        /// The address of its registers.
        start: u64,
        /// The interrupt ID of the first interrupt for messages.
        first_interrupt: u16,
        /// The number of these interrupts.
        interrupt_count: u16,
    },
}

/// The addresses and the interrupt of the VM identity.
#[derive(Clone, Copy, Debug)]
pub struct IdentityAddresses {
    /// The page of `VMClock`.
    pub clock: BusRange,
    /// The VM generation ID (`VMGenID`).
    pub generation: BusRange,
    /// The edge-triggered interrupt that signals a change of both.
    pub interrupt: u32,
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

/// The connection of the interrupt pin INTA of a PCI device.
#[derive(Clone, Copy, Debug)]
pub struct PinRoute {
    /// The slot of the device.
    pub slot: u8,
    /// The level-triggered interrupt.
    pub interrupt: u32,
}

/// A platform device.
#[derive(Clone, Copy, Debug)]
pub struct PlatformDevice {
    /// The name in the ACPI namespace: four uppercase letters or digits.
    pub name: &'static str,
    /// The hardware ID to which drivers bind, such as `PNP0501`.
    pub hardware_id: &'static str,
    /// The registers.
    pub registers: Registers,
    /// The edge-triggered interrupt, if the device has one.
    pub interrupt: Option<u32>,
}

/// The location of the registers of a device.
#[derive(Clone, Copy, Debug)]
pub enum Registers {
    /// I/O ports, which only x86-64 has.
    Ports(BusRange),
    /// Memory addresses below 4 GiB.
    Memory(BusRange),
}

/// An I/O port that resets the VM when the guest writes a value to it.
#[derive(Clone, Copy, Debug)]
pub struct ResetPort {
    /// The port.
    pub port: u64,
    /// The value.
    pub value: u8,
}

/// The I/O ports of the ACPI sleep registers. Kiln supports only the power-off state.
#[derive(Clone, Copy, Debug)]
pub struct PowerPorts {
    /// The sleep control register, which selects the state.
    pub control: u64,
    /// The sleep status register, which reports a wake-up.
    pub status: u64,
    /// The value that selects the power-off state.
    pub off: u8,
}

/// The memory for the tables on a PC, which is the location that PC firmware uses. Kernels do not
/// use this part of the first MiB as RAM. A kernel that does not receive the address of the root
/// pointer searches for it from the start of this range, in steps of 16 bytes.
pub const PC_AREA: RamRange = RamRange {
    start: GuestAddress::new(0xe_0000),
    size: ByteSize::from_kib(128),
};

/// Writes the tables to `area` in guest memory, and returns the address of the root pointer, which
/// is the start of the area.
///
/// # Errors
///
/// Fails if the tables cannot represent the address of a device, the number of vCPUs is too large,
/// or the guest has too little memory.
pub fn write(
    memory: &GuestMemory,
    area: RamRange,
    platform: &Platform,
) -> Result<GuestAddress, AcpiError> {
    let mut area = TableArea::new(memory, area);
    let namespace = area.add(&namespace::table(platform)?)?;
    let mut tables = vec![
        fixed::table(namespace, &platform.architecture)?,
        interrupts::table(platform)?,
        pci::table(platform.pci.configuration)?,
    ];
    if let Architecture::Aarch64(hardware) = &platform.architecture {
        tables.push(timer::table()?);
        // Linux finds a `GICv2m` frame without the table.
        let controller = hardware.interrupt_controller.message_controller;
        if matches!(controller, MessageController::TranslationService { .. }) {
            tables.push(message_routing::table()?);
        }
        tables.extend(cache_topology::table(hardware)?);
    }
    let addresses = tables
        .iter()
        .map(|table| area.add(table))
        .collect::<Result<Vec<_>, _>>()?;
    let list = area.add(&root::list(&addresses)?)?;
    area.set_root(&root::pointer(list))
}

#[cfg(test)]
mod tests;
