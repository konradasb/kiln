use proptest::prelude::*;

use super::*;

const CAPACITY: usize = 16 << 10;
const FILE_SIZE: usize = 100_000;

/// Returns any supported alignment.
fn alignments() -> impl Strategy<Value = Alignment> {
    (0_u32..=12, 0_u32..=12)
        .prop_map(|(memory, block)| Alignment::new(1 << memory, 1 << block).unwrap())
}

/// Returns the range of a transfer in the file, after the checks that the kernel makes.
fn blocks_of(transfer: &BlockTransfer, alignment: Alignment) -> std::ops::Range<usize> {
    assert!(transfer.size() <= CAPACITY);
    let buffer = Segment {
        address: 0,
        size: transfer.size(),
    };
    assert!(alignment.accepts(transfer.position(), [buffer]));
    let start = usize::try_from(transfer.position()).unwrap();
    start..start + transfer.size()
}

proptest! {
    /// Executes a write in steps, each of which can end early after any whole block.
    #[test]
    fn a_write_changes_only_its_own_bytes(
        alignment in alignments(),
        start in 0..FILE_SIZE,
        size in 1..FILE_SIZE,
        block_limits in prop::collection::vec(1_usize..40, 1..20),
    ) {
        let block = usize::from(alignment.block_size());
        let mut file = vec![1_u8; (2 * FILE_SIZE).next_multiple_of(4096)];
        let mut expected = file.clone();
        expected[start..start + size].fill(2);
        let mut limits = block_limits.into_iter().cycle();
        let mut done = 0;
        while done < size {
            let position = u64::try_from(start + done).unwrap();
            let transfer = BlockTransfer::of_write(position, size - done, alignment, CAPACITY);
            let range = blocks_of(&transfer, alignment);
            let mut buffer = if transfer.needs_old_content() {
                prop_assert_eq!(transfer.size(), block);
                file[range.clone()].to_vec()
            } else {
                vec![0; transfer.size()]
            };
            buffer[transfer.skipped()..][..transfer.wanted()].fill(2);
            let written = transfer.size().min(limits.next().unwrap() * block);
            file[range][..written].copy_from_slice(&buffer[..written]);
            let completed = transfer.completed(written);
            prop_assert!(completed > 0);
            done += completed;
        }
        prop_assert!(file == expected);
    }

    /// Executes a read in steps, of a file that ends at any byte after the request.
    #[test]
    fn a_read_returns_its_own_bytes(
        alignment in alignments(),
        start in 0..FILE_SIZE,
        size in 1..FILE_SIZE,
        tail in 0_usize..5000,
    ) {
        let file: Vec<u8> = (0..251).cycle().take(start + size + tail).collect();
        let mut read: Vec<u8> = Vec::new();
        while read.len() < size {
            let position = u64::try_from(start + read.len()).unwrap();
            let left = size - read.len();
            let transfer = BlockTransfer::of_read(position, left, alignment, CAPACITY);
            let range = blocks_of(&transfer, alignment);
            let content = &file[range.start..range.end.min(file.len())];
            let completed = transfer.completed(content.len());
            prop_assert!(completed > 0);
            read.extend(&content[transfer.skipped()..][..completed]);
        }
        prop_assert!(read == file[start..start + size]);
    }
}

#[test]
fn every_part_of_a_request_must_be_aligned() {
    let alignment = Alignment::new(4, 512).unwrap();
    let segment = |address, size| Segment { address, size };
    assert!(alignment.accepts(1024, [segment(0x1004, 512), segment(0x2000, 1024)]));
    assert!(!alignment.accepts(1000, [segment(0x1000, 512)]));
    assert!(!alignment.accepts(1024, [segment(0x1002, 512)]));
    // The total is aligned, but not each buffer.
    assert!(!alignment.accepts(1024, [segment(0x1000, 256), segment(0x2000, 256)]));
}

#[test]
fn a_transfer_that_ends_early_can_complete_nothing() {
    let transfer = BlockTransfer::of_read(1000, 100, Alignment::MAX, CAPACITY);
    assert_eq!((transfer.position(), transfer.skipped()), (0, 1000));
    assert_eq!(transfer.completed(1000), 0);
    assert_eq!(transfer.completed(1050), 50);
    assert_eq!(transfer.completed(4096), 100);
}
