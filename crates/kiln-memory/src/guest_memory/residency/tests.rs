//! The size of reclaimed memory, and its content afterwards.

use kiln_units::GuestAddress;

use super::*;
use crate::Backing;
use crate::host::PAGE_SIZE;

/// The start of the memory.
const START: GuestAddress = GuestAddress::new(1 << 32);

/// Returns memory of this size, and its range.
fn memory(size: ByteSize) -> (GuestMemory, RamRange) {
    let ram = RamRange { start: START, size };
    let memory = GuestMemory::new(&[ram], Backing::Private).unwrap();
    // Another test forks this process. macOS cannot free memory that the new process shares.
    #[cfg(target_os = "macos")]
    // SAFETY: the new process uses only the memory of its own test, and does not drop this one.
    unsafe { memory.keep_from_forks() }.unwrap();
    (memory, ram)
}

/// Writes the same number to each page of a range.
fn fill(memory: &GuestMemory, range: RamRange, number: u64) {
    for offset in (0..range.size.as_u64()).step_by(4096) {
        let address = range.start.checked_add(ByteSize::from_bytes(offset));
        memory.write(address.unwrap(), &number).unwrap();
    }
}

/// Returns whether the first number of each page is zero. This allocates pages.
fn is_empty(memory: &GuestMemory, range: RamRange) -> bool {
    (0..range.size.as_u64()).step_by(4096).all(|offset| {
        let address = range.start.checked_add(ByteSize::from_bytes(offset));
        memory.read::<u64>(address.unwrap()).unwrap() == 0
    })
}

/// Checks that the host provides no page of a range. Otherwise, the message shows whether the pages
/// were left behind, added by the kernel, or written by other code of this process.
#[cfg(target_os = "linux")]
fn expect_no_pages(memory: &GuestMemory, range: RamRange) {
    let resident = memory.resident_size(range).unwrap();
    if resident == ByteSize::ZERO {
        return;
    }
    let maps = std::fs::read_to_string("/proc/self/smaps").unwrap_or_default();
    let is_empty = is_empty(memory, range);
    let again = memory.reclaim(range);
    let left = memory.resident_size(range);
    panic!(
        "{resident:?} are resident; the memory is empty: {is_empty}; after another reclaim of \
         {again:?}, {left:?} are resident; the mappings were:\n{maps}"
    );
}

#[test]
fn memory_is_reclaimed_only_once() {
    let (memory, ram) = memory(ByteSize::from_mib(3));
    assert_eq!(memory.reclaim(ram).unwrap(), ByteSize::ZERO);
    for number in 1..3 {
        fill(&memory, ram, number);
        assert_eq!(memory.reclaim(ram).unwrap(), ram.size);
        // macOS counts freed pages until it reuses them.
        #[cfg(target_os = "linux")]
        expect_no_pages(&memory, ram);
        assert_eq!(memory.reclaim(ram).unwrap(), ByteSize::ZERO);
        assert!(is_empty(&memory, ram));
    }
}

/// macOS neither zeroes nor frees memory that a copy has shared, until it is written again.
#[test]
fn memory_is_reclaimed_after_a_frozen_copy() {
    let (memory, ram) = memory(ByteSize::from_mib(3));
    fill(&memory, ram, 7);
    let copy = memory.frozen_copy().unwrap();
    memory.reclaim(ram).unwrap();
    assert!(is_empty(&memory, ram));
    if let Some(copy) = copy {
        assert_eq!(copy.read::<u64>(START).unwrap(), 7);
    }
    fill(&memory, ram, 8);
    drop(memory.frozen_copy().unwrap());
    assert_eq!(memory.reclaim(ram).unwrap(), ram.size);
    assert!(is_empty(&memory, ram));
}

/// The kernel of macOS accepts a range that does not start at a page of the host, and returns the
/// state of one more page.
#[test]
fn only_whole_pages_of_the_host_are_reclaimed() {
    // The states of the pages in 64 MiB are the most that one call returns.
    let (memory, ram) = memory(ByteSize::from_mib(65));
    let page = ByteSize::from_usize(PAGE_SIZE);
    let part = RamRange {
        start: START.checked_add(ByteSize::from_bytes(8)).unwrap(),
        size: ram.size.checked_sub(ByteSize::from_bytes(16)).unwrap(),
    };
    fill(&memory, ram, 7);
    let expected = part.size.checked_sub(page).unwrap().as_u64() / page.as_u64() * page.as_u64();
    assert_eq!(memory.reclaim(part).unwrap().as_u64(), expected);
    assert_eq!(memory.read::<u64>(START).unwrap(), 7);
    let last = START.checked_add(ram.size.checked_sub(page).unwrap());
    assert_eq!(memory.read::<u64>(last.unwrap()).unwrap(), 7);
    memory.resident_size(part).unwrap_err();

    let small = RamRange {
        size: ByteSize::from_bytes(64),
        ..ram
    };
    assert_eq!(memory.reclaim(small).unwrap(), ByteSize::ZERO);
}
