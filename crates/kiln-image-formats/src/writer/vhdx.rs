//! A writer of VHDX images.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

use crate::vhdx::crc32c;

/// The unit of all positions.
const MIB: u64 = 1 << 20;

/// The settings of an image.
#[derive(Clone, Copy, Debug)]
pub struct VhdxSettings {
    /// The size of the disk in bytes.
    pub size: u64,
    /// The size of a block in bytes, at least 1 MiB.
    pub block_size: u32,
    /// The size of a logical sector in bytes.
    pub sector_size: u32,
    /// Whether the missing blocks are in another image.
    pub has_parent: bool,
    /// Whether the log contains changes.
    pub has_log: bool,
}

/// A block of the disk.
#[derive(Clone, Copy, Debug)]
pub struct VhdxBlock<'content> {
    /// The index of the block in the disk.
    pub index: u64,
    /// The content.
    pub content: VhdxContent<'content>,
}

/// The content of a block.
#[derive(Clone, Copy, Debug)]
pub enum VhdxContent<'content> {
    /// The block is in the file.
    Present(&'content [u8]),
    /// The block has this state, and no content.
    State(u8),
}

impl Default for VhdxSettings {
    fn default() -> Self {
        Self {
            size: 0,
            block_size: 1 << 20,
            sector_size: 512,
            has_parent: false,
            has_log: false,
        }
    }
}

/// Writes an image to an empty file. The blocks are in the order of the list.
///
/// The log is in the second MiB, the metadata in the third, and the table of blocks starts in the
/// fourth.
///
/// # Errors
///
/// Fails if the file cannot be written.
pub fn write_vhdx(file: &File, settings: VhdxSettings, blocks: &[VhdxBlock<'_>]) -> io::Result<()> {
    file.write_all_at(b"vhdxfile", 0)?;
    for (position, number) in [(64 << 10, 1), (128 << 10, 2)] {
        file.write_all_at(&header(number, settings.has_log), position)?;
    }
    file.write_all_at(&metadata(settings), 2 * MIB)?;

    let block_size = u64::from(settings.block_size);
    let blocks_per_chunk = (u64::from(settings.sector_size) << 23) / block_size;
    let count = settings.size.div_ceil(block_size);
    let table_size = (8 * (count + count / blocks_per_chunk + 1)).next_multiple_of(MIB);
    let mut end = 3 * MIB + table_size;
    file.set_len(end)?;
    for block in blocks {
        let entry = match block.content {
            VhdxContent::Present(content) => {
                file.write_all_at(content, end)?;
                let entry = end | 6;
                end += block_size;
                entry
            }
            VhdxContent::State(state) => state.into(),
        };
        let position = 8 * (block.index + block.index / blocks_per_chunk);
        file.write_all_at(&entry.to_le_bytes(), 3 * MIB + position)?;
    }
    let regions = regions(u32::try_from(table_size).unwrap_or(u32::MAX));
    file.write_all_at(&regions, 192 << 10)?;
    file.write_all_at(&regions, 256 << 10)
}

/// Corrects the checksums of both headers and both tables of regions, after a change of the file.
///
/// # Errors
///
/// Fails if the file is too small, or cannot be written.
pub fn correct_vhdx_checksums(file: &File) -> io::Result<()> {
    for (position, size) in [(64, 4), (128, 4), (192, 64), (256, 64)] {
        let mut bytes = vec![0; size << 10];
        file.read_exact_at(&mut bytes, position << 10)?;
        file.write_all_at(&with_checksum(bytes, size << 10), position << 10)?;
    }
    Ok(())
}

/// Returns a header.
fn header(number: u64, has_log: bool) -> Vec<u8> {
    let mut header = b"head\0\0\0\0".to_vec();
    header.extend(number.to_le_bytes());
    header.extend([1; 32]);
    header.extend([u8::from(has_log); 16]);
    header.extend([0, 0, 1, 0]);
    header.extend((1_u32 << 20).to_le_bytes());
    header.extend(MIB.to_le_bytes());
    with_checksum(header, 4 << 10)
}

/// Returns the table of regions.
fn regions(table_size: u32) -> Vec<u8> {
    let mut regions = b"regi\0\0\0\0".to_vec();
    regions.extend([2, 0, 0, 0, 0, 0, 0, 0]);
    let metadata = guid(0x8b7c_a206, 0x4790, 0x4b9a, 0xb8fe_575f_050f_886e);
    let table = guid(0x2dc2_7766, 0xf623, 0x4200, 0x9d64_115e_9bfd_4a08);
    for (id, position, size) in [(metadata, 2 * MIB, 1 << 20), (table, 3 * MIB, table_size)] {
        regions.extend(id);
        regions.extend(position.to_le_bytes());
        regions.extend(size.to_le_bytes());
        regions.extend(1_u32.to_le_bytes());
    }
    with_checksum(regions, 64 << 10)
}

/// Returns the start of the metadata region, with the table and the items.
fn metadata(settings: VhdxSettings) -> Vec<u8> {
    let flags = u32::from(settings.has_parent) << 1;
    let parameters = [settings.block_size.to_le_bytes(), flags.to_le_bytes()].concat();
    let items = [
        (
            guid(0xcaa1_6737, 0xfa36, 0x4d43, 0xb3b6_33f0_aa44_e76b),
            parameters,
        ),
        (
            guid(0x2fa5_4224, 0xcd1b, 0x4876, 0xb211_5dbe_d83b_f4b8),
            settings.size.to_le_bytes().to_vec(),
        ),
        (
            guid(0x8141_bf1d, 0xa96f, 0x4709, 0xba47_f233_a8fa_ab5f),
            settings.sector_size.to_le_bytes().to_vec(),
        ),
    ];
    let mut table = b"metadata\0\0\x03\0".to_vec();
    table.resize(32, 0);
    let mut contents = Vec::new();
    for (id, content) in items {
        let position = (64_u32 << 10) + u32::try_from(contents.len()).unwrap_or(0);
        table.extend(id);
        table.extend(position.to_le_bytes());
        table.extend(u32::try_from(content.len()).unwrap_or(0).to_le_bytes());
        table.extend([4, 0, 0, 0, 0, 0, 0, 0]);
        contents.extend(content);
    }
    table.resize(64 << 10, 0);
    table.extend(contents);
    table
}

/// Returns an ID. The first three parts are little-endian, and the last one is big-endian.
fn guid(first: u32, second: u16, third: u16, rest: u64) -> [u8; 16] {
    let mut id = [0; 16];
    id[..4].copy_from_slice(&first.to_le_bytes());
    id[4..6].copy_from_slice(&second.to_le_bytes());
    id[6..8].copy_from_slice(&third.to_le_bytes());
    id[8..].copy_from_slice(&rest.to_be_bytes());
    id
}

/// Adds zeros up to this size, and writes the checksum to bytes 4 to 7.
fn with_checksum(mut bytes: Vec<u8>, size: usize) -> Vec<u8> {
    bytes.resize(size, 0);
    bytes[4..8].fill(0);
    let checksum = crc32c(&bytes);
    bytes[4..8].copy_from_slice(&checksum.to_le_bytes());
    bytes
}
