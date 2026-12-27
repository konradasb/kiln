//! Tests of files in guest memory.

use std::fs::File;
use std::os::unix::fs::FileExt;

use kiln_memory::{FileAccess, FileToAttach};
use kiln_units::ByteSize;
use rustix::fs::{MemfdFlags, memfd_create};

use super::guest::{DEVICE, Guest, POWER_OFF, write};

/// The address of the file.
const FILE: u64 = 5 << 30;

/// Reads 64 bits from the start of the file, and writes them to the device.
const REPORT_FILE: &[u32] = &[
    0xd2a2_0009, // mov x9, DEVICE
    0xd2a8_000a, // mov x10, 0x40000000 (the low half of `FILE`)
    0xf2c0_002a, // movk x10, 0x1, lsl 32
    0xf940_0140, // ldr x0, [x10]
    0xf900_0120, // str x0, [x9]
];

/// Writes to the file.
const WRITE_FILE: &[u32] = &[
    0xf900_0940, // str x0, [x10, 16]
];

/// Creates a guest that runs `REPORT_FILE`, `WRITE_FILE` and `POWER_OFF`.
fn guest_with_file(access: FileAccess) -> Guest {
    let file = File::from(memfd_create("kiln-test", MemfdFlags::CLOEXEC).unwrap());
    let size = ByteSize::from_mib(2);
    file.set_len(size.as_u64()).unwrap();
    file.write_all_at(&77_u64.to_le_bytes(), 0).unwrap();
    let guest = Guest::new(&[REPORT_FILE, WRITE_FILE, POWER_OFF]);
    let attached = FileToAttach {
        file: &file,
        size,
        access,
    };
    guest.memory.attach_files(&[attached]).unwrap();
    guest.vm.add_attached_files(&guest.memory).unwrap();
    guest
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_accesses_a_file_through_memory() {
    let mut guest = guest_with_file(FileAccess::ReadWrite);
    assert_eq!(guest.run(), [write(DEVICE, 77)]);
}

#[test]
#[ignore = "needs a lab host"]
fn a_write_to_a_read_only_file_is_forwarded() {
    let mut guest = guest_with_file(FileAccess::ReadOnly);
    assert_eq!(guest.run(), [write(DEVICE, 77), write(FILE + 16, 77)]);
}
