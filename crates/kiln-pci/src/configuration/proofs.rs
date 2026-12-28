//! Proofs about writes of the guest to a configuration space, at any offset and with any value.

use super::*;

/// The maximum size of an access. A guest can also access two registers at once, which the proofs
/// do not cover: the additional bytes only repeat the same loop.
const MAX_ACCESS: usize = 4;

/// The end of the offsets that a guest can address. `every_ecam_address_has_one_register` proves
/// this limit.
const END: usize = 4096;

/// A write changes only the writable bits of the addressed bytes. It accesses nothing beyond the
/// implemented part, although the guest can address more.
#[kani::proof]
#[kani::unwind(5)]
fn a_write_changes_only_the_writable_bits_of_its_bytes() {
    let mut configuration = Configuration {
        bytes: kani::any(),
        writable: kani::any(),
        bar_size: 0,
        next_link: FIRST_CAPABILITY,
        end: HEADER_SIZE,
    };
    let offset: usize = kani::any_where(|offset| *offset < END);
    let data: [u8; MAX_ACCESS] = kani::any();
    let length: usize = kani::any_where(|length| *length <= MAX_ACCESS);
    let watched: usize = kani::any_where(|watched| *watched < SIZE);
    let before = configuration.bytes[watched];
    let writable = configuration.writable[watched];

    configuration.write(offset, &data[..length]);
    let is_addressed = (offset..offset + length).contains(&watched);
    let expected = if is_addressed {
        before & !writable | data[watched - offset] & writable
    } else {
        before
    };
    assert_eq!(configuration.bytes[watched], expected);
    kani::cover!(is_addressed && expected != before, "a changed byte");
    kani::cover!(
        offset < SIZE && offset + length > SIZE,
        "a write beyond the end"
    );
    kani::cover!(offset >= SIZE, "a write behind the implemented part");
}

/// A read returns the addressed bytes, and zeros for those beyond the implemented part.
#[kani::proof]
#[kani::unwind(5)]
fn a_read_beyond_the_end_returns_zeros() {
    let mut configuration = Configuration::new(&Identity::default());
    configuration.bytes = kani::any();
    let offset: usize = kani::any_where(|offset| *offset < END);
    let length: usize = kani::any_where(|length| *length <= MAX_ACCESS);
    let mut data: [u8; MAX_ACCESS] = kani::any();

    configuration.read(offset, &mut data[..length]);
    let index: usize = kani::any_where(|index| *index < MAX_ACCESS);
    if index < length {
        let expected = configuration.bytes.get(offset + index).copied();
        assert_eq!(data[index], expected.unwrap_or(0));
    }
    kani::cover!(
        offset < SIZE && offset + length > SIZE,
        "a read beyond the end"
    );
}

/// The address of a BAR remains a multiple of its size after a write, and a 32-bit BAR remains
/// below 4 GiB. The previous address is any valid one, so this also holds after any number of
/// writes.
#[kani::proof]
#[kani::unwind(48)]
#[kani::solver(minisat)]
fn a_bar_stays_aligned_to_its_size() {
    // The requirements of `Configuration::add_bar`, whose callers do not take them from the guest:
    // a power of two of at least 16 as the size, and an aligned start that fits into the BAR.
    let range = BusRange {
        start: kani::any(),
        size: 1 << kani::any_where::<u32, _>(|shift| (4..64).contains(shift)),
    };
    let width = if kani::any() {
        BarWidth::Bits32
    } else {
        BarWidth::Bits64
    };
    kani::assume(range.start & (range.size - 1) == 0);
    kani::assume(width == BarWidth::Bits64 || range.start <= u32::MAX.into());
    let mut configuration = Configuration::new(&Identity::default());
    configuration.add_bar(range, width);

    let data: [u8; MAX_ACCESS] = kani::any();
    // `a_write_changes_only_the_writable_bits_of_its_bytes` covers the registers behind the BAR.
    let offset: usize = kani::any_where(|offset| *offset < BAR + 8);
    let length: usize = kani::any_where(|length| *length <= MAX_ACCESS);
    // The guest enables the BAR with an earlier write.
    configuration.write(COMMAND, &COMMAND_MEMORY.to_le_bytes());
    configuration.write(offset, &data[..length]);
    let bar = configuration.bar();
    if let Some(bar) = bar {
        assert_eq!(bar.size, range.size);
        assert_eq!(bar.start & (range.size - 1), 0);
        assert!(width == BarWidth::Bits64 || bar.start <= u32::MAX.into());
        kani::cover!(bar.start != range.start, "a moved BAR");
    }
    kani::cover!(bar.is_none(), "a disabled BAR");
}
