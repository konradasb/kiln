//! The namespace (DSDT), which describes the devices that a guest cannot discover itself.

use crate::aml::{
    self, address, buffer, device, if_first_argument_is, integer, method, notify, pair, scope, text,
};
use crate::resources::Resources;
use crate::{
    AcpiError, Architecture, IdentityAddresses, PciAddresses, PinRoute, Platform, PlatformDevice,
    Registers, pci, processors, slots, table,
};

/// The table version with 64-bit integers.
const REVISION: u8 = 2;

/// The scope of all devices.
const DEVICES: &str = "\\_SB_";

/// The name of the hardware ID, to which drivers bind.
const HARDWARE_ID: &str = "_HID";

/// The name of the compatible ID, for drivers that do not support the hardware ID.
const COMPATIBLE_ID: &str = "_CID";

/// The name of the resources of a device.
const RESOURCES: &str = "_CRS";

/// The name of the power-off state.
const OFF: &str = "_S5_";

/// The name of the power button.
const POWER_BUTTON: &str = "PWRB";

/// The name of the `VMClock` device.
const IDENTITY_CLOCK: &str = "VCLK";

/// The name of the VM generation ID device.
const GENERATION: &str = "VGEN";

/// Returns the table.
pub(crate) fn table(platform: &Platform) -> Result<Vec<u8>, AcpiError> {
    let mut devices = vec![pci_bridge(platform)?, reserved_addresses(platform.pci)];
    for device in &platform.devices {
        devices.push(platform_device(device)?);
    }
    devices.extend([
        power_button(),
        identity_clock(platform.identity),
        generation(platform.identity),
        events(platform)?,
        processors::definitions(&platform.architecture, platform.processors)?,
    ]);
    let off = match &platform.architecture {
        // The package has one value for each of the two power management registers of a PC.
        Architecture::X86_64(hardware) => pair(OFF, [hardware.power.off; 2]),
        Architecture::Aarch64(_) => Vec::new(),
    };
    let namespace = [off, scope(DEVICES, &devices.concat())].concat();
    table::table(*b"DSDT", REVISION, &namespace)
}

/// Returns the host bridge of the PCI bus, with its slots if they support hotplug.
fn pci_bridge(platform: &Platform) -> Result<Vec<u8>, AcpiError> {
    let addresses = platform.pci;
    let resources = Resources::default().gives_buses(pci::last_bus(addresses.configuration)?);
    let windows = [Some(addresses.bars), addresses.large_bars];
    let resources = windows
        .into_iter()
        .flatten()
        .fold(resources, Resources::gives_memory);
    let definitions = [
        // PCI Express, with PCI as the fallback.
        text(HARDWARE_ID, "PNP0A08"),
        text(COMPATIBLE_ID, "PNP0A03"),
        buffer(RESOURCES, &resources.into_bytes()),
        // The accesses of the devices to memory are coherent with the caches, which is the default
        // on x86-64.
        integer("_CCA", 1),
        pin_routes(&platform.pins),
        platform
            .slots
            .map_or_else(|| Ok(Vec::new()), slots::definitions)?,
    ];
    Ok(device("PCI0", &definitions.concat()))
}

/// Returns the routing table for the interrupt pins of PCI devices, if there are any.
fn pin_routes(pins: &[PinRoute]) -> Vec<u8> {
    /// The function part of a PCI address that means all functions of a slot.
    const ALL_FUNCTIONS: u32 = 0xffff;
    if pins.is_empty() {
        return Vec::new();
    }
    // Each row has the address, the pin from 0, and the interrupt. The third value would be the
    // name of a configurable link, which this bus does not have.
    let rows = pins.iter().map(|pin| {
        let address = u32::from(pin.slot) << 16 | ALL_FUNCTIONS;
        [address, 0, 0, pin.interrupt]
    });
    aml::table("_PRT", &rows.collect::<Vec<_>>())
}

/// Returns a device that reserves the addresses of the PCI configuration spaces. Linux accesses
/// them through memory only if a device reserves the range.
fn reserved_addresses(addresses: PciAddresses) -> Vec<u8> {
    let resources = Resources::default().uses_memory(addresses.configuration);
    let definitions = [
        text(HARDWARE_ID, "PNP0C02"),
        buffer(RESOURCES, &resources.into_bytes()),
    ];
    device("RSVD", &definitions.concat())
}

/// Returns the power button. The device has no registers. Its driver receives an event when the
/// button is pressed.
fn power_button() -> Vec<u8> {
    device(POWER_BUTTON, &text(HARDWARE_ID, "PNP0C0C"))
}

/// Returns the `VMClock` device.
fn identity_clock(identity: IdentityAddresses) -> Vec<u8> {
    let resources = Resources::default().shows_memory(identity.clock);
    let definitions = [
        // Linux binds only to this ID.
        text(HARDWARE_ID, "AMZNC10C"),
        text(COMPATIBLE_ID, "VMCLOCK"),
        buffer(RESOURCES, &resources.into_bytes()),
    ];
    device(IDENTITY_CLOCK, &definitions.concat())
}

/// Returns the VM generation ID device.
fn generation(identity: IdentityAddresses) -> Vec<u8> {
    /// The name in the specification of the device.
    const COUNTER: &str = "VM_Gen_Counter";
    let definitions = [
        // Linux binds to this ID, other systems to the next one.
        text(HARDWARE_ID, "VMGENCTR"),
        text(COMPATIBLE_ID, COUNTER),
        text("_DDN", COUNTER),
        address("ADDR", identity.generation.start),
    ];
    device(GENERATION, &definitions.concat())
}

/// Returns the generic event device, which converts interrupts into events of other devices. It
/// replaces the fixed events on a hardware-reduced platform.
fn events(platform: &Platform) -> Result<Vec<u8>, AcpiError> {
    /// The method that the guest calls with the interrupt number.
    const ON_EVENT: &str = "_EVT";
    /// The event of a pressed button, or of a changed identity.
    const HAPPENED: u8 = 0x80;
    let has_happened = |devices: &[&str]| {
        let notices = devices.iter().map(|name| notify(name, HAPPENED));
        notices.collect::<Vec<_>>().concat()
    };
    let identity = has_happened(&[IDENTITY_CLOCK, GENERATION]);
    let mut sources = vec![
        (platform.power_button, has_happened(&[POWER_BUTTON])),
        (platform.identity.interrupt, identity),
    ];
    let slots = platform.slots;
    sources.extend(slots.map(|slots| (slots.interrupt, slots::handle_events())));
    let processors = platform.processors;
    sources.extend(processors.map(|vcpus| (vcpus.interrupt, processors::handle_events())));
    let mut resources = Resources::default();
    let mut on_event = Vec::new();
    for (interrupt, code) in sources {
        resources = resources.uses_interrupt(interrupt);
        let number = u8::try_from(interrupt).map_err(|_| AcpiError::AddressOutOfReach {
            device: "EVNT",
            address: interrupt.into(),
        })?;
        on_event.extend(if_first_argument_is(number, &code));
    }
    let definitions = [
        text(HARDWARE_ID, "ACPI0013"),
        buffer(RESOURCES, &resources.into_bytes()),
        method(ON_EVENT, 1, &on_event),
    ];
    Ok(device("EVNT", &definitions.concat()))
}

/// Returns a platform device.
fn platform_device(description: &PlatformDevice) -> Result<Vec<u8>, AcpiError> {
    let resources = Resources::default();
    let mut resources = match description.registers {
        Registers::Ports(ports) => resources.uses_ports(description.hardware_id, ports)?,
        Registers::Memory(addresses) => resources.uses_memory(addresses),
    };
    if let Some(interrupt) = description.interrupt {
        resources = resources.uses_interrupt(interrupt);
    }
    let definitions = [
        text(HARDWARE_ID, description.hardware_id),
        buffer(RESOURCES, &resources.into_bytes()),
    ];
    Ok(device(description.name, &definitions.concat()))
}
