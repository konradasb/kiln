//! qcow2, the format of QEMU.
//!
//! The specification is `docs/interop/qcow2.rst` of QEMU. The disk consists of clusters, and a
//! table with two levels contains the location of each cluster. This module reads both levels once.
//!
//! Reference counts, internal snapshots and dirty bitmaps matter only to programs that write to the
//! image, so this module ignores them.

mod cluster_entry;
mod header;

use std::ffi::OsStr;
use std::fs::File;
use std::os::unix::ffi::OsStrExt;

use cluster_entry::ClusterEntry;
use header::{BackingFile, BackingFormat, Header};
use kiln_units::ByteSize;
use zerocopy::big_endian::U64;
use zerocopy::{FromBytes, FromZeros};

use crate::image_map::{ImageMap, SECTOR_SIZE};
use crate::map_builder::{MAX_EXTENTS, MapBuilder};
use crate::references::{FileSet, shown};
use crate::source_file::SourceFile;
use crate::{FormatError, ImageOutline};

/// The maximum size of all level 2 tables of a chain. They then describe 4 TiB of data in clusters
/// of 64 KiB. A malicious image could otherwise keep Kiln busy for hours, because its level 1 table
/// can name the same table any number of times.
const MAX_TABLES_SIZE: u64 = 512 << 20;

/// The maximum number of entries of a level 1 table, which is also the limit of QEMU: 32 MiB.
const MAX_LEVEL_1_ENTRIES: u64 = 4 << 20;

/// Returns whether a file starts with the signature of a qcow2 image.
pub(crate) fn has_signature(file: &File) -> bool {
    let file = SourceFile::new(file, 0);
    let signature = file.and_then(|file| file.read::<[u8; 4]>(0, "header"));
    signature.is_ok_and(|signature| signature == header::SIGNATURE)
}

/// Reads the header of an image.
pub(crate) fn outline(image: &File) -> Result<ImageOutline, FormatError> {
    let header = Header::read(&SourceFile::new(image, 0)?)?;
    let backing = header.backing.iter().map(|backing| &backing.name);
    let references = header.data_file.iter().chain(backing);
    Ok(ImageOutline {
        size: ByteSize::from_bytes(header.sector_count.saturating_mul(SECTOR_SIZE)),
        cluster_size: Some(ByteSize::from_bytes(1 << header.cluster_bits)),
        references: references
            .map(|name| shown(OsStr::from_bytes(name)))
            .collect(),
    })
}

/// Reads the map of an image and its chain of backing files.
pub(crate) fn read(image: &File, files: &mut FileSet<'_>) -> Result<ImageMap, FormatError> {
    let (mut tables_left, mut extent_count) = (MAX_TABLES_SIZE, 0_usize);
    // The images from the highest to the lowest, with the name of each referenced one. Each file
    // can occur only once, so the chain has an end.
    let mut chain: Vec<(Option<Vec<u8>>, MapBuilder, u64)> = Vec::new();
    let mut next = SourceFile::new(image, 0)?;
    let mut name = None;
    let mut lowest = None;
    loop {
        let within = |error| in_file(name.as_deref(), error);
        let header = Header::read(&next).map_err(within)?;
        let data = match &header.data_file {
            Some(name) => files.take(name).map_err(within)?,
            None => next,
        };
        let map = read_clusters(&header, &next, &data, &mut tables_left).map_err(within)?;
        extent_count = extent_count.saturating_add(map.extent_count());
        if extent_count > MAX_EXTENTS {
            return Err(FormatError::TooLarge);
        }
        chain.push((name.clone(), map, header.sector_count));
        let Some(BackingFile {
            name: backing,
            format,
        }) = header.backing
        else {
            break;
        };
        let file = files.take(&backing).map_err(within)?;
        match format {
            BackingFormat::Raw => {
                lowest = Some(raw_map(&file).map_err(|error| in_file(Some(&backing), error))?);
                break;
            }
            BackingFormat::Qcow2 => (next, name) = (file, Some(backing)),
        }
    }
    for (name, map, sector_count) in chain.into_iter().rev() {
        let map = map.finish(sector_count, lowest.take());
        lowest = Some(map.map_err(|error| in_file(name.as_deref(), error))?);
    }
    Ok(lowest.unwrap_or_default())
}

/// Adds the name of a referenced file to its error.
fn in_file(name: Option<&[u8]>, error: FormatError) -> FormatError {
    match name {
        None => error,
        Some(name) => FormatError::InReferencedFile {
            name: shown(OsStr::from_bytes(name)),
            source: Box::new(error),
        },
    }
}

/// Returns the map of a raw file. QEMU reads zeros after the end of a file within a sector.
fn raw_map(file: &SourceFile<'_>) -> Result<ImageMap, FormatError> {
    let sector_count = file.size.div_ceil(SECTOR_SIZE);
    let mut map = MapBuilder::default();
    map.push_data(sector_count, file, 0, "content")?;
    map.finish(sector_count, None)
}

/// Reads the locations of all clusters in the tables of `image`. `data` contains the clusters.
fn read_clusters(
    header: &Header,
    image: &SourceFile<'_>,
    data: &SourceFile<'_>,
    tables_left: &mut u64,
) -> Result<MapBuilder, FormatError> {
    let mut map = MapBuilder::default();
    let mut table = Vec::new();
    for entry in read_level_1(header, image)? {
        let sectors_left = header.sector_count.saturating_sub(map.sector_count());
        let covered = header.sectors_per_table().min(sectors_left);
        let Some(position) = header.table_position(entry.get())? else {
            map.push_missing(covered)?;
            continue;
        };
        let count = covered.div_ceil(header.sectors_per_cluster());
        let size = count.saturating_mul(header.entry_size());
        *tables_left = tables_left.checked_sub(size).ok_or(FormatError::TooLarge)?;
        // The size is at most that of a cluster.
        table.resize(usize::try_from(size).unwrap_or(0), 0);
        image.read_into(position, &mut table, "level 2 table")?;
        read_level_2(header, &table, data, &mut map)?;
    }
    Ok(map)
}

/// Reads the part of the level 1 table that describes the disk.
fn read_level_1(header: &Header, image: &SourceFile<'_>) -> Result<Vec<U64>, FormatError> {
    let count = header.sector_count.div_ceil(header.sectors_per_table());
    if count > MAX_LEVEL_1_ENTRIES {
        return Err(FormatError::TooLarge);
    }
    if count > header.level_1_count.into() {
        return Err(FormatError::InvalidField {
            field: "size of the level 1 table",
            value: header.level_1_count.into(),
        });
    }
    // The limit is much smaller than the address space.
    let mut entries = vec![U64::new_zeroed(); usize::try_from(count).unwrap_or(0)];
    image.read_array(header.level_1_position, &mut entries, "level 1 table")?;
    Ok(entries)
}

/// Adds the clusters of a level 2 table to the map.
fn read_level_2(
    header: &Header,
    table: &[u8],
    data: &SourceFile<'_>,
    map: &mut MapBuilder,
) -> Result<(), FormatError> {
    // The size of an entry is 8 or 16 bytes.
    let entry_size = usize::try_from(header.entry_size()).unwrap_or(8);
    for entry in table.chunks_exact(entry_size) {
        let (location, rest) = U64::ref_from_prefix(entry).unwrap_or((&U64::ZERO, &[]));
        let subclusters = U64::ref_from_bytes(rest).map_or(0, |bitmap| bitmap.get());
        ClusterEntry::new(header, location.get(), subclusters)?.add_to(map, header, data)?;
    }
    Ok(())
}
