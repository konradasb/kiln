//! The description of the x86-64 machine for its firmware tables: ACPI and the MP table.

use kiln_acpi::{
    Architecture, IdentityAddresses, PC_AREA, PcHardware, PciAddresses, PinRoute, Platform,
    PlatformDevice, PowerPorts, ProcessorHotplug, Registers, ResetPort, SlotRegisters,
};
use kiln_boot::{BootPlan, FirmwareTables, PreparedGuest, Processors, ResetRegister};
use kiln_bus::BusRange;
use kiln_devices::{
    Clock, KeyboardController, PanicDevice, PowerControl, ProcessorController, Serial,
    SlotController,
};
use kiln_hypervisor::Hypervisor;
use kiln_identity::Identity;
use kiln_interrupts::IoApic;
use kiln_memory::GuestMemory;
use kiln_pci::{ConfigurationMemory, PciBus, Slot};
use kiln_spec::VmSpec;

use crate::machine::MachineError;

/// The interrupt of the power button. A PC has no standard device on this pin, and the I/O APIC of
/// Kiln has only few pins.
pub(super) const POWER_BUTTON_INTERRUPT: u32 = 5;

/// The interrupt that signals a new identity of the machine. On a PC, it belongs to the floppy disk
/// controller.
pub(super) const IDENTITY_INTERRUPT: u32 = 6;

/// The interrupt for events of PCI slots. On a PC, it belongs to the parallel port.
pub(super) const SLOT_INTERRUPT: u32 = 7;

/// The interrupt for events of vCPUs. On a PC, it belongs to the second serial port.
pub(super) const PROCESSOR_INTERRUPT: u32 = 3;

/// The port that resets the VM.
const RESET: ResetPort = ResetPort {
    port: KeyboardController::PORTS.start,
    value: KeyboardController::RESET,
};

/// The firmware tables of a machine.
pub(in crate::machine) struct Firmware {
    /// The contents of the ACPI tables.
    platform: Platform,
}

impl Firmware {
    /// Returns the tables for a machine with this spec and these addresses for large BARs. They are
    /// the same for all hypervisors.
    pub(in crate::machine) fn new(
        spec: &VmSpec,
        large_bars: Option<BusRange>,
        _hypervisor: &dyn Hypervisor,
    ) -> Self {
        let machine = platform(spec.cpu.possible());
        let slots = SlotRegisters {
            registers: Registers::Ports(SlotController::PORTS),
            interrupt: SLOT_INTERRUPT,
        };
        let ports = ProcessorController::at(ProcessorController::FIRST_PORT, spec.cpu.possible());
        let processors = ProcessorHotplug {
            registers: Registers::Ports(ports),
            interrupt: PROCESSOR_INTERRUPT,
            usable_at_boot: spec.cpu.count,
        };
        let slots_with_pins = (!spec.host_devices.is_empty()).then(Slot::all);
        let pins = slots_with_pins.into_iter().flatten().map(|slot| PinRoute {
            slot: slot.number(),
            interrupt: pin_interrupt(slot),
        });
        Self {
            platform: Platform {
                pins: pins.collect(),
                slots: spec.lifecycle.hotplug.then_some(slots),
                processors: spec.cpu.max.map(|_| processors),
                pci: PciAddresses {
                    large_bars,
                    ..machine.pci
                },
                ..machine
            },
        }
    }

    /// Writes the tables for a guest with this number of vCPUs, and all other data except the
    /// images. Returns the images, which must still be loaded.
    pub(in crate::machine) fn write<'file>(
        &self,
        plan: BootPlan<'file>,
        memory: &GuestMemory,
        vcpu_count: u32,
    ) -> Result<PreparedGuest<'file>, MachineError> {
        let platform = self.platform.clone().with_usable_vcpus(vcpu_count);
        let tables = FirmwareTables {
            acpi_root: Some(kiln_acpi::write(memory, PC_AREA, &platform)?),
            // The MP table precedes ACPI, and cannot describe vCPUs that are not usable yet.
            processors: Some(processors(vcpu_count)),
            reset: u16::try_from(RESET.port).ok().map(|port| ResetRegister {
                port,
                value: RESET.value,
            }),
        };
        Ok(plan.write(memory, &tables)?)
    }
}

/// Returns the interrupt for the pin of a PCI device. Several slots can share an interrupt.
pub(super) fn pin_interrupt(slot: Slot) -> u32 {
    IoApic::FIRST_PCI_LINE.saturating_add(u32::from(slot.number()) % IoApic::PCI_LINES)
}

/// Returns the description of a machine with this number of vCPUs and without hotplug. The
/// addresses are those of the device implementations.
#[must_use]
pub fn platform(vcpu_count: u32) -> Platform {
    Platform {
        architecture: Architecture::X86_64(PcHardware {
            vcpu_count,
            io_apic: IoApic::ADDRESSES.start,
            reset: RESET,
            power: PowerPorts {
                control: PowerControl::PORTS.start + PowerControl::CONTROL,
                status: PowerControl::PORTS.start + PowerControl::STATUS,
                off: PowerControl::OFF,
            },
        }),
        pci: PciAddresses {
            configuration: ConfigurationMemory::ADDRESSES,
            bars: PciBus::BAR_ADDRESSES,
            large_bars: None,
        },
        devices: vec![
            PlatformDevice {
                name: "COM1",
                hardware_id: "PNP0501",
                registers: Registers::Ports(Serial::PORTS),
                interrupt: Some(Serial::INTERRUPT),
            },
            PlatformDevice {
                name: "RTC_",
                hardware_id: "PNP0B00",
                registers: Registers::Ports(Clock::PORTS),
                interrupt: None,
            },
            PlatformDevice {
                name: "PEVT",
                hardware_id: PanicDevice::HARDWARE_ID,
                registers: Registers::Ports(PanicDevice::PORTS),
                interrupt: None,
            },
        ],
        power_button: POWER_BUTTON_INTERRUPT,
        identity: IdentityAddresses {
            clock: Identity::CLOCK,
            generation: Identity::GENERATION,
            interrupt: IDENTITY_INTERRUPT,
        },
        slots: None,
        pins: Vec::new(),
        processors: None,
    }
}

/// Returns the description of the vCPUs for the MP table.
fn processors(vcpu_count: u32) -> Processors {
    Processors {
        count: vcpu_count,
        // Both constants fit into these types.
        io_apic: u32::try_from(IoApic::ADDRESSES.start).unwrap_or(0),
        io_apic_pins: u8::try_from(IoApic::LEGACY_LINES).unwrap_or(0),
    }
}
