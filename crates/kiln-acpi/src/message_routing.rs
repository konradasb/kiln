//! The table that assigns the message-signalled interrupts of PCI devices to the interrupt
//! translation service of an aarch64 machine (IORT).

use crate::interrupts::TRANSLATION_SERVICE;
use crate::{AcpiError, table};

/// The version of the table in the specification of Arm (DEN0049E).
const REVISION: u8 = 5;

/// The offset of the first node from the start of the table.
const FIRST_NODE: u32 = 48;

/// The offset of the mappings in the node of the PCI bus.
const MAPPINGS: u32 = 36;

/// Returns the table. It has one node for the translation service and one for the PCI bus. A device
/// ID of the translation service equals the PCI requester ID.
pub(crate) fn table() -> Result<Vec<u8>, AcpiError> {
    let content = [
        // The number of nodes, the offset of the first one, and a reserved field.
        numbers(&[2, FIRST_NODE, 0]),
        // The type, the size, the version and the ID of the node, followed by the absent mappings.
        vec![0, 24, 0, 1],
        numbers(&[0, 0, 0]),
        // The number of translation services, and their IDs.
        numbers(&[1, TRANSLATION_SERVICE]),
        vec![2, 56, 0, 3],
        // The ID of the node, the number of mappings, and their offset.
        numbers(&[1, 1, MAPPINGS]),
        // Accesses of the devices to memory are coherent with the caches.
        vec![1, 0, 0, 0, 0, 0, 0, 0b11],
        // No translation of addresses by devices, and the PCI segment.
        numbers(&[0, 0]),
        // The devices use 64-bit addresses.
        vec![64, 0, 0, 0],
        // The first requester ID, the number of IDs minus one, the first device ID, the node of the
        // translation service, and the flags.
        numbers(&[0, 0xffff, 0, FIRST_NODE, 0]),
    ];
    table::table(*b"IORT", REVISION, &content.concat())
}

/// Returns the encoding of 32-bit numbers.
fn numbers(numbers: &[u32]) -> Vec<u8> {
    numbers
        .iter()
        .flat_map(|number| number.to_le_bytes())
        .collect()
}
