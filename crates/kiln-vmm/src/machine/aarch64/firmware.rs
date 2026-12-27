//! The description of the aarch64 machine for its firmware tables: a device tree, or ACPI and EFI.

use kiln_acpi::{
    Architecture, ArmHardware, PlatformDevice, ProcessorHotplug, Registers, SlotRegisters,
};
use kiln_boot::{BootPlan, PreparedGuest};
use kiln_bus::BusRange;
use kiln_device_tree::{
    Hardware, IdentityAddresses, InterruptControllerAddresses, InterruptingDevice, PciAddresses,
    Platform,
};
use kiln_devices::{PanicDevice, PowerButton, ProcessorController};
use kiln_efi::Description;
use kiln_hypervisor::{GicAddresses, vcpu_affinity};
use kiln_identity::Identity;
use kiln_memory::GuestMemory;
use kiln_pci::{ConfigurationMemory, PciBus};
use kiln_spec::VmSpec;
use kiln_units::{ByteSize, GuestAddress};
use rustix::rand::{GetRandomFlags, getrandom};

use super::addresses::{
    CLOCK, EFI_CLOCK, IDENTITY_INTERRUPT, INTERRUPT_CONTROLLER, PANIC_DEVICE, POWER_BUTTON,
    POWER_BUTTON_INTERRUPT, PROCESSOR_CONTROLLER, PROCESSOR_INTERRUPT, SERIAL_INTERRUPT,
    SERIAL_PORT, SLOT_CONTROLLER, SLOT_INTERRUPT,
};
use crate::machine::MachineError;

/// The contents of the firmware tables that do not depend on the boot files.
pub(in crate::machine) enum Firmware {
    /// A device tree.
    DeviceTree(Platform),
    /// ACPI tables, which the guest finds through EFI. Linux supports the hotplug of PCI devices
    /// without fixed delays, and that of vCPUs, only with ACPI. See decisions 0136 and 0137.
    Acpi(kiln_acpi::Platform),
}

impl Firmware {
    /// Returns the description of a machine with this spec and these addresses for large BARs.
    pub(in crate::machine) fn new(spec: &VmSpec, large_bars: Option<BusRange>) -> Self {
        let needs_acpi = spec.lifecycle.hotplug || spec.cpu.max.is_some();
        let vcpu_count = if needs_acpi {
            spec.cpu.possible()
        } else {
            spec.cpu.count
        };
        let mut platform = platform(vcpu_count);
        platform.pci.large_bars = large_bars;
        if needs_acpi {
            Self::Acpi(acpi_platform(spec, platform))
        } else {
            Self::DeviceTree(platform)
        }
    }

    /// Writes the tables for a guest with this number of vCPUs, and with a new random seed. Returns
    /// the images, which must still be loaded.
    pub(in crate::machine) fn write<'file>(
        &self,
        plan: BootPlan<'file>,
        memory: &GuestMemory,
        vcpu_count: u32,
    ) -> Result<PreparedGuest<'file>, MachineError> {
        let mut seed = [0; 32];
        // The kernel never returns fewer bytes for a request this small.
        getrandom(&mut seed, GetRandomFlags::empty())
            .map_err(|error| MachineError::exhausted("to provide random numbers")(error.into()))?;
        let ram: Vec<_> = memory.boot_ranges().collect();
        let hardware = match self {
            Self::DeviceTree(platform) => Hardware::DeviceTree {
                platform,
                memory: &ram,
            },
            Self::Acpi(platform) => {
                let acpi_tables = plan.acpi_area();
                let platform = platform.clone().with_usable_vcpus(vcpu_count);
                let description = Description {
                    ram: &ram,
                    acpi_tables,
                    acpi_root: kiln_acpi::write(memory, acpi_tables, &platform)?,
                    clock: EFI_CLOCK,
                };
                Hardware::Efi(kiln_efi::write(memory, plan.efi_area(), &description)?)
            }
        };
        Ok(plan.write(memory, hardware, seed)?)
    }
}

/// Returns the ACPI description of a machine with this spec. The addresses are those of `platform`,
/// the description for a device tree, except the devices for ACPI.
fn acpi_platform(spec: &VmSpec, platform: Platform) -> kiln_acpi::Platform {
    let Platform {
        vcpus,
        caches,
        interrupt_controller: gic,
        pci,
        identity,
        ..
    } = platform;
    // The ID of the first shared interrupt.
    let id_of = |interrupt: u32| interrupt.saturating_add(32);
    let slots = SlotRegisters {
        registers: Registers::Memory(SLOT_CONTROLLER),
        interrupt: id_of(SLOT_INTERRUPT),
    };
    let registers = ProcessorController::at(PROCESSOR_CONTROLLER, spec.cpu.possible());
    let processors = ProcessorHotplug {
        registers: Registers::Memory(registers),
        interrupt: id_of(PROCESSOR_INTERRUPT),
        usable_at_boot: spec.cpu.count,
    };
    kiln_acpi::Platform {
        architecture: Architecture::Aarch64(ArmHardware {
            vcpus,
            caches,
            interrupt_controller: kiln_acpi::GicAddresses {
                distributor: gic.distributor,
                redistributors: gic.redistributors,
                translation_service: gic.translation_service,
            },
        }),
        pci: kiln_acpi::PciAddresses {
            configuration: pci.configuration,
            bars: pci.bars,
            large_bars: pci.large_bars,
        },
        devices: vec![
            PlatformDevice {
                name: "COM1",
                hardware_id: "PNP0501",
                registers: Registers::Memory(SERIAL_PORT),
                interrupt: Some(id_of(SERIAL_INTERRUPT)),
            },
            PlatformDevice {
                name: "PEVT",
                hardware_id: PanicDevice::HARDWARE_ID,
                registers: Registers::Memory(PANIC_DEVICE),
                interrupt: None,
            },
        ],
        power_button: id_of(POWER_BUTTON_INTERRUPT),
        identity: kiln_acpi::IdentityAddresses {
            clock: identity.clock,
            generation: identity.generation,
            interrupt: id_of(IDENTITY_INTERRUPT),
        },
        slots: spec.lifecycle.hotplug.then_some(slots),
        // Devices use only messages.
        pins: Vec::new(),
        processors: spec.cpu.max.map(|_| processors),
    }
}

/// Returns the description of a machine with this number of vCPUs.
#[must_use]
pub fn platform(vcpu_count: u32) -> Platform {
    let GicAddresses {
        distributor,
        redistributors,
        translation_service,
    } = INTERRUPT_CONTROLLER;
    let range = |start: GuestAddress, size: ByteSize| BusRange {
        start: start.as_u64(),
        size: size.as_u64(),
    };
    let redistributors = BusRange {
        start: redistributors.as_u64(),
        size: GicAddresses::REDISTRIBUTOR_SIZE
            .as_u64()
            .saturating_mul(vcpu_count.into()),
    };
    Platform {
        vcpus: (0..vcpu_count)
            .map(|index| vcpu_affinity(index).into())
            .collect(),
        caches: kiln_cpu_caches::of_host().to_vec(),
        interrupt_controller: InterruptControllerAddresses {
            distributor: range(distributor, GicAddresses::DISTRIBUTOR_SIZE),
            redistributors,
            translation_service: range(translation_service, GicAddresses::TRANSLATION_SERVICE_SIZE),
        },
        pci: PciAddresses {
            configuration: ConfigurationMemory::ADDRESSES,
            bars: PciBus::BAR_ADDRESSES,
            large_bars: None,
        },
        serial_port: InterruptingDevice {
            registers: SERIAL_PORT,
            interrupt: SERIAL_INTERRUPT,
        },
        clock: CLOCK,
        power_button: kiln_device_tree::PowerButton {
            controller: InterruptingDevice {
                registers: POWER_BUTTON,
                interrupt: POWER_BUTTON_INTERRUPT,
            },
            line: PowerButton::LINE,
        },
        panic_device: PANIC_DEVICE,
        identity: IdentityAddresses {
            clock: Identity::CLOCK,
            generation: Identity::GENERATION,
            interrupt: IDENTITY_INTERRUPT,
        },
    }
}
