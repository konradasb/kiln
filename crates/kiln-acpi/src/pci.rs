//! The table with the address of the PCI configuration spaces (MCFG).

use kiln_bus::BusRange;

use crate::{AcpiError, table};

/// The number of address bits within the configuration space of one bus.
const BUS_SHIFT: u32 = 20;

/// Returns the table. The first bus is 0.
pub(crate) fn table(configuration: BusRange) -> Result<Vec<u8>, AcpiError> {
    let content = [
        &[0; 8][..],
        &configuration.start.to_le_bytes(),
        // The PCI segment (two bytes) and the first bus.
        &[0, 0, 0],
        &[last_bus(configuration)?],
        &[0; 4],
    ]
    .concat();
    table::table(*b"MCFG", 1, &content)
}

/// Returns the number of the last bus whose configuration space is in this range.
pub(crate) fn last_bus(configuration: BusRange) -> Result<u8, AcpiError> {
    let bus_count = configuration.size >> BUS_SHIFT;
    bus_count
        .checked_sub(1)
        .and_then(|last| u8::try_from(last).ok())
        .ok_or(AcpiError::AddressOutOfReach {
            device: "the PCI bus",
            address: configuration.start,
        })
}
