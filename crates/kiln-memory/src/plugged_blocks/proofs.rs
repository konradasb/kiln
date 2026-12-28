//! Proofs that unplugged blocks are inaccessible. The offsets and sizes come from the guest.

use kiln_units::GuestAddress;

use super::*;

/// The number of blocks. With three, a range can start and end within different blocks, and have a
/// whole block between them. The proofs do not cover longer ranges.
const BLOCK_COUNT: u64 = 3;

/// Returns blocks of any valid size, of which any are plugged.
fn any_blocks() -> PluggedBlocks {
    let block_size: ByteSize = kani::any();
    // The largest range fits into the address space of a process.
    kani::assume(block_size.as_u64() <= 1 << 45);
    let pluggable = PluggableRange {
        range: RamRange {
            start: GuestAddress::default(),
            size: ByteSize::from_bytes(BLOCK_COUNT * block_size.as_u64()),
        },
        block_size,
    };
    // `GuestMemory::without_advice` refuses all other ranges.
    kani::assume(pluggable.is_valid());
    let blocks = PluggedBlocks::none_of(&pluggable);
    for block in &blocks.blocks {
        block.store(kani::any(), Ordering::Relaxed);
    }
    blocks
}

/// Returns whether the byte at an offset is in a plugged block.
fn is_plugged(blocks: &PluggedBlocks, offset: usize) -> bool {
    let block = blocks.blocks.get(offset / blocks.block_size().as_usize());
    block.is_some_and(|block| block.load(Ordering::Relaxed))
}

/// If a range is accessible, each of its bytes is in a plugged block.
#[kani::proof]
#[kani::unwind(4)]
fn every_byte_of_an_accessible_range_is_plugged() {
    let blocks = any_blocks();
    let offset: usize = kani::any();
    let size: usize = kani::any();
    if blocks.has_all(offset, ByteSize::from_usize(size)) && size > 0 {
        let index: usize = kani::any_where(|index| *index < size);
        // The addition would panic on an overflow.
        assert!(is_plugged(&blocks, offset + index));
        kani::cover!(
            size > blocks.block_size().as_usize(),
            "a range in several blocks"
        );
    }
}

/// A request to plug or unplug changes either exactly the blocks of its range, or nothing.
#[kani::proof]
#[kani::unwind(4)]
fn a_change_affects_only_the_blocks_of_its_range() {
    let blocks = any_blocks();
    let offset: usize = kani::any();
    let size: usize = kani::any();
    let is_there: bool = kani::any();
    let watched: usize = kani::any();
    let before = is_plugged(&blocks, watched);

    let bytes = ByteSize::from_usize(size);
    let changed = if is_there {
        blocks.plug(offset, bytes)
    } else {
        blocks.unplug(offset, bytes)
    };
    let is_changed = changed.is_some() && watched >= offset && watched - offset < size;
    let expected = if is_changed { is_there } else { before };
    assert_eq!(is_plugged(&blocks, watched), expected);
    kani::cover!(is_changed && is_there != before, "a changed block");
    kani::cover!(changed.is_some() && !is_changed, "an unchanged block");
}
