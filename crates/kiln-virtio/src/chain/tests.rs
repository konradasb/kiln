//! Tests of byte sequences spread over buffers.

use kiln_memory::{Backing, RamRange};
use proptest::prelude::*;

use super::*;

/// Returns 4 KiB of RAM in which each byte is the lowest byte of its address.
fn memory() -> GuestMemory {
    let ram = RamRange {
        start: GuestAddress::new(0),
        size: ByteSize::from_kib(4),
    };
    let memory = GuestMemory::new(&[ram], Backing::Memfd).unwrap();
    let bytes: Vec<u8> = (0..=u8::MAX).cycle().take(4096).collect();
    memory.write_bytes(GuestAddress::new(0), &bytes).unwrap();
    memory
}

fn buffer(address: u64, size: u64) -> Buffer {
    Buffer {
        address: GuestAddress::new(address),
        size: ByteSize::from_bytes(size),
    }
}

#[test]
fn a_value_can_span_several_buffers() {
    let memory = memory();
    let list = [buffer(0x10, 3), buffer(0x20, 1), buffer(0x30, 8)];
    let mut buffers = Buffers::new(&list);
    assert_eq!(buffers.read::<u8>(&memory).unwrap(), 0x10);
    assert_eq!(buffers.read::<u32>(&memory).unwrap(), 0x3020_1211);
    let rest: Vec<_> = buffers.parts().collect();
    assert_eq!(rest, [buffer(0x31, 7)]);

    let mut buffers = Buffers::new(&list);
    buffers.write(&memory, &0xaabb_ccdd_u32).unwrap();
    let mut written = [0; 3];
    memory
        .read_bytes(GuestAddress::new(0x10), &mut written)
        .unwrap();
    assert_eq!(written, [0xdd, 0xcc, 0xbb]);
    assert_eq!(memory.read::<u8>(GuestAddress::new(0x20)).unwrap(), 0xaa);
}

#[test]
fn a_failed_read_takes_nothing() {
    let memory = memory();
    let list = [buffer(0x10, 3)];
    let mut buffers = Buffers::new(&list);
    let refused = buffers.read::<u32>(&memory).unwrap_err();
    assert_eq!(
        refused.to_string(),
        "the buffers of a chain have 3B, but 4B are required"
    );
    assert_eq!(buffers.size(), ByteSize::from_bytes(3));
    // An address outside RAM is detected only on access.
    let list = [buffer(u64::MAX, 8)];
    let outside = Buffers::new(&list).read::<u32>(&memory);
    assert!(matches!(outside, Err(QueueError::Memory(_))));
}

#[test]
fn cleared_buffers_contain_zeros() {
    let memory = memory();
    // The larger buffer needs more than one write.
    let list = [buffer(0x10, 3), buffer(0x20, 0xf00)];
    let mut buffers = Buffers::new(&list);
    buffers.take(ByteSize::from_bytes(1)).unwrap();
    buffers.clear(&memory).unwrap();
    let mut bytes = [0; 4096];
    memory.read_bytes(GuestAddress::new(0), &mut bytes).unwrap();
    for (address, byte) in (0_u32..).zip(bytes) {
        let is_cleared = matches!(address, 0x11..0x13 | 0x20..0xf20);
        let expected = if is_cleared {
            0
        } else {
            address.to_le_bytes()[0]
        };
        assert_eq!(byte, expected, "at {address:#x}");
    }
    let outside = Buffers::new(&[buffer(4095, 2)]).clear(&memory);
    assert!(matches!(outside, Err(QueueError::Memory(_))));
}

proptest! {
    /// Compares the split with a list of all addresses.
    #[test]
    fn taking_keeps_every_byte_in_order(
        list in prop::collection::vec((0_u64..4000, 1_u64..20), 0..8),
        sizes in prop::collection::vec(0_u64..30, 0..8),
    ) {
        let list: Vec<_> = list
            .into_iter()
            .map(|(address, size)| buffer(address, size))
            .collect();
        let addresses = |buffers: Buffers<'_>| -> Vec<u64> {
            let parts = buffers.parts();
            parts
                .flat_map(|part| (part.address.as_u64()..).take(part.size.as_usize()))
                .collect()
        };
        let mut buffers = Buffers::new(&list);
        let mut expected = addresses(buffers);
        for size in sizes {
            let before = buffers.size();
            match buffers.take(ByteSize::from_bytes(size)) {
                Ok(front) => {
                    let rest = expected.split_off(usize::try_from(size)?);
                    prop_assert_eq!(addresses(front), expected);
                    expected = rest;
                }
                Err(_) => prop_assert!(before < ByteSize::from_bytes(size)),
            }
            prop_assert_eq!(addresses(buffers), expected.clone());
        }
    }
}
