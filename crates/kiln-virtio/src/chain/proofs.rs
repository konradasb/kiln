//! Proofs that a device reaches only the buffers of a chain, wherever the guest divides them.
//!
//! The position of a byte in a [`Buffers`] is its position in the whole chain here.

use super::*;

/// The number of buffers. With three, a part of the chain can begin and end within different
/// buffers, and have a whole buffer between them. The proofs do not cover longer chains.
const BUFFER_COUNT: usize = 3;

impl Chain {
    /// Returns a chain without buffers, for proofs about the devices.
    pub fn without_buffers() -> Self {
        Self {
            head: 0,
            buffers: Vec::new(),
            readable: 0,
        }
    }
}

/// Returns the buffers of any chain.
fn any_list() -> [Buffer; BUFFER_COUNT] {
    std::array::from_fn(|_| {
        let size: u32 = kani::any();
        // `Chain::add` omits empty buffers.
        kani::assume(size > 0);
        Buffer {
            address: kani::any(),
            size: ByteSize::from_bytes(size.into()),
        }
    })
}

/// Returns any rest of a chain that [`Buffers::new`] or [`Buffers::take`] can return.
fn any_rest(list: &[Buffer]) -> Buffers<'_> {
    let buffers = Buffers {
        list,
        skipped: kani::any(),
        size: kani::any(),
    };
    kani::assume(is_valid(&buffers));
    buffers
}

/// Returns the total size of buffers.
fn total(list: &[Buffer]) -> u64 {
    list.iter().map(|buffer| buffer.size.as_u64()).sum()
}

/// Returns whether the bytes are in the list, and the first byte is in the first buffer. The proof
/// `the_rest_continues_behind_the_taken_part` shows that [`Buffers::take`] preserves this.
fn is_valid(buffers: &Buffers<'_>) -> bool {
    let end = buffers.skipped.checked_add(buffers.size);
    let is_in_first = match buffers.list.first() {
        Some(first) => buffers.skipped < first.size,
        None => buffers.skipped == ByteSize::ZERO,
    };
    is_in_first && end.is_some_and(|end| end.as_u64() <= total(buffers.list))
}

/// Returns the address of a byte. The address saturates like that of [`Buffers::parts`]: `u64::MAX`
/// is never in RAM.
fn byte_address(buffers: impl Iterator<Item = Buffer>, position: u64) -> Option<u64> {
    let mut left = position;
    for buffer in buffers {
        let size = buffer.size.as_u64();
        if left < size {
            return Some(buffer.address.as_u64().saturating_add(left));
        }
        left -= size;
    }
    None
}

/// The buffers of a chain are valid, and have the size of all buffers.
#[kani::proof]
#[kani::unwind(4)]
fn a_chain_consists_of_all_its_buffers() {
    let list = any_list();
    let count: usize = kani::any_where(|count| *count <= BUFFER_COUNT);
    let buffers = Buffers::new(&list[..count]);
    assert!(is_valid(&buffers));
    assert_eq!(buffers.size().as_u64(), total(&list[..count]));
    kani::cover!(count == 0, "an empty chain");
}

/// If bytes are split off, the rest begins directly behind them. More bytes than there are cannot
/// be split off.
#[kani::proof]
#[kani::unwind(4)]
fn the_rest_continues_behind_the_taken_part() {
    let list = any_list();
    let before = any_rest(&list);
    let size: ByteSize = kani::any();
    let mut rest = before;
    let taken = std::mem::ManuallyDrop::new(rest.take(size));

    assert!(is_valid(&rest));
    assert_eq!(taken.is_ok(), size <= before.size);
    let position = |buffers: &Buffers<'_>| {
        let consumed = BUFFER_COUNT - buffers.list.len();
        total(&list[..consumed]) + buffers.skipped.as_u64()
    };
    if let Ok(taken) = &*taken {
        assert_eq!(position(taken), position(&before));
        assert_eq!(taken.size, size);
        assert_eq!(position(&rest), position(&before) + size.as_u64());
        assert_eq!(rest.size.as_u64(), before.size.as_u64() - size.as_u64());
        kani::cover!(rest.list.len() == 1, "a rest in the last buffer");
    } else {
        assert_eq!(position(&rest), position(&before));
        assert_eq!(rest.size, before.size);
    }
    kani::cover!(taken.is_err(), "a refused size");
}

/// The contiguous parts have exactly the bytes of the sequence, in the same order.
#[kani::proof]
#[kani::unwind(4)]
fn the_parts_have_the_bytes_of_the_chain() {
    let list = any_list();
    let buffers = any_rest(&list);
    let position: u64 = kani::any();
    let address = byte_address(buffers.parts(), position);
    if position < buffers.size.as_u64() {
        let expected = byte_address(list.into_iter(), buffers.skipped.as_u64() + position);
        assert_eq!(address, expected);
        let first_two = total(&list[..2]);
        kani::cover!(position > first_two, "a byte of the last buffer");
    } else {
        assert_eq!(address, None);
    }
}
