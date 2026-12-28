//! Tests of memory in reserved huge pages. The host must have such pages, see
//! `lab/test-scripts/run-tests.sh`.

use std::num::NonZeroUsize;

use kiln_units::{ByteSize, GuestAddress};

use crate::{Backing, GuestMemory, MemoryError, ReservedPageSize, x86_64_layout};

/// Returns private memory of this size in reserved pages of 2 MiB.
fn reserved(size: ByteSize) -> Result<GuestMemory, MemoryError> {
    let backing = Backing::ReservedPages(ReservedPageSize::TwoMebibytes);
    GuestMemory::new(&x86_64_layout(size), backing)
}

#[test]
#[ignore = "needs a lab host"]
fn reserved_pages_are_allocated_and_cleared() {
    let size = ByteSize::from_mib(64);
    let memory = reserved(size).unwrap();
    memory.open_page_table();
    let range = memory.boot_ranges().next().unwrap();
    assert_eq!(memory.resident_size(range).unwrap(), ByteSize::ZERO);

    // A write allocates a whole page, and a snapshot contains only this page.
    let address = GuestAddress::new((6 << 20) + 5);
    memory.write(address, &7_u8).unwrap();
    let page = 6 << 20..8 << 20;
    assert_eq!(memory.parts_with_content(), [page]);

    memory.allocate_all(NonZeroUsize::new(2).unwrap()).unwrap();
    assert_eq!(memory.resident_size(range).unwrap(), size);
    assert_eq!(memory.read::<u8>(address).unwrap(), 7);
    // The pages stay allocated, because the kernel might not reserve them again.
    memory.clear().unwrap();
    assert_eq!(memory.resident_size(range).unwrap(), size);
    assert_eq!(memory.read::<u8>(address).unwrap(), 0);
}

#[test]
#[ignore = "needs a lab host"]
fn reserved_pages_can_be_shared() {
    let size = ByteSize::from_mib(16);
    let layout = x86_64_layout(size);
    let backing = Backing::MemfdOfReservedPages(ReservedPageSize::TwoMebibytes);
    let memory = GuestMemory::new(&layout, backing).unwrap();
    assert!(memory.has_reserved_pages());
    memory.allocate_all(NonZeroUsize::new(2).unwrap()).unwrap();
    let file = memory.file().unwrap().try_clone().unwrap();
    file.set_len(0).unwrap_err();
    let other = GuestMemory::new(&layout, Backing::File(file)).unwrap();
    let address = GuestAddress::new((6 << 20) + 5);
    other.write(address, &7_u8).unwrap();
    assert_eq!(memory.read::<u8>(address).unwrap(), 7);
    memory.clear().unwrap();
    assert_eq!(other.read::<u8>(address).unwrap(), 0);
}

#[test]
#[ignore = "needs a lab host"]
fn too_few_reserved_pages_are_an_error() {
    let error = reserved(ByteSize::from_gib(1 << 10)).unwrap_err();
    assert!(
        matches!(error, MemoryError::TooFewReservedPages { .. }),
        "{error}"
    );
}

#[test]
fn reserved_memory_consists_of_whole_pages() {
    let error = reserved(ByteSize::from_mib(63)).unwrap_err();
    assert!(matches!(error, MemoryError::Host { .. }), "{error}");
}
