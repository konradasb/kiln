//! Proofs that no guest address leads outside the RAM. The mappings are heap memory, so that Kani
//! detects each access outside of them.

use std::mem::ManuallyDrop;

use super::creation::check_layout;
use super::*;

/// The maximum size of a region: the address space of a process, which limits the size of a
/// mapping.
const MAX_REGION_SIZE: u64 = 1 << 47;

impl GuestMemory {
    /// Returns memory with any content and any valid layout of `COUNT` regions, for proofs. It must
    /// not be dropped, like its mappings.
    #[must_use]
    pub fn with_any_layout<const COUNT: usize>() -> ManuallyDrop<Self> {
        let layout: [RamRange; COUNT] = std::array::from_fn(|_| RamRange {
            start: kani::any(),
            size: ByteSize::from_bytes(kani::any_where(|size| *size <= MAX_REGION_SIZE)),
        });
        // `GuestMemory::without_advice` refuses all other layouts.
        kani::assume(check_layout(layout.iter()).is_ok());
        let regions = layout.map(|range| Region {
            range,
            mapping: ManuallyDrop::into_inner(Mapping::on_the_heap(range.size)),
            written: OnceLock::new(),
            plugged: None,
        });
        ManuallyDrop::new(Self {
            shared: Arc::new(Shared {
                regions: Vec::from(regions),
                files: AttachedFiles::default(),
                file: None,
                present: OnceLock::new(),
                write_log: OnceLock::new(),
                content: Content::default(),
                sizes: FileSizes::default(),
                stays_here: false,
            }),
        })
    }
}

/// A range for a system call is entirely within the mapping of one region, at the position that
/// corresponds to its guest address. All ranges that are entirely in RAM are accepted.
///
/// The memory has three regions, like most guests at most. More regions only repeat the search in
/// [`GuestMemory::find`], which the proof does not cover.
#[kani::proof]
#[kani::solver(minisat)]
#[kani::unwind(4)]
fn a_host_range_is_the_requested_part_of_one_region() {
    let memory = GuestMemory::with_any_layout::<3>();
    let address: GuestAddress = kani::any();
    let size: ByteSize = kani::any();
    let end = address.as_u64().checked_add(size.as_u64());
    let mut regions = memory.shared.regions.iter();
    let region = regions.find(|region| {
        let RamRange { start, size } = region.range;
        // `check_layout` ensures that the end is a valid address.
        let region_end = start.as_u64() + size.as_u64();
        address >= start && end.is_some_and(|end| end <= region_end)
    });

    // The code that drops an error is too large for the memory of the verifier.
    let host = ManuallyDrop::new(memory.host_range(address, size));
    let host = host.as_ref().ok();
    assert_eq!(host.is_some(), region.is_some());
    if let (Some(host), Some(region)) = (host, region) {
        let start = region.mapping.pointer(0, 0).unwrap();
        let offset = address.as_u64() - region.range.start.as_u64();
        assert_eq!(host.size(), size);
        assert_eq!(host.as_ptr().addr() - start.addr().get(), offset as usize);
        assert!(offset + size.as_u64() <= region.range.size.as_u64());
        kani::cover!(offset + size.as_u64() == region.range.size.as_u64() && offset > 0);
    }
    kani::cover!(end.is_none(), "a range that exceeds the address space");
}
