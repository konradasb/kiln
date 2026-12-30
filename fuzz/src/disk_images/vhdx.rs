//! VHDX images.

use std::os::unix::fs::FileExt;

use arbitrary::Arbitrary;
use kiln_image_formats::writer::{
    VhdxBlock, VhdxContent, VhdxSettings, correct_vhdx_checksums, write_vhdx,
};
use kiln_image_formats::{ImageFormat, SECTOR_SIZE};
use kiln_test_files::TestDirectory;

use super::{Changes, check, create};

/// The maximum number of blocks.
const MAX_BLOCKS: u64 = 5000;

/// A VHDX image.
#[derive(Arbitrary, Debug)]
struct VhdxInput<'data> {
    /// The size of the disk in sectors.
    sector_count: u32,
    /// The blocks: their index, and their state or the first byte of their content.
    blocks: Vec<(u16, Result<u8, u8>)>,
    /// The modifications of the image.
    changes: Changes<'data>,
    /// Modifications in the first pages of the headers, the metadata and the table of blocks.
    targeted_changes: Vec<(u8, u8, u64)>,
    /// Whether the checksums are correct nevertheless.
    has_checksums: bool,
}

/// Reads an arbitrary VHDX image.
pub fn vhdx(data: &[u8]) {
    /// The positions of the structures: headers, tables of regions, metadata, its items, and the
    /// table of blocks.
    const STRUCTURES: [u64; 7] = [64, 128, 192, 256, 2 << 10, (2 << 10) + 64, 3 << 10];
    let Some(input) = crate::input::<VhdxInput<'_>>(data) else {
        return;
    };
    let directory = TestDirectory::new("fuzz");
    let image = create(&directory.join("image"));
    let sector_count = u64::from(input.sector_count) % ((MAX_BLOCKS << 20) / SECTOR_SIZE);
    let settings = VhdxSettings {
        size: sector_count * SECTOR_SIZE,
        ..VhdxSettings::default()
    };
    let block_count = settings.size.div_ceil(1 << 20);
    let blocks = input.blocks.iter().filter(|_| block_count > 0).take(10);
    let blocks: Vec<_> = blocks
        .map(|(index, content)| VhdxBlock {
            index: u64::from(*index) % block_count,
            content: match content {
                Ok(byte) => VhdxContent::Present(std::slice::from_ref(byte)),
                Err(state) => VhdxContent::State(state % 8),
            },
        })
        .collect();
    write_vhdx(&image, settings, &blocks).unwrap();
    // The writer writes only the first byte of each block.
    let size = image.metadata().unwrap().len();
    image.set_len(size.next_multiple_of(1 << 20)).unwrap();
    input.changes.apply(&image);
    for (structure, field, value) in &input.targeted_changes {
        let start = STRUCTURES[usize::from(*structure) % STRUCTURES.len()] << 10;
        let position = start + u64::from(*field) * 4;
        image.write_all_at(&value.to_le_bytes(), position).unwrap();
    }
    if input.has_checksums {
        // The file can be too small.
        let _ = correct_vhdx_checksums(&image);
    }
    check(ImageFormat::Vhdx, [&image, &image], false);
}
