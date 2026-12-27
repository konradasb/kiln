//! The system table, the root of all EFI tables.

use kiln_units::GuestAddress;

use crate::{Contents, EfiError, machine_name, runtime_services, table_header};

/// The signature of the system table.
const SIGNATURE: [u8; 8] = *b"IBI SYST";

/// The name of the firmware vendor, which Linux prints.
const VENDOR: &str = "Kiln\0";

/// The vendor's version of the firmware.
const VENDOR_VERSION: u64 = 1;

/// The unique ID (GUID) of a table to which the system table refers.
struct TableId(u32, u16, u16, u64);

impl TableId {
    /// The root pointer of the ACPI tables from version 2.0.
    const ACPI: Self = Self(0x8868_e871, 0xe4f1, 0x11d3, 0xbc22_0080_c73c_8881);

    /// The list of the implemented functions (`EFI_RT_PROPERTIES_TABLE`).
    const FUNCTIONS: Self = Self(0xeb66_918a, 0x7eef, 0x402a, 0x842e_931d_21c3_8ae9);

    /// The list of memory reservations for the next kernel after `kexec`
    /// (`LINUX_EFI_MEMRESERVE_TABLE`).
    const RESERVATIONS: Self = Self(0x888e_b0c6, 0x8ede, 0x4ff5, 0xa8f0_9aee_5cb9_77c2);

    /// The entry point of the SMBIOS tables from version 3.0.
    const MACHINE_NAME: Self = Self(0xf2fd_1544, 0x9794, 0x4a2c, 0x992e_e5bb_cf20_e394);

    /// Returns the encoding: the first three fields are little-endian, and the last one is
    /// big-endian.
    fn to_bytes(&self) -> Vec<u8> {
        let Self(first, second, third, last) = self;
        [
            &first.to_le_bytes()[..],
            &second.to_le_bytes(),
            &third.to_le_bytes(),
            &last.to_be_bytes(),
        ]
        .concat()
    }
}

/// Appends the system table and the tables to which it refers. Returns its address.
pub(crate) fn add(
    contents: &mut Contents,
    services: GuestAddress,
    acpi_root: GuestAddress,
) -> Result<GuestAddress, EfiError> {
    let functions = contents.add(&runtime_services::implemented())?;
    // An empty list. The driver of the interrupt controller adds its memory to the list, and prints
    // a warning if there is no list. The fields are the capacity, the length, and the address of
    // the next part.
    let reservations = contents.add(&[0; 16])?;
    let machine_name = machine_name::add(contents)?;
    let tables = [
        (TableId::ACPI, acpi_root),
        (TableId::FUNCTIONS, functions),
        (TableId::RESERVATIONS, reservations),
        (TableId::MACHINE_NAME, machine_name),
    ];
    let mut list = Vec::new();
    for (id, address) in &tables {
        list.extend(id.to_bytes());
        list.extend(address.as_u64().to_le_bytes());
    }
    let list = contents.add(&list)?;
    let vendor: Vec<_> = VENDOR.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let vendor = contents.add(&vendor)?;
    let count = u64::try_from(tables.len()).unwrap_or(u64::MAX);
    let fields = [
        vendor.as_u64(),
        VENDOR_VERSION,
        // The handles and the interfaces of the input, output and error consoles, which do not
        // exist after the boot.
        0,
        0,
        0,
        0,
        0,
        0,
        services.as_u64(),
        // The functions for boot loaders.
        0,
        count,
        list.as_u64(),
    ];
    let fields = fields.map(u64::to_le_bytes);
    contents.add(&table_header::table(SIGNATURE, fields.as_flattened()))
}
