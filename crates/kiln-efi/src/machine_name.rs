//! The SMBIOS tables, which name the machine.
//!
//! Programs in the guest recognise a VM by this name. For example, systemd compares it with a list
//! of hypervisors, and does not start services for VMs on other machines.

use kiln_units::GuestAddress;

use crate::{Contents, EfiError};

/// The manufacturer and the name of the machine. The name must start with `KVM` for systemd.
const NAMES: &[u8] = b"Kiln\0KVM virtual machine\0\0";

/// The size of the description of the machine without the names.
const MACHINE_SIZE: usize = 27;

/// The size of the entry point.
const ENTRY_POINT_SIZE: usize = 24;

/// Appends the tables, and returns the address of their entry point (SMBIOS 3.0).
pub(crate) fn add(contents: &mut Contents) -> Result<GuestAddress, EfiError> {
    let mut machine = [0; MACHINE_SIZE];
    // The type "system information", the size, a handle with 16 bits, and the numbers of the names.
    // There is no version, no serial number and no unique ID.
    machine[..6].copy_from_slice(&[1, 27, 0, 0, 1, 2]);
    // The reason for the start: the power switch.
    machine[24] = 6;
    // The end of the tables, with the handle 1 and without names.
    let end = [127, 4, 1, 0, 0, 0];
    let tables = [&machine[..], NAMES, &end].concat();
    let address = contents.add(&tables)?;
    contents.add(&entry_point(address, tables.len()))
}

/// Returns the entry point for tables with this address and size.
fn entry_point(tables: GuestAddress, size: usize) -> [u8; ENTRY_POINT_SIZE] {
    let mut entry_point = [0; ENTRY_POINT_SIZE];
    entry_point[..5].copy_from_slice(b"_SM3_");
    // The size, the version 3.0 of the specification without a revision, and the version of the
    // entry point.
    entry_point[6..11].copy_from_slice(&[24, 3, 0, 0, 1]);
    // The tables have less than 100 bytes.
    let size = u32::try_from(size).unwrap_or(u32::MAX);
    entry_point[12..16].copy_from_slice(&size.to_le_bytes());
    entry_point[16..].copy_from_slice(&tables.as_u64().to_le_bytes());
    // The sum of all bytes is zero.
    let sum = entry_point
        .iter()
        .fold(0, |sum: u8, byte| sum.wrapping_add(*byte));
    entry_point[5] = sum.wrapping_neg();
    entry_point
}
