//! The layout of an overlay file.
//!
//! The data begins after the map, so its position limits the size of the map, and thereby the size
//! that the disk can grow to. A new overlay therefore reserves space for a longer map. The reserve
//! is a hole in the file, and occupies no space on the storage.

/// The size of a sector, in bytes.
pub const SECTOR_SIZE: u64 = 512;

/// The size of the header, in bytes.
pub const HEADER_SIZE: u64 = PAGE_SIZE;

/// The size of the header and of a map page, in bytes.
pub(crate) const PAGE_SIZE: u64 = 4096;

/// The number of sectors per map page, which correspond to 16 MiB of the disk.
pub(crate) const SECTORS_IN_PAGE: u64 = PAGE_SIZE * 8;

/// The position of the map, directly after the header.
const MAP_START: u64 = PAGE_SIZE;

/// The alignment of the data.
const DATA_ALIGNMENT: u64 = 1 << 20;

/// The minimum size that a disk with a new overlay can grow to, in sectors: 1 TiB, with a map of
/// 256 MiB.
const MIN_GROWN_SIZE: u64 = (1 << 40) / SECTOR_SIZE;

/// The factor by which a larger disk can grow.
const GROWTH_FACTOR: u64 = 16;

/// The layout for a disk of a certain size.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Layout {
    /// The size of the disk in sectors.
    sector_count: u64,
    /// The position of the data.
    data_start: u64,
}

impl Layout {
    /// Returns the layout of an overlay that never grows. Returns `None` if the file would be too
    /// large.
    pub(crate) fn compact(sector_count: u64) -> Option<Self> {
        let map_size = sector_count
            .div_ceil(SECTORS_IN_PAGE)
            .checked_mul(PAGE_SIZE)?;
        let data_start = MAP_START
            .checked_add(map_size)?
            .checked_next_multiple_of(DATA_ALIGNMENT)?;
        Self::with_data_at(data_start, sector_count)
    }

    /// Returns the layout of an overlay that can grow. Returns `None` if the file would be too
    /// large.
    pub(crate) fn growable(sector_count: u64) -> Option<Self> {
        let grown = sector_count
            .saturating_mul(GROWTH_FACTOR)
            .max(MIN_GROWN_SIZE);
        let grown = Self::compact(grown).and_then(|grown| grown.resized(sector_count));
        // The disk can be too large for a reserve.
        grown.or_else(|| Self::compact(sector_count))
    }

    /// Returns the layout with the data at this position. Returns `None` if the position is
    /// invalid, if the map would overlap the data, or if the file would be too large.
    pub(crate) fn with_data_at(data_start: u64, sector_count: u64) -> Option<Self> {
        let layout = Self {
            sector_count,
            data_start,
        };
        let file_size = sector_count
            .checked_mul(SECTOR_SIZE)?
            .checked_add(data_start)?;
        // File positions are signed in the kernel.
        let is_valid = i64::try_from(file_size).is_ok()
            && data_start.is_multiple_of(DATA_ALIGNMENT)
            && sector_count <= layout.max_sector_count();
        is_valid.then_some(layout)
    }

    /// Returns the layout for another size of the disk. All positions stay the same. Returns `None`
    /// if the map or the file would be too large.
    pub(crate) fn resized(self, sector_count: u64) -> Option<Self> {
        Self::with_data_at(self.data_start, sector_count)
    }

    /// Returns the size of the disk in sectors.
    pub(crate) fn sector_count(&self) -> u64 {
        self.sector_count
    }

    /// Returns the size that the disk can grow to, in sectors.
    pub(crate) fn max_sector_count(&self) -> u64 {
        self.max_page_count().saturating_mul(SECTORS_IN_PAGE)
    }

    /// Returns the position of the data.
    pub(crate) fn data_start(&self) -> u64 {
        self.data_start
    }

    /// Returns the size of the file.
    pub(crate) fn file_size(&self) -> u64 {
        self.data_position(self.sector_count)
    }

    /// Returns the end of the map pages for the current size of the disk. The reserve follows.
    pub(crate) fn map_end(&self) -> u64 {
        Self::page_position(self.page_count())
    }

    /// Returns the number of map pages for the current size of the disk.
    pub(crate) fn page_count(&self) -> u64 {
        self.sector_count.div_ceil(SECTORS_IN_PAGE)
    }

    /// Returns the number of map pages between the header and the data.
    fn max_page_count(&self) -> u64 {
        self.data_start.saturating_sub(MAP_START) / PAGE_SIZE
    }

    /// Returns the position of a map page.
    pub(crate) fn page_position(index: u64) -> u64 {
        index.saturating_mul(PAGE_SIZE).saturating_add(MAP_START)
    }

    /// Returns the index of the map page that contains a position, if there is one. The page can be
    /// in the reserve.
    pub(crate) fn page_at(&self, position: u64) -> Option<u64> {
        let index = position.checked_sub(MAP_START)? / PAGE_SIZE;
        (index < self.max_page_count()).then_some(index)
    }

    /// Returns the position of the data of a sector.
    pub(crate) fn data_position(&self, sector: u64) -> u64 {
        sector
            .saturating_mul(SECTOR_SIZE)
            .saturating_add(self.data_start)
    }
}

#[cfg(kani)]
mod proofs;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_has_a_place_of_its_own() {
        let layout = Layout::compact(1).unwrap();
        assert_eq!(layout.data_position(0), 1 << 20);
        assert_eq!(layout.file_size(), (1 << 20) + 512);
        // The rounding of the position leaves space for 255 pages.
        assert_eq!(layout.max_sector_count(), 255 * SECTORS_IN_PAGE);

        // A disk of 1 TiB has a map of 256 MiB.
        let layout = Layout::compact(1 << 31).unwrap();
        assert_eq!(Layout::page_position(1), 8192);
        assert_eq!(layout.data_position(0), 257 << 20);
        assert_eq!(layout.page_at(0), None);
        assert_eq!(layout.page_at(8191), Some(0));
        assert_eq!(layout.page_at(8192), Some(1));
        assert_eq!(layout.page_at(257 << 20), None);
    }

    #[test]
    fn a_new_overlay_can_grow_without_a_move_of_its_data() {
        let layout = Layout::growable(1).unwrap();
        assert!(layout.max_sector_count() >= 1 << 31);
        let grown = layout.resized(1 << 31).unwrap();
        assert_eq!(grown.data_position(1), layout.data_position(1));
        assert_eq!(grown.file_size(), (257 << 20) + (1 << 40));
        assert_eq!(layout.resized(layout.max_sector_count() + 1), None);

        let layout = Layout::growable(1 << 31).unwrap();
        assert!(layout.max_sector_count() >= 1 << 35);
        // The file of a disk of this size cannot have a reserve.
        let largest = (1 << 54) - (1 << 43);
        let layout = Layout::growable(largest).unwrap();
        assert_eq!(Some(layout), Layout::compact(largest));
    }

    #[test]
    fn no_file_is_longer_than_the_kernel_can_say() {
        assert!(Layout::compact((1 << 54) - (1 << 43)).is_some());
        for sector_count in [1 << 54, 1 << 55, u64::MAX] {
            assert_eq!(Layout::compact(sector_count), None);
            assert_eq!(Layout::growable(sector_count), None);
        }
    }

    #[test]
    fn an_invalid_position_of_the_data_is_refused() {
        assert!(Layout::with_data_at(1 << 20, 1).is_some());
        for data_start in [0, 4096, (1 << 20) + 512, 1 << 63, u64::MAX] {
            assert_eq!(Layout::with_data_at(data_start, 1), None);
        }
        // The map would overlap the data.
        assert_eq!(Layout::with_data_at(1 << 20, 1 << 31), None);
    }
}
