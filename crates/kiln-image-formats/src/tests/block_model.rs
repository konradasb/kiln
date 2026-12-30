//! A comparison of arbitrary VHD and VHDX images with an array in memory.

use kiln_test_files::unlinked_file;
use proptest::prelude::*;

use super::*;
use crate::writer::{
    VhdBlock, VhdSettings, VhdxBlock, VhdxContent, VhdxSettings, write_vhd, write_vhdx,
};

/// Returns different indexes below `count` in an arbitrary order.
fn indexes(count: u32) -> impl Strategy<Value = Vec<u32>> {
    let all: Vec<u32> = (0..count).collect();
    let length = 0..=all.len();
    prop::sample::subsequence(all, length).prop_shuffle()
}

proptest! {
    #[test]
    fn a_vhd_image_has_the_content_of_its_blocks(
        block_bits in 9..=14_u32,
        order in indexes(30),
        bitmaps in prop::collection::vec(any::<[u8; 4]>(), 30),
        missing in 0..32_u64,
    ) {
        let block_size = 1_usize << block_bits;
        let sectors_per_block = block_size / 512;
        let missing = missing % u64::try_from(sectors_per_block).unwrap();
        let size = (30 << block_bits) - missing * 512;
        let mut disk = vec![0; 30 * block_size];
        let contents: Vec<_> = (0..30).map(|index| pattern(index, block_size)).collect();
        let mut blocks = Vec::new();
        for index in order {
            let position = usize::try_from(index).unwrap();
            let (written, content) = (&bitmaps[position], &contents[position]);
            for sector in 0..sectors_per_block {
                if written[sector / 8] << (sector % 8) & 0x80 != 0 {
                    let range = sector * 512..(sector + 1) * 512;
                    let start = position * block_size;
                    disk[start..start + block_size][range.clone()]
                        .copy_from_slice(&content[range]);
                }
            }
            blocks.push(VhdBlock { index, written, content });
        }
        disk.truncate(usize::try_from(size).unwrap());
        let block_size = Some(1 << block_bits);
        let file = unlinked_file(b"");
        write_vhd(&file, VhdSettings { size, block_size }, &blocks).unwrap();
        prop_assert!(content_of(ImageFormat::Vhd, &file, &[]) == disk);
    }
}

proptest! {
    // The blocks have at least 1 MiB.
    #![proptest_config(ProptestConfig::with_cases(16))]
    #[test]
    fn a_vhdx_image_has_the_content_of_its_blocks(
        order in indexes(6),
        states in prop::collection::vec(0..8_u8, 6),
        missing in 0..2048_u64,
    ) {
        const BLOCK: usize = 1 << 20;
        let size = (6 << 20) - missing * 512;
        let mut disk = vec![0; 6 * BLOCK];
        let contents: Vec<_> = (0..6).map(|index| pattern(index, BLOCK)).collect();
        let mut blocks = Vec::new();
        for index in order {
            let position = usize::try_from(index).unwrap();
            let content = if states[position] < 4 {
                VhdxContent::State(states[position])
            } else {
                let target = &mut disk[position * BLOCK..(position + 1) * BLOCK];
                target.copy_from_slice(&contents[position]);
                VhdxContent::Present(&contents[position])
            };
            blocks.push(VhdxBlock { index: index.into(), content });
        }
        disk.truncate(usize::try_from(size).unwrap());
        let file = unlinked_file(b"");
        let settings = VhdxSettings { size, ..VhdxSettings::default() };
        write_vhdx(&file, settings, &blocks).unwrap();
        prop_assert!(content_of(ImageFormat::Vhdx, &file, &[]) == disk);
    }
}
