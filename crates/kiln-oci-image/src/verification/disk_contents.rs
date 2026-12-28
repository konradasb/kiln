//! The files on a disk, found by following the structures from the superblock.

use std::collections::{BTreeMap, BTreeSet};

use super::directory_index::{half_md4, read_indexed, read_linear};
use super::memory_disk::{BLOCK, MemoryDisk};

/// The type of a file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FoundKind {
    /// A file. The map contains the blocks that are not zero.
    File(BTreeMap<u64, Vec<u8>>),
    /// A directory.
    Directory,
    /// A symbolic link with its target.
    SymbolicLink(Vec<u8>),
    /// A character device with its numbers.
    CharacterDevice(u32, u32),
    /// A block device with its numbers.
    BlockDevice(u32, u32),
    /// A named pipe.
    Pipe,
}

/// A file on a disk.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FoundFile {
    /// The number of the inode.
    pub inode: u32,
    /// The type and the content.
    pub kind: FoundKind,
    /// The permissions.
    pub permissions: u16,
    /// The ID of the user.
    pub user: u32,
    /// The ID of the group.
    pub group: u32,
    /// The time of the last modification: seconds and nanoseconds.
    pub modified: (i64, u32),
    /// The size in bytes.
    pub size: u64,
    /// The number of names.
    pub links: u16,
    /// The extended attributes.
    pub attributes: BTreeMap<Vec<u8>, Vec<u8>>,
    /// Whether the file is a directory with an index.
    pub has_index: bool,
}

/// The files on a disk, and the blocks that they use.
#[derive(Debug)]
pub struct DiskContents {
    /// The files by their paths. The root directory has an empty path.
    pub files: BTreeMap<Vec<u8>, FoundFile>,
    /// The user of each block, if it has one: the number of an inode, or zero for a structure of
    /// the disk.
    pub(super) used: Vec<Option<u32>>,
}

/// The CRC-32C of each byte.
const CHECKSUMS: [u32; 256] = {
    let mut checksums = [0; 256];
    let mut byte = 0;
    while byte < checksums.len() {
        let mut sum = byte as u32;
        let mut bit = 0;
        while bit < 8 {
            sum = sum >> 1 ^ if sum & 1 == 1 { 0x82f6_3b78 } else { 0 };
            bit += 1;
        }
        checksums[byte] = sum;
        byte += 1;
    }
    checksums
};

/// Computes a CRC-32C byte by byte.
pub(super) fn checksum(start: u32, bytes: &[u8]) -> u32 {
    bytes.iter().fold(start, |sum, byte| {
        let [low, ..] = sum.to_le_bytes();
        sum >> 8 ^ CHECKSUMS[usize::from(low ^ byte)]
    })
}

/// Reads a number of 16 bits.
pub(super) fn u16_at(bytes: &[u8], position: usize) -> u16 {
    u16::from_le_bytes(bytes[position..position + 2].try_into().unwrap())
}

/// Reads a number of 32 bits.
pub(super) fn u32_at(bytes: &[u8], position: usize) -> u32 {
    u32::from_le_bytes(bytes[position..position + 4].try_into().unwrap())
}

/// Reads a number whose low and high 32 bits are in different places.
pub(super) fn u64_at(bytes: &[u8], low: usize, high: usize) -> u64 {
    u64::from(u32_at(bytes, low)) | u64::from(u32_at(bytes, high)) << 32
}

/// The state while the files are being read.
pub(super) struct Reader<'disk> {
    /// The disk.
    pub(super) disk: &'disk MemoryDisk,
    /// The start of all checksums.
    pub(super) seed: u32,
    /// The seed for the hash of names.
    pub(super) hash_seed: Vec<u8>,
    /// The number of inodes in each group.
    pub(super) inodes_per_group: u32,
    /// The first block of the table of each group.
    pub(super) inode_tables: Vec<u64>,
    /// The inodes that were read.
    pub(super) known_inodes: BTreeSet<u32>,
    /// The results.
    pub(super) contents: DiskContents,
}

impl Reader<'_> {
    /// Records the user of a block, which must be the only one.
    pub(super) fn use_block(&mut self, block: u64, user: u32) {
        let previous = self.contents.used[block as usize].replace(user);
        assert_eq!(previous, None, "block {block} is used twice");
    }

    /// Records that a user has no blocks. Returns the blocks that it had.
    fn release_blocks(&mut self, user: u32) -> Vec<usize> {
        let mut released = Vec::new();
        for (block, other) in self.contents.used.iter_mut().enumerate() {
            if *other == Some(user) {
                *other = None;
                released.push(block);
            }
        }
        released
    }

    /// Returns a block with a checksum at its end.
    fn checked_block(&mut self, block: u64, seed: u32, covered: usize, user: u32) -> Vec<u8> {
        self.use_block(block, user);
        let content = self.disk.bytes(block * BLOCK as u64, BLOCK);
        assert_eq!(
            checksum(seed, &content[..covered]),
            u32_at(&content, BLOCK - 4)
        );
        content
    }

    /// Reads all files in a directory and its subdirectories.
    pub(super) fn read_tree(&mut self) {
        let mut pending = vec![(Vec::new(), 2, 2)];
        while let Some((path, inode, parent)) = pending.pop() {
            let (file, blocks) = self.read_inode(inode);
            if file.kind == FoundKind::Directory {
                let entries = self.read_directory(&file, parent, &blocks);
                let subdirectories = entries.iter().filter(|(_, _, kind)| *kind == 2).count();
                assert_eq!(usize::from(file.links), subdirectories + 2);
                for (name, child, _) in entries {
                    let separator: &[u8] = if path.is_empty() { b"" } else { b"/" };
                    pending.push(([&path, separator, &name].concat(), child, inode));
                }
            }
            assert!(self.contents.files.insert(path, file).is_none());
        }
    }

    /// Reads an inode. Returns also the blocks of the file, by their position in it.
    pub(super) fn read_inode(&mut self, number: u32) -> (FoundFile, Vec<(u32, u64)>) {
        let index = number - 1;
        let table = self.inode_tables[(index / self.inodes_per_group) as usize];
        let position = table * BLOCK as u64 + u64::from(index % self.inodes_per_group) * 256;
        let inode = self.disk.bytes(position, 256);
        let seed = checksum(checksum(self.seed, &number.to_le_bytes()), &inode[100..104]);
        let mut without_checksum = inode.clone();
        without_checksum[124..126].fill(0);
        without_checksum[130..132].fill(0);
        let expected = u32::from(u16_at(&inode, 124)) | u32::from(u16_at(&inode, 130)) << 16;
        assert_eq!(
            checksum(seed, &without_checksum),
            expected,
            "inode {number}"
        );

        // A second name of the same inode shares its blocks.
        let is_known = !self.known_inodes.insert(number);
        let used_before = is_known.then(|| self.release_blocks(number));
        let mode = u16_at(&inode, 0);
        let size = u64_at(&inode, 4, 108);
        let uses_extents = u32_at(&inode, 32) & 0x8_0000 != 0;
        let mut blocks = Vec::new();
        let mut count = 0;
        if uses_extents {
            count = self.read_extents(&inode[40..100], None, seed, number, &mut blocks);
        }
        let (attributes, has_block) = self.read_attributes(&inode, number);
        let sectors = u64::from(u32_at(&inode, 28)) | u64::from(u16_at(&inode, 116)) << 32;
        assert_eq!(
            sectors,
            (count + u64::from(has_block)) * 8,
            "inode {number}"
        );
        if let Some(used_before) = used_before {
            let used = self.contents.used.iter().enumerate();
            let used = used.filter(|(_, user)| **user == Some(number));
            assert!(used.map(|(block, _)| block).eq(used_before));
        }
        let kind = self.read_kind(&inode, mode, size, &blocks);
        let extra = u32_at(&inode, 136);
        let seconds = i64::from(u32_at(&inode, 16).cast_signed()) + (i64::from(extra & 3) << 32);
        let file = FoundFile {
            inode: number,
            kind,
            permissions: mode & 0o7777,
            user: u32::from(u16_at(&inode, 2)) | u32::from(u16_at(&inode, 120)) << 16,
            group: u32::from(u16_at(&inode, 24)) | u32::from(u16_at(&inode, 122)) << 16,
            modified: (seconds, extra >> 2),
            size,
            links: u16_at(&inode, 26),
            attributes,
            has_index: u32_at(&inode, 32) & 0x1000 != 0,
        };
        (file, blocks)
    }

    /// Returns the type and the content of a file.
    fn read_kind(&self, inode: &[u8], mode: u16, size: u64, blocks: &[(u32, u64)]) -> FoundKind {
        let device = || match u32_at(inode, 40) {
            0 => {
                let number = u32_at(inode, 44);
                (number >> 8 & 0xfff, number & 0xff | number >> 12 & 0xf_ff00)
            }
            number => (number >> 8, number & 0xff),
        };
        let content = |block: &u64| Some(self.disk.block(*block)?.to_vec());
        match mode >> 12 {
            0o1 => FoundKind::Pipe,
            0o2 => FoundKind::CharacterDevice(device().0, device().1),
            0o4 => FoundKind::Directory,
            0o6 => FoundKind::BlockDevice(device().0, device().1),
            0o10 => {
                let blocks = blocks.iter();
                let content =
                    blocks.filter_map(|(at, block)| Some((u64::from(*at), content(block)?)));
                FoundKind::File(content.collect())
            }
            0o12 if size < 60 => FoundKind::SymbolicLink(inode[40..40 + size as usize].to_vec()),
            0o12 => {
                FoundKind::SymbolicLink(content(&blocks[0].1).unwrap()[..size as usize].to_vec())
            }
            kind => panic!("unknown type {kind:o}"),
        }
    }

    /// Reads a node of an extent tree. Returns the number of blocks, including those of the tree.
    fn read_extents(
        &mut self,
        node: &[u8],
        depth: Option<u16>,
        seed: u32,
        user: u32,
        blocks: &mut Vec<(u32, u64)>,
    ) -> u64 {
        assert_eq!(u16_at(node, 0), 0xf30a);
        let entries = usize::from(u16_at(node, 2));
        assert!(entries <= usize::from(u16_at(node, 4)));
        let level = u16_at(node, 6);
        assert!(depth.is_none_or(|depth| level == depth));
        let mut count = 0;
        for entry in node[12..].chunks(12).take(entries) {
            let logical = u32_at(entry, 0);
            if level > 0 {
                let block = u64::from(u32_at(entry, 4)) | u64::from(u16_at(entry, 8)) << 32;
                let content = self.checked_block(block, seed, BLOCK - 4, user);
                count += 1 + self.read_extents(&content, Some(level - 1), seed, user, blocks);
                continue;
            }
            let start = u64::from(u32_at(entry, 8)) | u64::from(u16_at(entry, 6)) << 32;
            let length = u16_at(entry, 4);
            assert!((1..=0x8000).contains(&length));
            for offset in 0..u32::from(length) {
                let block = start + u64::from(offset);
                self.use_block(block, user);
                let last = blocks.last().map(|(last, _)| *last);
                assert!(last.is_none_or(|last| last < logical + offset));
                blocks.push((logical + offset, block));
            }
            count += u64::from(length);
        }
        count
    }

    /// Reads the names in a directory, with the inodes and the types.
    fn read_directory(
        &self,
        file: &FoundFile,
        parent: u32,
        blocks: &[(u32, u64)],
    ) -> Vec<(Vec<u8>, u32, u8)> {
        let seed = checksum(checksum(self.seed, &file.inode.to_le_bytes()), &[0; 4]);
        assert!(blocks.iter().map(|(at, _)| *at).eq(0..blocks.len() as u32));
        assert_eq!(file.size, (blocks.len() * BLOCK) as u64);
        // Only an extremely large directory has several blocks without an index.
        assert_eq!(file.has_index, blocks.len() > 1, "inode {}", file.inode);
        let blocks: Vec<_> = blocks
            .iter()
            .map(|(_, block)| self.disk.bytes(block * BLOCK as u64, BLOCK))
            .collect();
        let mut entries = if file.has_index {
            read_indexed(&blocks, seed, |name| half_md4(name, &self.hash_seed))
        } else {
            read_linear(&blocks, seed)
        };
        assert_eq!(entries[0], (b".".to_vec(), file.inode, 2));
        assert_eq!(entries[1], (b"..".to_vec(), parent, 2));
        entries.split_off(2)
    }

    /// Reads the extended attributes of a file. Returns also whether they are in a block.
    fn read_attributes(&mut self, inode: &[u8], user: u32) -> (BTreeMap<Vec<u8>, Vec<u8>>, bool) {
        let block = u64::from(u32_at(inode, 104)) | u64::from(u16_at(inode, 118)) << 32;
        let mut attributes = BTreeMap::new();
        if u32_at(inode, 160) == 0xea02_0000 {
            read_entries(&inode[164..], 0, &mut attributes);
        }
        if block == 0 {
            return (attributes, false);
        }
        self.use_block(block, user);
        let mut content = self.disk.bytes(block * BLOCK as u64, BLOCK);
        let expected = u32_at(&content, 16);
        content[16..20].fill(0);
        assert_eq!(
            checksum(checksum(self.seed, &block.to_le_bytes()), &content),
            expected
        );
        assert_eq!(u32_at(&content, 0), 0xea02_0000);
        read_entries(&content, 32, &mut attributes);
        (attributes, true)
    }
}

/// Reads the entries of extended attributes. The offsets of the values count from the start of
/// `space`.
fn read_entries(space: &[u8], start: usize, attributes: &mut BTreeMap<Vec<u8>, Vec<u8>>) {
    let mut position = start;
    while u32_at(space, position) != 0 {
        let name_length = usize::from(space[position]);
        let prefix: &[u8] = match space[position + 1] {
            1 => b"user.",
            2 => b"system.posix_acl_access",
            3 => b"system.posix_acl_default",
            4 => b"trusted.",
            6 => b"security.",
            other => panic!("unknown namespace {other}"),
        };
        let name = &space[position + 16..position + 16 + name_length];
        let value_start = usize::from(u16_at(space, position + 2));
        let value_size = u32_at(space, position + 8) as usize;
        let value = space[value_start..value_start + value_size].to_vec();
        assert!(attributes.insert([prefix, name].concat(), value).is_none());
        position = (position + 16 + name_length).next_multiple_of(4);
    }
}
