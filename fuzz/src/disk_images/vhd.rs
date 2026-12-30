//! VHD images.

use arbitrary::Arbitrary;
use kiln_image_formats::writer::{VhdBlock, VhdSettings, correct_vhd_checksums, write_vhd};
use kiln_image_formats::{ImageFormat, SECTOR_SIZE};
use kiln_test_files::TestDirectory;

use super::{Changes, check, create};

/// A VHD image.
#[derive(Arbitrary, Debug)]
struct VhdInput<'data> {
    /// The size of the disk in sectors.
    sector_count: u16,
    /// The exponent of the block size, relative to the minimum, unless the disk is fixed.
    block_bits: Option<u8>,
    /// The blocks: their index, their content and their bitmap.
    blocks: Vec<(u16, u8, &'data [u8])>,
    /// The modifications of the image.
    changes: Changes<'data>,
    /// Whether the checksums are correct nevertheless.
    has_checksums: bool,
}

/// Reads an arbitrary VHD image.
pub fn vhd(data: &[u8]) {
    let Some(input) = crate::input::<VhdInput<'_>>(data) else {
        return;
    };
    let directory = TestDirectory::new("fuzz");
    let image = create(&directory.join("image"));
    let size = u64::from(input.sector_count) * SECTOR_SIZE;
    let block_size = input.block_bits.map(|bits| 512 << (bits % 12));
    let block_count = block_size.map_or(1, |block_size| size.div_ceil(block_size.into()));
    let content_size = block_size.map_or(size, u64::from);
    let contents: Vec<_> = input.blocks.iter().take(10).collect();
    let contents: Vec<_> = contents
        .iter()
        .filter(|_| block_count > 0)
        .map(|(index, byte, bitmap)| {
            let index = u32::try_from(u64::from(*index) % block_count).unwrap();
            let content = vec![*byte; usize::try_from(content_size).unwrap()];
            (index, content, *bitmap)
        })
        .collect();
    let blocks: Vec<_> = contents
        .iter()
        .map(|(index, content, written)| VhdBlock {
            index: *index,
            written,
            content,
        })
        .collect();
    write_vhd(&image, VhdSettings { size, block_size }, &blocks).unwrap();
    input.changes.apply(&image);
    if input.has_checksums {
        // The file can be too small.
        let _ = correct_vhd_checksums(&image);
    }
    check(ImageFormat::Vhd, [&image, &image], false);
}
