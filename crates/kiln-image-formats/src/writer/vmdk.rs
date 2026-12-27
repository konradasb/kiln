//! A writer of the extents and descriptors of VMDK images.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

use miniz_oxide::deflate::compress_to_vec_zlib;

/// The size of a sector.
const SECTOR: u64 = 512;

/// The number of entries of a grain table.
const TABLE_LENGTH: u64 = 512;

/// The settings of a sparse extent.
#[derive(Clone, Debug)]
pub struct VmdkSettings {
    /// The number of sectors.
    pub sector_count: u64,
    /// The size of a grain in sectors.
    pub grain_size: u64,
    /// Whether the grains are compressed, as in the type `streamOptimized`. The position of the
    /// grain directory is then only in the footer.
    pub is_compressed: bool,
    /// The descriptor, if the extent is the whole image.
    pub descriptor: Option<String>,
}

/// A grain of a sparse extent.
#[derive(Clone, Copy, Debug)]
pub struct VmdkGrain<'content> {
    /// The index of the grain in the extent.
    pub index: u64,
    /// The content, or nothing for a grain with an entry for zeros.
    pub content: Option<&'content [u8]>,
}

/// Returns a descriptor with the lines of the extents.
#[must_use]
pub fn vmdk_descriptor(create_type: &str, extents: &[String]) -> String {
    let extents = extents.join("\n");
    format!(
        "# Disk DescriptorFile\nversion=1\nCID=12345678\nparentCID=ffffffff\n\
         createType=\"{create_type}\"\n\n# Extent description\n{extents}\n\n\
         # The Disk Data Base\n#DDB\n\nddb.adapterType = \"ide\"\n"
    )
}

/// Writes a sparse extent to an empty file. The grains are in the order of the list.
///
/// # Errors
///
/// Fails if the file cannot be written.
pub fn write_vmdk_extent(
    file: &File,
    settings: &VmdkSettings,
    grains: &[VmdkGrain<'_>],
) -> io::Result<()> {
    let descriptor = settings.descriptor.as_deref().unwrap_or_default();
    // The header, the descriptor of up to 4 KiB, and the grains.
    file.write_all_at(descriptor.as_bytes(), SECTOR)?;
    let mut end = 9;
    let grain_count = settings.sector_count.div_ceil(settings.grain_size);
    let mut table = vec![0_u32; usize::try_from(grain_count).unwrap_or(0)];
    for grain in grains {
        let index = usize::try_from(grain.index).unwrap_or(usize::MAX);
        let Some(content) = grain.content else {
            table[index] = 1;
            continue;
        };
        table[index] = u32::try_from(end).unwrap_or(u32::MAX);
        let stored = if settings.is_compressed {
            let compressed = compress_to_vec_zlib(content, 6);
            let mut stored = (grain.index * settings.grain_size).to_le_bytes().to_vec();
            stored.extend(u32::try_from(compressed.len()).unwrap_or(0).to_le_bytes());
            stored.extend(compressed);
            stored
        } else {
            content.to_vec()
        };
        file.write_all_at(&stored, end * SECTOR)?;
        end += u64::try_from(stored.len()).unwrap_or(0).div_ceil(SECTOR);
    }
    let mut directory = Vec::new();
    for part in table.chunks(512) {
        directory.push(u32::try_from(end).unwrap_or(u32::MAX));
        file.write_all_at(&little_endian(part), end * SECTOR)?;
        end += TABLE_LENGTH * 4 / SECTOR;
    }
    file.write_all_at(&little_endian(&directory), end * SECTOR)?;
    let directory_position = end;
    end += u64::try_from(directory.len()).unwrap_or(0).div_ceil(128);
    if !settings.is_compressed {
        file.set_len(end * SECTOR)?;
        return file.write_all_at(&header(settings, directory_position), 0);
    }
    // The footer has a marker in front of it, and one for the end of the stream behind it.
    file.write_all_at(&header(settings, u64::MAX), 0)?;
    file.write_all_at(&header(settings, directory_position), (end + 1) * SECTOR)?;
    file.set_len((end + 3) * SECTOR)
}

/// Returns numbers as bytes.
fn little_endian(numbers: &[u32]) -> Vec<u8> {
    numbers
        .iter()
        .flat_map(|entry| entry.to_le_bytes())
        .collect()
}

/// Returns the header or the footer.
fn header(settings: &VmdkSettings, directory_position: u64) -> Vec<u8> {
    let flags = if settings.is_compressed { 0x3_0005 } else { 5 };
    let (position, size) = settings.descriptor.as_ref().map_or((0, 0), |_| (1, 8));
    let mut header = b"KDMV".to_vec();
    header.extend(if settings.is_compressed { 3_u32 } else { 1 }.to_le_bytes());
    header.extend(u32::to_le_bytes(flags));
    for field in [settings.sector_count, settings.grain_size, position, size] {
        header.extend(field.to_le_bytes());
    }
    header.extend(512_u32.to_le_bytes());
    for field in [0, directory_position, 9] {
        header.extend(field.to_le_bytes());
    }
    header.push(0);
    header.extend(b"\n \r\n");
    header.extend(u16::from(settings.is_compressed).to_le_bytes());
    header.resize(512, 0);
    header
}
