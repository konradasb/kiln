//! Proofs that no request leaves its disk. The guest chooses the first sector and the size.

use super::*;

/// A range is accepted exactly if it consists of existing whole sectors.
#[kani::proof]
fn an_accepted_range_is_on_the_disk() {
    let sector: u64 = kani::any();
    let size: u64 = kani::any();
    let sector_count: u64 = kani::any();
    // `Disk::with_sectors`, `Disk::resize` and `Layout::with_data_at` divide a size in bytes, or
    // check that the size in bytes is valid.
    kani::assume(sector_count <= u64::MAX / SECTOR_SIZE);

    let range = data_range(sector, ByteSize::from_bytes(size), sector_count);
    // The numbers of 128 bits cannot overflow.
    let start = u128::from(sector) * u128::from(SECTOR_SIZE);
    let end = start + u128::from(size);
    let disk_size = u128::from(sector_count) * u128::from(SECTOR_SIZE);
    let is_valid = size % SECTOR_SIZE == 0 && end <= disk_size;
    assert_eq!(range.is_some(), is_valid);
    if let Some(range) = range {
        assert_eq!(u128::from(range.position), start);
        assert_eq!(range.size.as_u64(), size);
        let sectors = range.sectors();
        assert_eq!(sectors.start, sector);
        assert_eq!(sectors.end, sector + size / SECTOR_SIZE);
        kani::cover!(sectors.end == sector_count && size > 0, "the last sector");
    }
    kani::cover!(start > u64::MAX.into(), "a sector beyond all positions");
}
