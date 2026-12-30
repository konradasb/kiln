//! The addresses and the interrupts of the platform devices.
//!
//! The devices are below the PCI bus, which has the same addresses as on x86-64. RAM starts at 4
//! GiB.
//!
//! The ACPI tables of a machine with hotplug describe the last three devices, but neither the
//! real-time clock nor the GPIO controller of the power button.
//!
//! | Address | Device |
//! |---|---|
//! | 0x0800_0000 | GIC distributor |
//! | 0x0808_0000 | GIC message controller, such as an ITS |
//! | 0x0900_0000 | serial port |
//! | 0x0901_0000 | real-time clock |
//! | 0x0902_0000 | power button |
//! | 0x0903_0000 | pvpanic |
//! | 0x0904_0000 | clock for EFI, instead of the real-time clock |
//! | 0x0905_0000 | hotplug registers of the PCI slots |
//! | 0x0906_0000 | hotplug registers of the vCPUs |
//! | 0x1000_0000 | GIC redistributors, 128 KiB for each vCPU |

use kiln_bus::BusRange;
use kiln_devices::{EfiClock, PowerButton, PrimeCellClock, SlotController};
use kiln_hypervisor::GicAddresses;
use kiln_units::GuestAddress;

/// The interrupt controller.
pub(super) const INTERRUPT_CONTROLLER: GicAddresses = GicAddresses {
    distributor: GuestAddress::new(0x0800_0000),
    message_controller: GuestAddress::new(0x0808_0000),
    redistributors: GuestAddress::new(0x1000_0000),
};

/// The serial port, which has eight registers of one byte.
pub(super) const SERIAL_PORT: BusRange = BusRange {
    start: 0x0900_0000,
    size: 8,
};

/// The real-time clock.
pub(super) const CLOCK: BusRange = PrimeCellClock::at(0x0901_0000);

/// The GPIO controller of the power button.
pub(super) const POWER_BUTTON: BusRange = PowerButton::at(0x0902_0000);

/// The pvpanic device. It has one register of one byte, and Linux maps two bytes.
pub(super) const PANIC_DEVICE: BusRange = BusRange {
    start: 0x0903_0000,
    size: 2,
};

/// The clock for EFI. The next device has to be in another page of 64 KiB, because the guest maps
/// whole pages.
pub(super) const EFI_CLOCK: BusRange = EfiClock::at(0x0904_0000);

/// The hotplug registers of the PCI slots.
pub(super) const SLOT_CONTROLLER: BusRange = SlotController::at(0x0905_0000);

/// The start of the hotplug registers of the vCPUs.
pub(super) const PROCESSOR_CONTROLLER: u64 = 0x0906_0000;

/// The interrupt of the serial port. Shared interrupts are numbered from 0.
pub(super) const SERIAL_INTERRUPT: u32 = 0;

/// The interrupt of the power button.
pub(super) const POWER_BUTTON_INTERRUPT: u32 = 1;

/// The interrupt that signals a new identity of the machine.
pub(super) const IDENTITY_INTERRUPT: u32 = 2;

/// The interrupt for events of PCI slots.
pub(super) const SLOT_INTERRUPT: u32 = 3;

/// The interrupt for events of vCPUs.
pub(super) const PROCESSOR_INTERRUPT: u32 = 4;
