//! Proofs that each step stays within the buffer and makes progress. The guest chooses the size of
//! a request, and its position within the disk.

use super::*;

/// The size of the buffer for each step, `CAPACITY` in `kiln-block/src/ring/bounce.rs`.
const CAPACITY: usize = 64 << 10;

/// Returns any alignment that [`Alignment::new`] accepts.
fn any_alignment() -> Alignment {
    let exponent: u32 = kani::any();
    kani::assume(exponent <= 12);
    let alignment = Alignment::new(512, 1 << exponent);
    kani::assume(alignment.is_ok());
    alignment.unwrap_or(Alignment::MAX)
}

/// Checks the properties of every transfer.
fn check(transfer: &BlockTransfer, position: u64, size: usize, alignment: Alignment) {
    let block = usize::from(alignment.block_size());
    assert!(transfer.size > 0 && transfer.size <= CAPACITY);
    assert!(transfer.size % block == 0 && alignment.divides(transfer.position));
    assert!(transfer.skipped + transfer.wanted <= transfer.size);
    assert!(transfer.wanted > 0 && transfer.wanted <= size);
    assert_eq!(transfer.position + transfer.skipped as u64, position);
    assert_eq!(transfer.completed(transfer.size), transfer.wanted);
}

/// Each step of a read begins at the first wanted byte.
#[kani::proof]
fn a_read_stays_within_the_buffer() {
    let (position, size) = (kani::any(), kani::any());
    // `Demand::new` completes empty requests.
    kani::assume(size > 0);
    let alignment = any_alignment();
    let transfer = BlockTransfer::of_read(position, size, alignment, CAPACITY);
    check(&transfer, position, size, alignment);
    kani::cover!(
        transfer.skipped > 0 && transfer.wanted < size,
        "a long unaligned read"
    );
}

/// Each step of a write changes only bytes of the request, or keeps the others of one block.
#[kani::proof]
fn a_write_stays_within_the_buffer() {
    let (position, size) = (kani::any(), kani::any());
    kani::assume(size > 0);
    let alignment = any_alignment();
    let transfer = BlockTransfer::of_write(position, size, alignment, CAPACITY);
    check(&transfer, position, size, alignment);
    if transfer.needs_old_content() {
        assert_eq!(transfer.size, usize::from(alignment.block_size()));
    }
    kani::cover!(transfer.needs_old_content(), "a part of a block");
    kani::cover!(transfer.size == CAPACITY, "a full buffer");
}
