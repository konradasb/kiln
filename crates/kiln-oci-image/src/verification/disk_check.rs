//! A check of the structures of a disk: the checksums, the bitmaps, and all counters.

use std::collections::{BTreeMap, BTreeSet};

use super::disk_contents::{DiskContents, FoundKind, Reader, checksum, u16_at, u32_at, u64_at};
use super::memory_disk::{BLOCK, MemoryDisk};

/// The number of blocks in a group.
const GROUP: u64 = 32768;

/// The number of inodes in a block.
const INODES_PER_BLOCK: u32 = 16;

/// The number of inodes with a special purpose, without the first one for files.
const SPECIAL_INODES: u32 = 10;

/// The inode of the journal.
const JOURNAL: u32 = 8;

/// Returns whether a group starts with a copy of the superblock.
fn has_backup(group: u64) -> bool {
    [3, 5, 7]
        .iter()
        .any(|base| (0..12).any(|exponent| u64::pow(*base, exponent) == group))
        || group == 0
}

/// Reads all files of a disk, and checks all structures.
///
/// # Panics
///
/// Panics if a structure is not correct.
#[must_use]
pub fn check_disk(disk: &MemoryDisk) -> DiskContents {
    let superblock = disk.bytes(1024, 1024);
    assert_eq!(u16_at(&superblock, 0x38), 0xef53);
    assert_eq!(
        checksum(u32::MAX, &superblock[..1020]),
        u32_at(&superblock, 1020)
    );
    let blocks = u64_at(&superblock, 4, 0x150);
    assert_eq!(blocks * BLOCK as u64, disk.size());
    let groups = blocks.div_ceil(GROUP);
    let inodes_per_group = u32_at(&superblock, 0x28);
    assert_eq!(
        u64::from(u32_at(&superblock, 0)),
        groups * u64::from(inodes_per_group)
    );
    let seed = checksum(u32::MAX, &superblock[0x68..0x78]);
    // The hash of names is half MD4 with signed bytes.
    assert_eq!((superblock[0xfc], u32_at(&superblock, 0x160)), (1, 1));

    let descriptors: Vec<Vec<u8>> = (0..groups)
        .map(|group| disk.bytes(BLOCK as u64 + group * 64, 64))
        .collect();
    let mut reader = Reader {
        disk,
        seed,
        hash_seed: superblock[0xec..0xfc].to_vec(),
        inodes_per_group,
        inode_tables: descriptors
            .iter()
            .map(|group| u64_at(group, 8, 0x28))
            .collect(),
        known_inodes: BTreeSet::new(),
        contents: DiskContents {
            files: BTreeMap::new(),
            used: vec![None; blocks as usize],
        },
    };
    check_superblock_copies(&mut reader, &superblock, groups);
    for descriptor in &descriptors {
        reader.use_block(u64_at(descriptor, 0, 0x20), 0);
        reader.use_block(u64_at(descriptor, 4, 0x24), 0);
        let table = u64_at(descriptor, 8, 0x28);
        for block in table..table + u64::from(inodes_per_group / INODES_PER_BLOCK) {
            reader.use_block(block, 0);
        }
    }
    check_journal(&mut reader, &superblock);
    reader.read_tree();
    check_groups(&reader, &descriptors, &superblock);
    reader.contents
}

/// Checks the copies of the superblock and of the group descriptors.
fn check_superblock_copies(reader: &mut Reader<'_>, superblock: &[u8], groups: u64) {
    let descriptor_blocks = (groups * 64).div_ceil(BLOCK as u64);
    for group in (0..groups).filter(|group| has_backup(*group)) {
        let start = group * GROUP;
        for block in start..=start + descriptor_blocks {
            reader.use_block(block, 0);
        }
        for block in 1..=descriptor_blocks {
            assert_eq!(
                reader.disk.block(start + block),
                reader.disk.block(block),
                "group {group}"
            );
        }
        if group > 0 {
            let copy = reader.disk.bytes(start * BLOCK as u64, 1024);
            assert_eq!(copy[..0x5a], superblock[..0x5a]);
            assert_eq!(u64::from(u16_at(&copy, 0x5a)), group);
            assert_eq!(checksum(u32::MAX, &copy[..1020]), u32_at(&copy, 1020));
        }
    }
}

/// Checks that the journal is contiguous and empty.
fn check_journal(reader: &mut Reader<'_>, superblock: &[u8]) {
    assert_eq!(u32_at(superblock, 0xe0), JOURNAL);
    let (file, blocks) = reader.read_inode(JOURNAL);
    let start = blocks[0].1;
    let length = blocks.len() as u64;
    let positions = blocks.iter().map(|(_, block)| *block);
    assert!(positions.eq(start..start + length));
    let FoundKind::File(content) = file.kind else {
        panic!("{:?}", file.kind);
    };
    assert!(content.keys().eq(&[0]));
    let journal = &content[&0];
    assert_eq!(journal[..8], [0xc0, 0x3b, 0x39, 0x98, 0, 0, 0, 4]);
    assert_eq!(
        u64::from(u32::from_be_bytes(journal[16..20].try_into().unwrap())),
        length
    );
    assert_eq!(journal[0x30..0x40], superblock[0x68..0x78]);
    // The superblock contains a copy of the location and the size.
    let copy = &superblock[0x10c..0x148];
    assert_eq!(
        u64::from(u32_at(copy, 20)) | u64::from(u16_at(copy, 18)) << 32,
        start
    );
    assert_eq!(u64::from(u32_at(superblock, 0x14c)), file.size);
}

/// Checks the bitmaps and the counters of all groups against the files that were found.
fn check_groups(reader: &Reader<'_>, descriptors: &[Vec<u8>], superblock: &[u8]) {
    let files = &reader.contents.files;
    let mut inodes: BTreeMap<u32, bool> = (1..=SPECIAL_INODES).map(|n| (n, n == 2)).collect();
    let mut links = BTreeMap::<u32, u16>::new();
    for file in files.values() {
        inodes.insert(file.inode, file.kind == FoundKind::Directory);
        *links.entry(file.inode).or_default() += 1;
    }
    for file in files
        .values()
        .filter(|file| file.kind != FoundKind::Directory)
    {
        assert_eq!(links[&file.inode], file.links, "inode {}", file.inode);
    }
    let mut free_blocks = 0;
    let mut free_inodes = 0;
    for (number, descriptor) in (0_u32..).zip(descriptors) {
        let group = Group {
            number,
            descriptor,
            reader,
        };
        group.check_checksum();
        free_blocks += u64::from(group.check_blocks(descriptors.len() as u64));
        free_inodes += group.check_inodes(&inodes);
    }
    assert_eq!(u64_at(superblock, 0xc, 0x158), free_blocks);
    assert_eq!(u32_at(superblock, 0x10), free_inodes);
}

/// A block group of the file system.
struct Group<'disk> {
    /// The number of the group.
    number: u32,
    /// The descriptor of the group.
    descriptor: &'disk [u8],
    /// The disk.
    reader: &'disk Reader<'disk>,
}

impl Group<'_> {
    /// Returns a number whose halves are at these offsets of the descriptor.
    fn field(&self, low: usize, high: usize) -> u32 {
        u32::from(u16_at(self.descriptor, low)) | u32::from(u16_at(self.descriptor, high)) << 16
    }

    /// Returns whether the descriptor has this flag.
    fn has_flag(&self, flag: u16) -> bool {
        u16_at(self.descriptor, 0x12) & flag != 0
    }

    /// Checks the checksum of the descriptor.
    fn check_checksum(&self) {
        let mut without_checksum = self.descriptor.to_vec();
        without_checksum[0x1e..0x20].fill(0);
        let sum = checksum(self.reader.seed, &self.number.to_le_bytes());
        let sum = checksum(sum, &without_checksum);
        let expected = u16_at(self.descriptor, 0x1e);
        assert_eq!(sum as u16, expected, "group {}", self.number);
    }

    /// Checks the bitmap and the counter of the blocks, and returns the number of free blocks.
    fn check_blocks(&self, group_count: u64) -> u32 {
        let (number, used) = (u64::from(self.number), &self.reader.contents.used);
        let is_used = |bit: u64| used[(number * GROUP + bit) as usize].is_some();
        let bitmap = bitmap(GROUP, is_used);
        let free = GROUP as u32 - bitmap.iter().map(|byte| byte.count_ones()).sum::<u32>();
        assert_eq!(self.field(0xc, 0x2c), free, "group {number}");
        let is_uninitialized = self.has_flag(2);
        if is_uninitialized {
            // The kernel computes the missing bitmap, and only knows the copy of the superblock.
            let descriptor_blocks = (group_count * 64).div_ceil(BLOCK as u64);
            let copy = has_backup(number).then_some(descriptor_blocks + 1);
            assert_eq!(u64::from(free), GROUP - copy.unwrap_or(0));
            // The kernel refuses to compute the bitmap of the first group.
            assert!(number > 0 && number + 1 < group_count, "group {number}");
        }
        let block = u64_at(self.descriptor, 0, 0x20) * BLOCK as u64;
        let sum = self.field(0x18, 0x38);
        check_bitmap(self.reader, block, &bitmap, is_uninitialized, sum);
        free
    }

    /// Checks the bitmap, the counters and the unused part of the table of the inodes. Returns the
    /// number of free inodes. `inodes` contains whether each inode is a directory.
    fn check_inodes(&self, inodes: &BTreeMap<u32, bool>) -> u32 {
        let per_group = self.reader.inodes_per_group;
        let first = self.number * per_group + 1;
        let own = || inodes.range(first..first + per_group);
        let used = own().count() as u32;
        let free = per_group - used;
        assert_eq!(self.field(0xe, 0x2e), free);
        assert!(self.field(0x1c, 0x32) <= free);
        let directories = own().filter(|(_, is_directory)| **is_directory).count();
        assert_eq!(self.field(0x10, 0x30) as usize, directories);

        // The flag tells the kernel that it does not have to clear the unused inodes.
        assert!(self.has_flag(4));
        let table = u64_at(self.descriptor, 8, 0x28);
        let first_unused = table + u64::from(used.div_ceil(INODES_PER_BLOCK));
        for block in first_unused..table + u64::from(per_group / INODES_PER_BLOCK) {
            assert_eq!(self.reader.disk.block(block), None, "group {}", self.number);
        }

        let is_uninitialized = self.has_flag(1);
        assert_eq!(is_uninitialized, used == 0);
        let is_used = |bit: u64| inodes.contains_key(&(first + bit as u32));
        let bitmap = bitmap(per_group.into(), is_used);
        let block = u64_at(self.descriptor, 4, 0x24) * BLOCK as u64;
        let sum = self.field(0x1a, 0x3a);
        check_bitmap(self.reader, block, &bitmap, is_uninitialized, sum);
        free
    }
}

/// Returns a bitmap for a number of bits.
fn bitmap(bits: u64, is_used: impl Fn(u64) -> bool) -> Vec<u8> {
    let bytes = (0..bits / 8).map(|byte| {
        (0..8).fold(0, |value, bit| {
            value | u8::from(is_used(byte * 8 + bit)) << bit
        })
    });
    bytes.collect()
}

/// Checks a bitmap on the disk, unless it is marked as not written.
fn check_bitmap(
    reader: &Reader<'_>,
    position: u64,
    expected: &[u8],
    is_missing: bool,
    expected_checksum: u32,
) {
    if is_missing {
        return;
    }
    let block = reader.disk.bytes(position, BLOCK);
    assert!(block[..expected.len()] == *expected);
    assert!(block[expected.len()..].iter().all(|byte| *byte == 0xff));
    assert_eq!(checksum(reader.seed, expected), expected_checksum);
}
