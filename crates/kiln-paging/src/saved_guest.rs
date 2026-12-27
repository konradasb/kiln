//! The memory of a small saved guest, for tests.

use std::fs::File;
use std::ops::ControlFlow;

use kiln_memory::{Backing, GuestMemory, RamRange};
use kiln_units::{ByteSize, GuestAddress};
use rustix::fs::{MemfdFlags, memfd_create};

/// Two ranges whose sizes are not multiples of a piece.
const LAYOUT: [RamRange; 2] = [
    RamRange {
        start: GuestAddress::new(0),
        size: ByteSize::from_kib((9 << 10) + 8),
    },
    RamRange {
        start: GuestAddress::new(1 << 32),
        size: ByteSize::from_kib((3 << 10) + 4),
    },
];

/// Pages in different pieces, including the last page of each range, with their content.
pub(crate) const PAGES: [(u64, u64); 6] = [
    (0x1000, 1),
    (0x3000, 2),
    ((4 << 20) + 0x5000, 3),
    ((9 << 20) + 0x1000, 4),
    (1 << 32, 5),
    ((1 << 32) + (3 << 20), 6),
];

/// Returns empty guest memory for a restore.
pub(crate) fn memory() -> GuestMemory {
    GuestMemory::new(&LAYOUT, Backing::Private).unwrap()
}

/// Returns the memory file of a snapshot with these pages.
pub(crate) fn file() -> File {
    let saved = memory();
    for (address, value) in PAGES {
        saved.write(GuestAddress::new(address), &value).unwrap();
    }
    let file = File::from(memfd_create("kiln-test", MemfdFlags::CLOEXEC).unwrap());
    let outcome = saved.write_to_file(&file, |_| true).unwrap();
    assert_eq!(outcome, ControlFlow::Continue(()));
    file
}

/// Returns the number at an address.
pub(crate) fn read(memory: &GuestMemory, address: u64) -> u64 {
    memory.read(GuestAddress::new(address)).unwrap()
}
