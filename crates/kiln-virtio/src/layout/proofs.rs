//! Proofs that the device accesses a queue only within the parts that [`QueueLayout::check`] has
//! validated. They cover every size and every position.

use std::mem::ManuallyDrop;

use super::*;

/// Checks that `size` bytes at an address are within a part of the queue.
fn assert_within(address: GuestAddress, size: u64, start: GuestAddress, part: &HostRange<'_>) {
    let offset = address.checked_offset_from(start).unwrap();
    let end = offset.checked_add(ByteSize::from_bytes(size)).unwrap();
    assert!(end <= part.size());
}

/// All addresses that the layout returns are within the validated parts.
#[kani::proof]
#[kani::unwind(5)]
#[kani::solver(minisat)]
fn every_access_is_in_a_validated_part() {
    let memory = GuestMemory::with_any_layout::<1>();
    let layout = QueueLayout {
        size: kani::any(),
        descriptors: kani::any(),
        available: kani::any(),
        used: kani::any(),
    };
    let parts = ManuallyDrop::new(layout.host_ranges(&memory));
    let Ok([descriptors, available, used]) = &*parts else {
        return;
    };
    let position = kani::any();
    let index: u16 = kani::any();
    // `Queue::read_descriptor` refuses other indexes.
    kani::assume(index < layout.size);

    let descriptor = at(layout.descriptors, index, DESCRIPTOR_SIZE);
    assert_within(descriptor, DESCRIPTOR_SIZE, layout.descriptors, descriptors);
    for address in [
        layout.available_flags(),
        layout.available_index(),
        layout.available_entry(position),
        layout.used_event(),
    ] {
        assert_within(address, 2, layout.available, available);
    }
    for (address, size) in [
        (layout.used_flags(), 2),
        (layout.used_index(), 2),
        (layout.used_entry(position), 8),
        (layout.available_event(), 2),
    ] {
        assert_within(address, size, layout.used, used);
    }
    kani::cover!(layout.size == QueueLayout::MAX_SIZE, "the largest queue");
    kani::cover!(layout.size == 1, "the smallest queue");
}
