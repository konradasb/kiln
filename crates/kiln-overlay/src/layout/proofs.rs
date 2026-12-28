//! Proofs that no sector of a disk is outside the data of its overlay file. A sector number comes
//! from the guest, and the position of the data from the file. The proofs cover every layout and
//! every sector.

use super::*;

/// The data of a sector does not overlap the map or the data of another sector, and ends within the
/// file.
#[kani::proof]
fn the_data_of_each_sector_has_a_place_of_its_own_in_the_file() {
    let Some(layout) = Layout::with_data_at(kani::any(), kani::any()) else {
        return;
    };
    let sector: u64 = kani::any();
    // `data_range` in kiln-block refuses requests beyond the end of the disk.
    kani::assume(sector < layout.sector_count());

    let start = layout.data_position(sector);
    let end = start.checked_add(SECTOR_SIZE).unwrap();
    assert!(start >= layout.data_start());
    assert!(end <= layout.file_size());
    assert!(i64::try_from(layout.file_size()).is_ok());

    let other: u64 = kani::any();
    kani::assume(other < sector);
    assert!(layout.data_position(other) + SECTOR_SIZE <= start);
    kani::cover!(end == layout.file_size(), "the last sector of a disk");
}

/// The map page with the bit of a sector does not overlap the data.
#[kani::proof]
fn the_map_page_of_each_sector_is_before_the_data() {
    let Some(layout) = Layout::with_data_at(kani::any(), kani::any()) else {
        return;
    };
    let sector: u64 = kani::any();
    // `Overlay::insert` ignores sectors beyond the end of the disk.
    kani::assume(sector < layout.sector_count());

    let index = sector / SECTORS_IN_PAGE;
    let page = Layout::page_position(index);
    assert!(page >= MAP_START);
    assert!(page + PAGE_SIZE <= layout.data_start());
    assert_eq!(layout.page_at(page), Some(index));
    kani::cover!(
        page + PAGE_SIZE == layout.data_start(),
        "a map without a reserve"
    );
}
