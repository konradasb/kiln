//! Proofs that the kernel's report of an access leads to the correct guest address.

use std::mem::ManuallyDrop;
use std::os::fd::FromRawFd;

use super::*;

/// Returns the address in this process of a guest address in RAM.
fn host_address(memory: &GuestMemory, address: GuestAddress) -> Option<u64> {
    memory.regions().find_map(|(range, host)| {
        let offset = address.checked_offset_from(range.start)?;
        let start = ByteSize::from_usize(host.as_ptr().addr());
        (offset < range.size).then(|| start.as_u64() + offset.as_u64())
    })
}

/// Stands in for [`address_range`], whose errors are too large for the verifier. It returns the
/// same for a whole region. `a_host_range_is_the_requested_part_of_one_region` covers the original.
fn address_of_region(memory: &GuestMemory, range: RamRange) -> Result<AddressRange, MemoryError> {
    Ok(AddressRange {
        start: host_address(memory, range.start).unwrap(),
        length: range.size.as_u64(),
    })
}

/// The reported address and the resulting guest address are the same byte. The memory server that
/// receives the guest address therefore provides the content of this byte. An address outside the
/// memory has no guest address.
#[kani::proof]
#[kani::unwind(3)]
#[kani::solver(minisat)]
#[kani::stub(address_range, address_of_region)]
fn an_accessed_byte_has_one_guest_address() {
    let withheld = ManuallyDrop::new(WithheldMemory {
        memory: ManuallyDrop::into_inner(GuestMemory::with_any_layout::<2>()),
        // SAFETY: the file is neither used nor closed.
        file: unsafe { OwnedFd::from_raw_fd(3) },
    });
    let accessed: u64 = kani::any();
    let found = withheld.guest_address(accessed);
    if let Some(address) = found {
        assert_eq!(host_address(&withheld.memory, address), Some(accessed));
    }
    let any_address = kani::any();
    if host_address(&withheld.memory, any_address) == Some(accessed) {
        assert_eq!(found, Some(any_address));
        kani::cover!(true, "an address in the memory");
    }
    kani::cover!(found.is_none(), "an address outside the memory");
}
