//! The vCPUs in the namespace, and their hotplug.
//!
//! With hotplug, the tables describe the maximum number of vCPUs. Each vCPU has a register, which
//! states whether the guest may use it. When the VMM signals an event, the guest runs the method
//! [`SCAN`]. It reads the registers, and notifies the processor driver of the vCPUs with an event.
//! After the driver has taken a vCPU offline, it runs the method `_EJ0` of the vCPU, which writes
//! to the register.

use crate::aml::{
    self, Width, buffer, device, if_bit_is_set, integer, load, method, notify, registers,
    return_integer, store_integer, text,
};
use crate::interrupts::local_apic;
use crate::{AcpiError, Architecture, Registers};

/// The method that reads the events and notifies the driver.
const SCAN: &str = "CSCN";

/// The register flag of a vCPU that the guest may use.
const USABLE: u32 = 1 << 0;

/// The value to write for the release of a vCPU.
const RELEASE: u32 = 1 << 3;

/// The register flags of an event, which the guest clears by writing them, with the notice for the
/// driver: a check of a new device, and a request to eject it.
const EVENTS: [(u32, u8); 2] = [(1 << 1, 1), (1 << 2, 3)];

/// The status of a device that exists, is enabled, visible and functional.
const ENABLED: u32 = 0b1111;

/// The status of a device that exists, but is not enabled.
const DISABLED: u32 = 0b1101;

/// The status of a device that does not exist.
const ABSENT: u32 = 0;

/// The hotplug of vCPUs.
#[derive(Clone, Copy, Debug)]
pub struct ProcessorHotplug {
    /// The registers of the vCPUs, with one byte for each. The architecture of the platform
    /// describes the same vCPUs.
    pub registers: Registers,
    /// The edge-triggered interrupt for new events.
    pub interrupt: u32,
    /// The number of vCPUs that the guest may use at boot. These are the first ones.
    pub usable_at_boot: u32,
}

/// Returns the definitions of the vCPUs and their registers, for the scope of all devices. A PC
/// without hotplug needs none.
pub(crate) fn definitions(
    architecture: &Architecture,
    hotplug: Option<ProcessorHotplug>,
) -> Result<Vec<u8>, AcpiError> {
    let count = match architecture {
        Architecture::X86_64(hardware) if hotplug.is_some() => hardware.vcpu_count,
        Architecture::X86_64(_) => 0,
        Architecture::Aarch64(hardware) => u32::try_from(hardware.vcpus.len()).unwrap_or(u32::MAX),
    };
    let mut definitions = Vec::new();
    if let Some(hotplug) = hotplug {
        let names: Vec<_> = (0..count).map(register_of).collect();
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        definitions.push(registers("CPUR", hotplug.registers, Width::Byte, &names)?);
        definitions.push(scan(count));
    }
    for index in 0..count {
        let mut content = vec![text("_HID", "ACPI0007"), integer("_UID", index)];
        if hotplug.is_some() {
            content.push(status(architecture, index));
            if let Architecture::X86_64(_) = architecture {
                // The guest reads the ID of the local APIC from this copy of its table entry.
                content.push(buffer("_MAT", &local_apic(index, true)));
            }
        }
        if hotplug.is_some() && index > 0 {
            content.push(method(
                "_EJ0",
                1,
                &store_integer(RELEASE, &register_of(index)),
            ));
        }
        definitions.push(device(&name_of(index), &content.concat()));
    }
    Ok(definitions.concat())
}

/// Returns code that handles the events of all vCPUs, for any scope.
pub(crate) fn handle_events() -> Vec<u8> {
    aml::call(&["_SB_", SCAN])
}

/// Returns the method for the status of a vCPU.
fn status(architecture: &Architecture, index: u32) -> Vec<u8> {
    let otherwise = match architecture {
        Architecture::X86_64(_) => ABSENT,
        // Linux on aarch64 requires that all vCPUs exist from the boot on.
        Architecture::Aarch64(_) => DISABLED,
    };
    let code = [
        load(&register_of(index), 0),
        if_bit_is_set(0, USABLE, &return_integer(ENABLED)),
        return_integer(otherwise),
    ];
    method("_STA", 0, &code.concat())
}

/// Returns the method that reads the events and notifies the driver. The first vCPU has no events.
fn scan(count: u32) -> Vec<u8> {
    let mut code = Vec::new();
    for index in 1..count {
        let register = register_of(index);
        code.extend(load(&register, 0));
        for (flag, notice) in EVENTS {
            let clear = store_integer(flag, &register);
            let react = [clear, notify(&name_of(index), notice)].concat();
            code.extend(if_bit_is_set(0, flag, &react));
        }
    }
    method(SCAN, 0, &code)
}

/// Returns the name of a vCPU.
fn name_of(index: u32) -> String {
    format!("C{index:03X}")
}

/// Returns the name of the register of a vCPU.
fn register_of(index: u32) -> String {
    format!("R{index:03X}")
}
