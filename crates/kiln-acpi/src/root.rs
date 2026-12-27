//! The root pointer (RSDP) and the list of tables (XSDT).

use kiln_units::GuestAddress;

use crate::AcpiError;
use crate::table::{VENDOR, checksum, table};

/// The size of the pointer.
pub(crate) const POINTER_SIZE: usize = 36;

/// The size of the part that ACPI 1.0 defined, which has a separate checksum.
const FIRST_PART_SIZE: usize = 20;

/// The offset of the checksum of the first part.
const FIRST_CHECKSUM: usize = 8;

/// The offset of the checksum of the whole pointer.
const CHECKSUM: usize = 32;

/// The version of the pointer that contains a 64-bit address.
const POINTER_REVISION: u8 = 2;

/// Returns the list of tables.
pub(crate) fn list(tables: &[GuestAddress]) -> Result<Vec<u8>, AcpiError> {
    let addresses: Vec<u8> = tables
        .iter()
        .flat_map(|address| address.as_u64().to_le_bytes())
        .collect();
    table(*b"XSDT", 1, &addresses)
}

/// Returns the pointer to the list.
pub(crate) fn pointer(list: GuestAddress) -> [u8; POINTER_SIZE] {
    let mut pointer = [0; POINTER_SIZE];
    pointer[..8].copy_from_slice(b"RSD PTR ");
    pointer[9..15].copy_from_slice(&VENDOR);
    pointer[15] = POINTER_REVISION;
    // Bytes 16 to 19 are the address of a list with 32-bit addresses, which does not exist.
    pointer[20] = 36;
    pointer[24..CHECKSUM].copy_from_slice(&list.as_u64().to_le_bytes());
    pointer[FIRST_CHECKSUM] = checksum(&pointer[..FIRST_PART_SIZE]);
    pointer[CHECKSUM] = checksum(&pointer);
    pointer
}
