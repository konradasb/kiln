//! The PCI slots in the namespace, for the hotplug of devices.
//!
//! Each slot is a device below the host bridge. When the VMM signals an event, the guest runs the
//! method [`SCAN`]. It reads two registers that contain a bit for each slot, and notifies the PCI
//! driver of the slots with an event. After the driver has released a device, it runs the method
//! `_EJ0` of the slot, which writes the bit of the slot to a third register.

use crate::aml::{
    self, Width, device, if_bit_is_set, integer, load, method, notify, registers, store_integer,
};
use crate::{AcpiError, Registers};

/// The last slot of a PCI bus. Slot 0 contains the host bridge.
const LAST_SLOT: u8 = 31;

/// The method that reads the events and notifies the driver.
const SCAN: &str = "SCAN";

/// The register with the slots of new devices.
const INSERTED: &str = "INSR";

/// The register with the slots of requested removals.
const REQUESTED: &str = "REQR";

/// The register to which the guest writes the slots of released devices.
const EJECT: &str = "EJCT";

/// The event of a new device: the driver checks the slot.
const DEVICE_CHECK: u8 = 1;

/// The event of a requested removal: the driver releases the device and ejects it.
const EJECT_REQUEST: u8 = 3;

/// The hotplug registers. There are three registers of 32 bits, in this order: new devices,
/// requested removals and ejected devices. A read clears the first two.
#[derive(Clone, Copy, Debug)]
pub struct SlotRegisters {
    /// The location.
    pub registers: Registers,
    /// The edge-triggered interrupt for new events.
    pub interrupt: u32,
}

/// Returns the definitions of the slots and their registers, for the scope of the host bridge.
pub(crate) fn definitions(slots: SlotRegisters) -> Result<Vec<u8>, AcpiError> {
    let names = [INSERTED, REQUESTED, EJECT];
    let mut definitions = vec![registers(
        "SLTR",
        slots.registers,
        Width::DoubleWord,
        &names,
    )?];
    definitions.extend((1..=LAST_SLOT).map(slot));
    definitions.push(scan());
    Ok(definitions.concat())
}

/// Returns code that handles the events of all slots, for any scope.
pub(crate) fn handle_events() -> Vec<u8> {
    aml::call(&["_SB_", "PCI0", SCAN])
}

/// Returns a slot.
fn slot(number: u8) -> Vec<u8> {
    let definitions = [
        // The upper half is the number of the slot, and the lower half that of the function.
        integer("_ADR", u32::from(number) << 16),
        // The number of the slot in the user interface of the guest.
        integer("_SUN", number.into()),
        method("_EJ0", 1, &store_integer(bit_of(number), EJECT)),
    ];
    device(&name_of(number), &definitions.concat())
}

/// Returns the method that reads the events and notifies the driver.
fn scan() -> Vec<u8> {
    let mut code = [load(INSERTED, 0), load(REQUESTED, 1)].concat();
    for number in 1..=LAST_SLOT {
        let events = [DEVICE_CHECK, EJECT_REQUEST];
        for (variable, event) in (0..).zip(events) {
            let notice = notify(&name_of(number), event);
            code.extend(if_bit_is_set(variable, bit_of(number), &notice));
        }
    }
    method(SCAN, 0, &code)
}

/// Returns the name of a slot.
fn name_of(number: u8) -> String {
    format!("SL{number:02}")
}

/// Returns the bit of a slot in the registers.
fn bit_of(number: u8) -> u32 {
    1 << number
}
