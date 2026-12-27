//! A writer of VHD images.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

use crate::vhd::checksum;

/// The settings of an image.
#[derive(Clone, Copy, Debug)]
pub struct VhdSettings {
    /// The size of the disk in bytes.
    pub size: u64,
    /// The size of a block, or `None` for a fixed disk.
    pub block_size: Option<u32>,
}

/// A block of a dynamic disk.
#[derive(Clone, Copy, Debug)]
pub struct VhdBlock<'content> {
    /// The index of the block in the disk.
    pub index: u32,
    /// The bitmap of the written sectors. The highest bit is the first sector. Missing bytes have the
    /// value 255.
    pub written: &'content [u8],
    /// The content of all sectors.
    pub content: &'content [u8],
}

/// Writes an image to an empty file. The blocks are in the order of the list. For a fixed disk, the
/// first block contains the disk.
///
/// # Errors
///
/// Fails if the file cannot be written.
pub fn write_vhd(file: &File, settings: VhdSettings, blocks: &[VhdBlock<'_>]) -> io::Result<()> {
    let Some(block_size) = settings.block_size else {
        for block in blocks.iter().take(1) {
            file.write_all_at(block.content, 0)?;
        }
        return file.write_all_at(&footer(settings.size, 2, u64::MAX), settings.size);
    };
    let count = u32::try_from(settings.size.div_ceil(block_size.into())).unwrap_or(u32::MAX);
    let table_position = 512 + 1024;
    let mut table = vec![u8::MAX; (4 * usize::try_from(count).unwrap_or(0)).next_multiple_of(512)];
    let bitmap_size = (block_size / 512).div_ceil(8).next_multiple_of(512);
    let table_size = u64::try_from(table.len()).unwrap_or(0);
    let mut end = table_position + table_size;
    for block in blocks {
        let mut bitmap = vec![u8::MAX; usize::try_from(bitmap_size).unwrap_or(0)];
        for (byte, written) in bitmap.iter_mut().zip(block.written) {
            *byte = *written;
        }
        file.write_all_at(&bitmap, end)?;
        file.write_all_at(block.content, end + u64::from(bitmap_size))?;
        let start = usize::try_from(block.index).unwrap_or(0) * 4;
        let sector = u32::try_from(end / 512).unwrap_or(u32::MAX);
        table[start..start + 4].copy_from_slice(&sector.to_be_bytes());
        end += u64::from(bitmap_size + block_size);
    }
    let footer = footer(settings.size, 3, 512);
    file.write_all_at(&footer, 0)?;
    file.write_all_at(&header(table_position, count, block_size), 512)?;
    file.write_all_at(&table, table_position)?;
    file.write_all_at(&footer, end)
}

/// Corrects the checksums of the footer and of the header behind the first sector, after a change of
/// the file.
///
/// # Errors
///
/// Fails if the file is too small, or cannot be written.
pub fn correct_vhd_checksums(file: &File) -> io::Result<()> {
    let end = file.metadata()?.len();
    let footer = end.checked_sub(512).ok_or(io::ErrorKind::UnexpectedEof)?;
    for (position, size, offset) in [(footer, 512, 64_u8), (512, 1024, 36)] {
        let mut bytes = vec![0; size];
        file.read_exact_at(&mut bytes, position)?;
        bytes[offset.into()..][..4].fill(0);
        let checksum = checksum(&bytes, 0);
        file.write_all_at(&checksum.to_be_bytes(), position + u64::from(offset))?;
    }
    Ok(())
}

/// Returns the footer.
fn footer(size: u64, kind: u32, header_position: u64) -> Vec<u8> {
    let mut footer = b"conectix".to_vec();
    footer.extend(2_u32.to_be_bytes());
    footer.extend(0x0001_0000_u32.to_be_bytes());
    footer.extend(header_position.to_be_bytes());
    footer.extend([0; 16]);
    footer.extend(size.to_be_bytes());
    footer.extend(size.to_be_bytes());
    footer.extend([0; 4]);
    footer.extend(kind.to_be_bytes());
    with_checksum(footer, 512)
}

/// Returns the header of a dynamic disk.
fn header(table_position: u64, count: u32, block_size: u32) -> Vec<u8> {
    let mut header = b"cxsparse".to_vec();
    header.extend(u64::MAX.to_be_bytes());
    header.extend(table_position.to_be_bytes());
    header.extend(0x0001_0000_u32.to_be_bytes());
    header.extend(count.to_be_bytes());
    header.extend(block_size.to_be_bytes());
    with_checksum(header, 1024)
}

/// Adds the checksum, and zeros up to this size.
fn with_checksum(mut bytes: Vec<u8>, size: usize) -> Vec<u8> {
    let checksum = checksum(&bytes, 0);
    bytes.extend(checksum.to_be_bytes());
    bytes.resize(size, 0);
    bytes
}
