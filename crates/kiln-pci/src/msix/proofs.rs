//! Proofs about the accesses of a guest to the MSI-X table.

use super::*;

/// An access covers consecutive registers from its offset, or none. `registers` does not know the
/// size of the table, so the proof includes offsets of vectors that do not exist.
#[kani::proof]
#[kani::unwind(3)]
fn an_access_covers_the_registers_at_its_offset() {
    let offset: u64 = kani::any();
    let length: usize = kani::any();
    // `Bus::find` ignores other accesses.
    kani::assume(offset.checked_add(length as u64).is_some());

    let mut covered = 0;
    for register in registers(offset, length) {
        let position = match register.offset {
            RegisterOffset::LowerAddress => 0,
            RegisterOffset::UpperAddress => 4,
            RegisterOffset::Data => 8,
            RegisterOffset::Control => 12,
        };
        let actual = register.vector * VECTOR_SIZE + position;
        assert_eq!(actual as u64, offset + covered as u64);
        covered += 4;
    }
    let is_whole = offset % 4 == 0 && (length == 4 || length == 8);
    assert_eq!(covered, if is_whole { length } else { 0 });
    kani::cover!(covered == 8, "two registers");
    kani::cover!(covered == 0 && length == 4, "a misaligned access");
}
