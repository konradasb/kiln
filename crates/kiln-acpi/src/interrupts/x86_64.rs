//! The entries of the I/O APIC and the local APICs.

use crate::{AcpiError, PcHardware, ProcessorHotplug};

/// The address of the local APICs.
const LOCAL_APIC: u32 = 0xfee0_0000;

/// The first local APIC ID that requires an x2APIC entry. In entries with 8-bit IDs, 255 addresses
/// all APICs.
const FIRST_LONG_ID: u32 = 255;

/// Flag: the vCPU is usable.
const ENABLED: u32 = 1 << 0;

/// Flag: the vCPU can become usable later.
const ONLINE_CAPABLE: u32 = 1 << 1;

/// Returns the content of the table.
pub(super) fn content(
    hardware: &PcHardware,
    hotplug: Option<ProcessorHotplug>,
) -> Result<Vec<u8>, AcpiError> {
    // The flags are zero, because the VM has no 8259 interrupt controller.
    let mut content = [LOCAL_APIC.to_le_bytes(), [0; 4]].concat();
    content.extend(io_apic(hardware.io_apic)?);
    for index in 0..hardware.vcpu_count {
        let is_usable = hotplug.is_none_or(|hotplug| index < hotplug.usable_at_boot);
        content.extend(local_apic(index, is_usable));
    }
    Ok(content)
}

/// Returns the entry of the I/O APIC. Its ID and its first interrupt are 0.
fn io_apic(address: u64) -> Result<[u8; 12], AcpiError> {
    let out_of_reach = |_| AcpiError::AddressOutOfReach {
        device: "the I/O APIC",
        address,
    };
    let [a, b, c, d] = u32::try_from(address).map_err(out_of_reach)?.to_le_bytes();
    Ok([1, 12, 0, 0, a, b, c, d, 0, 0, 0, 0])
}

/// Returns the entry for the local APIC of a vCPU, which the guest can use now or only later.
pub(crate) fn local_apic(index: u32, is_usable: bool) -> Vec<u8> {
    let flags = if is_usable { ENABLED } else { ONLINE_CAPABLE };
    let flags = flags.to_le_bytes();
    let index_bytes = index.to_le_bytes();
    let [id, ..] = index_bytes;
    if index < FIRST_LONG_ID {
        [&[0, 8, id, id], &flags[..]].concat()
    } else {
        [&[9, 16, 0, 0], &index_bytes[..], &flags, &index_bytes].concat()
    }
}
