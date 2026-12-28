//! Tests of files in guest memory.

use std::fs::File;
use std::os::unix::fs::FileExt;

use kiln_memory::{FileAccess, FileToAttach};
use kiln_units::ByteSize;
use rustix::fs::{MemfdFlags, memfd_create};

use super::guest::{Access, DEVICE, Guest, POWER_OFF, RAM, write};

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

/// Reads from the file, and writes to it with an instruction that KVM can decode.
const WRITE_ONCE: &[&[u32]] = &[REPORT_FILE, WRITE_FILE, POWER_OFF];

/// The address of the handler for synchronous exceptions, in the vector table of [`SET_VECTORS`].
const HANDLER: u64 = RAM + 0x2000 + 0x200;

/// Sets the vector table, and permits SIMD instructions.
const SET_VECTORS: &[u32] = &[
    0xd2a8_000b, // mov x11, RAM
    0xf284_000b, // movk x11, 0x2000
    0xd518_c00b, // msr vbar_el1, x11
    0xd2a0_060b, // mov x11, 0x300000 (FPEN)
    0xd518_104b, // msr cpacr_el1, x11
    0xd503_3fdf, // isb
];

/// Writes to the file with two instructions that KVM cannot decode, and reports the content at the
/// address of the first one.
const WRITE_FILE_UNDECODED: &[u32] = &[
    0xa901_0140, // stp x0, x0, [x10, 16]
    0x3d80_0940, // str q0, [x10, 32]
    0xf940_0940, // ldr x0, [x10, 16]
    0xf900_0120, // str x0, [x9]
];

/// Reports the syndrome and the address of an exception, and continues after the instruction that
/// caused it.
const REPORT_EXCEPTION: &[u32] = &[
    0xd538_5201, // mrs x1, esr_el1
    0xf900_0121, // str x1, [x9]
    0xd538_6001, // mrs x1, far_el1
    0xf900_0121, // str x1, [x9]
    0xd538_4021, // mrs x1, elr_el1
    0x9100_1021, // add x1, x1, 4
    0xd518_4021, // msr elr_el1, x1
    0xd69f_03e0, // eret
];

/// Creates a guest with a file that contains the number 77.
fn guest_with_file(access: FileAccess, code: &[&[u32]]) -> Guest {
    let file = File::from(memfd_create("kiln-test", MemfdFlags::CLOEXEC).unwrap());
    let size = ByteSize::from_mib(2);
    file.set_len(size.as_u64()).unwrap();
    file.write_all_at(&77_u64.to_le_bytes(), 0).unwrap();
    let guest = Guest::new(code);
    let attached = FileToAttach {
        file: &file,
        size,
        access,
        start: None,
    };
    let files = guest.memory.attach_files(&[attached]).unwrap();
    guest.vm.add_attached_files(&files).unwrap();
    guest
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_accesses_a_file_through_memory() {
    let mut guest = guest_with_file(FileAccess::ReadWrite, WRITE_ONCE);
    assert_eq!(guest.run(), [write(DEVICE, 77)]);
}

#[test]
#[ignore = "needs a lab host"]
fn accesses_to_a_removed_file_are_forwarded() {
    let mut guest = guest_with_file(FileAccess::ReadWrite, WRITE_ONCE);
    let file = guest.memory.attached_files().remove(0);
    guest.vm.remove_attached_file(&file).unwrap();
    // The device returns 0x5a for each byte.
    let value = u64::from_le_bytes([0x5a; 8]);
    let expected = [
        Access::Read(FILE, 8),
        write(DEVICE, value),
        write(FILE + 16, value),
    ];
    assert_eq!(guest.run(), expected);
}

#[test]
#[ignore = "needs a lab host"]
fn a_write_to_a_read_only_file_is_forwarded() {
    let mut guest = guest_with_file(FileAccess::ReadOnly, WRITE_ONCE);
    assert_eq!(guest.run(), [write(DEVICE, 77), write(FILE + 16, 77)]);
}

#[test]
#[ignore = "needs a lab host"]
fn an_undecoded_write_to_a_read_only_file_causes_an_external_abort() {
    let code = &[SET_VECTORS, REPORT_FILE, WRITE_FILE_UNDECODED, POWER_OFF];
    let mut guest = guest_with_file(FileAccess::ReadOnly, code);
    guest.load(HANDLER, &[REPORT_EXCEPTION]);
    let accesses = guest.run();
    let values = accesses.iter().map(|access| match access {
        Access::Write(DEVICE, value) => u64::from_le_bytes(value.as_slice().try_into().unwrap()),
        other => unreachable!("{other:x?}"),
    });
    let values: Vec<_> = values.collect();
    let [77, first, first_address, second, second_address, 0] = values[..] else {
        unreachable!("{values:x?}");
    };
    for syndrome in [first, second] {
        // A data abort at the same exception level, with the status of an external abort.
        assert_eq!((syndrome >> 26, syndrome & 0x3f), (0x25, 0x10));
    }
    assert_eq!([first_address, second_address], [FILE + 16, FILE + 32]);
}
