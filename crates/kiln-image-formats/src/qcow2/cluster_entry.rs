//! The entries of a level 2 table, which contain the locations of the clusters.

use super::header::{Header, invalid};
use crate::FormatError;
use crate::image_map::SECTOR_SIZE;
use crate::map_builder::MapBuilder;
use crate::source_file::SourceFile;

/// The bits of an entry for a cluster that is not compressed.
mod bit {
    /// The cluster contains zeros. Only in version 3, and only without subclusters.
    pub(super) const IS_ZERO: u64 = 1 << 0;
    /// The position of the cluster.
    pub(super) const POSITION: u64 = 0x00ff_ffff_ffff_fe00;
    /// The cluster is compressed, and the other bits have a different meaning.
    pub(super) const IS_COMPRESSED: u64 = 1 << 62;
    /// The cluster has a reference count of one. In an external data file, the cluster exists.
    pub(super) const IS_UNSHARED: u64 = 1 << 63;
}

/// The number of subclusters of a cluster.
const SUBCLUSTER_COUNT: u32 = 32;

/// The location of a cluster.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ClusterEntry {
    /// The image does not contain the cluster.
    Missing,
    /// The cluster contains zeros.
    Zeros,
    /// The cluster is at this position.
    At(u64),
    /// The cluster is compressed.
    Compressed {
        /// The position of the first byte.
        position: u64,
        /// The maximum size.
        size: u32,
    },
    /// The subclusters have different locations.
    Divided {
        /// The position of the cluster, if any subcluster is allocated.
        position: Option<u64>,
        /// A bit for each subcluster that is allocated.
        allocated: u32,
        /// A bit for each subcluster that contains zeros.
        zeros: u32,
    },
}

impl ClusterEntry {
    /// Parses an entry. `subclusters` is the bitmap of an extended entry, or 0.
    pub(super) fn new(header: &Header, entry: u64, subclusters: u64) -> Result<Self, FormatError> {
        if entry & bit::IS_COMPRESSED != 0 {
            return Self::compressed(header, entry, subclusters);
        }
        let position = entry & bit::POSITION;
        let has_zero_bit = header.version >= 3 && !header.has_subclusters;
        let known = bit::POSITION | bit::IS_UNSHARED | if has_zero_bit { bit::IS_ZERO } else { 0 };
        if entry & !known != 0 || !position.is_multiple_of(1 << header.cluster_bits) {
            return Err(invalid("level 2 entry", entry));
        }
        // The first cluster of an image contains the header, but a data file has no header.
        let is_allocated =
            position != 0 || (header.data_file.is_some() && entry & bit::IS_UNSHARED != 0);
        if header.has_subclusters {
            return Self::divided(is_allocated.then_some(position), subclusters);
        }
        Ok(if entry & bit::IS_ZERO != 0 {
            Self::Zeros
        } else if is_allocated {
            Self::At(position)
        } else {
            Self::Missing
        })
    }

    /// Parses the entry of a compressed cluster. The number of bits for the position depends on the
    /// cluster size. The bits above them contain the number of additional sectors.
    fn compressed(header: &Header, entry: u64, subclusters: u64) -> Result<Self, FormatError> {
        if header.data_file.is_some() || subclusters != 0 {
            return Err(invalid("level 2 entry of a compressed cluster", entry));
        }
        // The exponent is from 9 to 21, so the width is from 49 to 61.
        let width = 70_u32.saturating_sub(header.cluster_bits);
        let position = entry & (1_u64 << width).saturating_sub(1);
        let additional = (entry & bit::IS_COMPRESSED.saturating_sub(1)) >> width;
        let sectors = additional.saturating_add(1).saturating_mul(SECTOR_SIZE);
        let size = sectors.saturating_sub(position % SECTOR_SIZE);
        let too_large = |_| invalid("level 2 entry of a compressed cluster", entry);
        Ok(Self::Compressed {
            position,
            size: u32::try_from(size).map_err(too_large)?,
        })
    }

    /// Parses the bitmap of an extended entry.
    fn divided(position: Option<u64>, subclusters: u64) -> Result<Self, FormatError> {
        let half = |bits: u64| u32::try_from(bits & u64::from(u32::MAX)).unwrap_or(0);
        let (allocated, zeros) = (half(subclusters), half(subclusters >> SUBCLUSTER_COUNT));
        if allocated & zeros != 0 || (allocated != 0 && position.is_none()) {
            return Err(invalid("subcluster bitmap", subclusters));
        }
        Ok(Self::Divided {
            position,
            allocated,
            zeros,
        })
    }

    /// Adds the cluster to the map. `data` is the file that contains it.
    pub(super) fn add_to(
        self,
        map: &mut MapBuilder,
        header: &Header,
        data: &SourceFile<'_>,
    ) -> Result<(), FormatError> {
        let count = header.sectors_per_cluster();
        match self {
            Self::Missing => map.push_missing(count),
            Self::Zeros => map.push_zeros(count),
            Self::At(position) => map.push_data(count, data, position, "data cluster"),
            Self::Compressed { position, size } => {
                // A cluster has at most 4096 sectors.
                let count = u32::try_from(count).unwrap_or(0);
                map.push_block(count, data, position, size, header.compression)
            }
            Self::Divided {
                position,
                allocated,
                zeros,
            } => {
                let count = count / u64::from(SUBCLUSTER_COUNT);
                let mut next = position.unwrap_or(0);
                for number in 0..SUBCLUSTER_COUNT {
                    if zeros >> number & 1 != 0 {
                        map.push_zeros(count)?;
                    } else if allocated >> number & 1 != 0 {
                        map.push_data(count, data, next, "data cluster")?;
                    } else {
                        map.push_missing(count)?;
                    }
                    next = next.saturating_add(count.saturating_mul(SECTOR_SIZE));
                }
                Ok(())
            }
        }
    }
}
