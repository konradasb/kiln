//! A disk with an EFI system partition, whose only file is a boot loader.

/// The size of a sector in bytes.
const SECTOR: usize = 512;

/// The first sector of the partition.
const PARTITION: usize = 64;

/// The number of sectors of the partition. With one sector per cluster, this is within the limits
/// of FAT16.
const PARTITION_SIZE: usize = 8192;

/// The number of sectors of a partition table with its header.
const TABLE_SIZE: usize = 33;

/// The number of sectors of the disk.
const DISK_SIZE: usize = PARTITION + PARTITION_SIZE + TABLE_SIZE;

/// The number of sectors of the file allocation table: two bytes for each cluster.
const ALLOCATION_TABLE_SIZE: usize = PARTITION_SIZE * 2 / SECTOR;

/// The number of sectors of the root directory.
const ROOT_SIZE: usize = 32;

/// The number of the first cluster.
const FIRST_CLUSTER: usize = 2;

/// Returns a disk with this program as `\EFI\BOOT\BOOTX64.EFI`, from which firmware boots by
/// default.
pub(super) fn boot_disk(program: &[u8]) -> Vec<u8> {
    let mut disk = vec![0; DISK_SIZE * SECTOR];
    // The protective master boot record declares the whole disk as one partition of type 0xee.
    let size = u32::try_from(DISK_SIZE - 1).unwrap().to_le_bytes();
    put(&mut disk, 446, &[0, 0, 2, 0, 0xee, 0xff, 0xff, 0xff]);
    put(&mut disk, 454, &1_u32.to_le_bytes());
    put(&mut disk, 458, &size);
    put(&mut disk, 510, &[0x55, 0xaa]);
    let entries = partition_entries();
    let last = DISK_SIZE - 1;
    for (header, other, table) in [(1, last, 2), (last, 1, last + 1 - TABLE_SIZE)] {
        put(&mut disk, table * SECTOR, &entries);
        let header_bytes = table_header(header, other, table, &entries);
        put(&mut disk, header * SECTOR, &header_bytes);
    }
    put(&mut disk, PARTITION * SECTOR, &file_system(program));
    disk
}

/// Copies bytes to an offset.
fn put(target: &mut [u8], offset: usize, bytes: &[u8]) {
    target[offset..offset + bytes.len()].copy_from_slice(bytes);
}

/// Returns a sector number as the partition table stores it.
fn sector_number(sector: usize) -> [u8; 8] {
    u64::try_from(sector).unwrap().to_le_bytes()
}

/// Returns the entries of the partition table, with one partition.
fn partition_entries() -> Vec<u8> {
    /// The type of an EFI system partition, `C12A7328-F81F-11D2-BA4B-00A0C93EC93B`.
    const SYSTEM_PARTITION: [u8; 16] = [
        0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11, 0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e, 0xc9,
        0x3b,
    ];
    let mut entries = vec![0; 128 * 128];
    put(&mut entries, 0, &SYSTEM_PARTITION);
    put(&mut entries, 16, &[1; 16]);
    put(&mut entries, 32, &sector_number(PARTITION));
    let last = PARTITION + PARTITION_SIZE - 1;
    put(&mut entries, 40, &sector_number(last));
    entries
}

/// Returns a header of the partition table. `position` is the sector of the header, `other` that of
/// the second header, and `table` the first sector of the entries.
fn table_header(position: usize, other: usize, table: usize, entries: &[u8]) -> Vec<u8> {
    let mut header = b"EFI PART\0\0\x01\0\x5c\0\0\0".to_vec();
    // The checksum of the header, and a reserved field.
    header.extend([0; 8]);
    for sector in [position, other, PARTITION, DISK_SIZE - TABLE_SIZE - 1] {
        header.extend(sector_number(sector));
    }
    header.extend([2; 16]);
    header.extend(sector_number(table));
    for number in [128, 128, checksum(entries)] {
        header.extend(u32::to_le_bytes(number));
    }
    let checksum = checksum(&header).to_le_bytes();
    put(&mut header, 16, &checksum);
    header
}

/// Returns the CRC-32 of some bytes.
fn checksum(bytes: &[u8]) -> u32 {
    let remainder = bytes.iter().fold(u32::MAX, |remainder, byte| {
        (0..8).fold(remainder ^ u32::from(*byte), |remainder, _| {
            let quotient = if remainder & 1 == 1 { 0xedb8_8320 } else { 0 };
            remainder >> 1 ^ quotient
        })
    });
    !remainder
}

/// Returns a FAT16 file system with the boot loader.
fn file_system(program: &[u8]) -> Vec<u8> {
    let mut content = vec![0; PARTITION_SIZE * SECTOR];
    put(&mut content, 0, &boot_sector());
    let root = SECTOR * (1 + ALLOCATION_TABLE_SIZE);
    let clusters = root + ROOT_SIZE * SECTOR;
    let program_size = u32::try_from(program.len()).unwrap();
    put(&mut content, root, &entry(b"EFI        ", 2, None));
    let boot = entry(b"BOOT       ", 3, None);
    put(&mut content, clusters, &boot);
    let loader = entry(b"BOOTX64 EFI", 4, Some(program_size));
    put(&mut content, clusters + SECTOR, &loader);
    put(&mut content, clusters + 2 * SECTOR, program);
    // Each cluster refers to the next one of its file. The first two entries are reserved.
    let mut next = vec![0xfff8, 0xffff, 0xffff, 0xffff];
    let last = FIRST_CLUSTER + 2 + program.len().div_ceil(SECTOR) - 1;
    next.extend((5..=last).map(|cluster| u16::try_from(cluster).unwrap()));
    next.push(0xffff);
    let next: Vec<_> = next.into_iter().flat_map(u16::to_le_bytes).collect();
    put(&mut content, SECTOR, &next);
    content
}

/// Returns the first sector of the file system, which describes its layout.
fn boot_sector() -> Vec<u8> {
    let number = |number: usize| u16::try_from(number).unwrap().to_le_bytes();
    let mut sector = vec![0; SECTOR];
    put(&mut sector, 0, b"\xeb\x3c\x90MSDOS5.0");
    put(&mut sector, 11, &number(SECTOR));
    // One sector per cluster, one reserved sector and one allocation table.
    put(&mut sector, 13, &[1, 1, 0, 1]);
    put(&mut sector, 17, &number(ROOT_SIZE * SECTOR / 32));
    put(&mut sector, 19, &number(PARTITION_SIZE));
    put(&mut sector, 21, &[0xf8]);
    put(&mut sector, 22, &number(ALLOCATION_TABLE_SIZE));
    put(&mut sector, 28, &number(PARTITION));
    put(&mut sector, 36, b"\x80\0\x29\0\0\0\0KILN       FAT16   ");
    put(&mut sector, 510, &[0x55, 0xaa]);
    sector
}

/// Returns an entry of a directory: a file with a size, or a directory.
fn entry(name: &[u8; 11], cluster: u16, size: Option<u32>) -> Vec<u8> {
    const DIRECTORY: u8 = 0x10;
    let mut entry = vec![0; 32];
    put(&mut entry, 0, name);
    entry[11] = if size.is_none() { DIRECTORY } else { 0 };
    put(&mut entry, 26, &cluster.to_le_bytes());
    put(&mut entry, 28, &size.unwrap_or(0).to_le_bytes());
    entry
}
