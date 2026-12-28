//! The last step of a filesystem: directories, inodes, and the structures of the disk.
//!
//! The number of files is known only now, so the size of the disk and the number of its inodes are
//! chosen here. The inodes are written in the order of their numbers, one after the other, and are
//! never in memory together.

use kiln_crc32c::continue_crc32c;
use kiln_units::ByteSize;
use zerocopy::IntoBytes;

use super::attributes::{self, INODE_SPACE};
use super::bitmap::{block_bitmap, inode_bitmap};
use super::block_allocator::{BlockAllocator, Extent};
use super::directory::{self, DirectoryWriter, FileType};
use super::disk_file::{BufferedWriter, DiskFile};
use super::extent_tree::{self, ROOT_SIZE};
use super::geometry::{self, BLOCKS_PER_GROUP, Demand, Geometry};
use super::group_descriptor::{
    BLOCKS_UNINITIALIZED, GroupDescriptor, GroupProperties, INODES_UNINITIALIZED, INODES_ZEROED,
};
use super::inode::{self, Inode, Location, Properties};
use super::inode_numbering::{FIRST_INODE, JOURNAL_INODE, Numbering, inode_numbers};
use super::journal::JournalSuperblock;
use super::superblock::{self, FilesystemProperties, Superblock};
use super::{
    BLOCK_SIZE, BLOCK_SIZE_U64, BLOCK_SIZE_USIZE, DiskSummary, EncodedAttributes, INODE_SIZE,
    MAX_LINKS, Volume, VolumeError,
};
use crate::digest::Digest;
use crate::file_tree::{Directory, FileTree, Node, NodeContent, NodeId};
use crate::tar::Timestamp;

/// The positions of the structures of each group.
struct GroupLayout {
    /// The block with the bitmap of the blocks.
    block_bitmap: u64,
    /// The block with the bitmap of the inodes.
    inode_bitmap: u64,
    /// The first block of the table with the inodes.
    inode_table: u64,
    /// The number of inodes that are directories.
    directories: u32,
}

/// The state while the structures are being written.
struct MetadataWriter<'disk, D> {
    /// The destination.
    disk: &'disk D,
    /// The buffer for directories and other blocks of files.
    writer: BufferedWriter,
    /// The buffer for inodes.
    inode_writer: BufferedWriter,
    /// The free blocks.
    allocator: BlockAllocator,
    /// The division of the disk.
    geometry: Geometry,
    /// The groups.
    groups: Vec<GroupLayout>,
    /// The UUID.
    uuid: [u8; 16],
    /// The start of all checksums.
    seed: u32,
}

/// Writes everything that is not the content of a file.
pub(super) fn write<D: DiskFile>(
    volume: Volume<'_, D>,
    tree: &FileTree,
    identity: &Digest,
) -> Result<DiskSummary, VolumeError> {
    let numbering = Numbering::new(tree);
    let used_inodes = numbering.used_inodes();
    let max_groups = geometry::max_groups(&volume.settings);
    let max_blocks = geometry::blocks_of(max_groups).start;
    let demand = Demand {
        used_end: volume.allocator.used_end(),
        used: max_blocks.saturating_sub(volume.allocator.free_blocks()),
        pending: pending_blocks(tree, &numbering),
        inodes: used_inodes,
    };
    let geometry = Geometry::new(demand, &volume.settings)?;
    let size = ByteSize::from_bytes(geometry.blocks().saturating_mul(BLOCK_SIZE_U64));
    volume.disk.set_size(size).map_err(VolumeError::Disk)?;

    let (uuid, hash_seed) = identifiers(identity);
    let mut writer = MetadataWriter::new(volume, geometry, max_groups, uuid)?;
    let journal = writer.write_journal()?;
    for ((node, parent), number) in numbering.files.iter().zip(inode_numbers()) {
        writer.write_node(tree, &numbering, *node, (number, *parent))?;
    }
    writer.finish(used_inodes, hash_seed, journal)
}

/// Returns the maximum number of blocks for directories, long symbolic links, attributes and trees
/// of extents.
fn pending_blocks(tree: &FileTree, numbering: &Numbering) -> u64 {
    let blocks = numbering.files.iter().map(|(id, _)| {
        let node = tree.node(*id);
        let has_block = matches!(node.attributes, EncodedAttributes::Block(_));
        let content = match &node.content {
            NodeContent::Directory(directory) => {
                directory::max_blocks(directory.names().map(<[u8]>::len))
            }
            NodeContent::File { extents, .. } => extent_tree::block_count(extents.len()),
            NodeContent::SymbolicLink(_) => 1,
            _ => 0,
        };
        content.saturating_add(has_block.into())
    });
    u64::try_from(blocks.fold(0, usize::saturating_add)).unwrap_or(u64::MAX)
}

/// Returns the UUID and the seed for the hash of names.
fn identifiers(identity: &Digest) -> ([u8; 16], [u8; 16]) {
    let [mut uuid, hash_seed]: [[u8; 16]; 2] = zerocopy::transmute!(*identity.as_bytes());
    // The version 8 is for UUIDs with a content of the author's choice.
    uuid[6] = uuid[6] & 0x0f | 0x80;
    uuid[8] = uuid[8] & 0x3f | 0x80;
    (uuid, hash_seed)
}

/// Returns the type of a file for the entry in its directory.
fn file_type(content: &NodeContent) -> FileType {
    match content {
        NodeContent::Directory(_) => FileType::Directory,
        NodeContent::File { .. } => FileType::File,
        NodeContent::SymbolicLink(_) => FileType::SymbolicLink,
        NodeContent::CharacterDevice(_) => FileType::CharacterDevice,
        NodeContent::BlockDevice(_) => FileType::BlockDevice,
        NodeContent::Pipe => FileType::Pipe,
    }
}

/// The content of a file: the type, the size, the number of blocks, and the location.
struct WrittenContent {
    /// The type, as a part of the mode.
    kind: u16,
    /// The size, in bytes.
    size: u64,
    /// The number of blocks.
    blocks: u64,
    /// The location.
    location: Location,
}

impl WrittenContent {
    /// Returns the content of a file without blocks.
    fn without_blocks(kind: u16, size: u64, location: Location) -> Self {
        Self {
            kind,
            size,
            blocks: 0,
            location,
        }
    }
}

impl<'disk, D: DiskFile> MetadataWriter<'disk, D> {
    /// Allocates the bitmaps and the tables of all groups.
    fn new(
        volume: Volume<'disk, D>,
        geometry: Geometry,
        max_groups: u32,
        uuid: [u8; 16],
    ) -> Result<Self, VolumeError> {
        let mut allocator = volume.allocator;
        // A disk with the maximum size would have had more descriptors.
        for group in geometry::backup_groups(geometry.groups) {
            let used = geometry::backup_blocks(group, geometry.groups);
            allocator.release(used.end..geometry::backup_blocks(group, max_groups).end);
        }
        allocator.truncate(geometry.blocks());

        let mut one_for_each_group = |count: u32| {
            (0..geometry.groups)
                .map(|_| Ok(allocator.allocate_contiguous(count.into())?.start))
                .collect::<Result<Vec<_>, VolumeError>>()
        };
        let block_bitmaps = one_for_each_group(1)?;
        let inode_bitmaps = one_for_each_group(1)?;
        let inode_tables = one_for_each_group(geometry.table_blocks())?;
        let bitmaps = block_bitmaps.into_iter().zip(inode_bitmaps);
        let groups =
            bitmaps
                .zip(inode_tables)
                .map(|((block_bitmap, inode_bitmap), inode_table)| GroupLayout {
                    block_bitmap,
                    inode_bitmap,
                    inode_table,
                    directories: 0,
                });
        Ok(Self {
            disk: volume.disk,
            writer: volume.writer,
            inode_writer: BufferedWriter::new(),
            allocator,
            geometry,
            groups: groups.collect(),
            uuid,
            seed: continue_crc32c(u32::MAX, &uuid),
        })
    }

    /// Allocates and writes a block. Returns its position.
    fn write_block(&mut self, block: &[u8; BLOCK_SIZE_USIZE]) -> Result<u64, VolumeError> {
        let position = self.allocator.allocate(1)?.start;
        self.write_at_block(position, block)?;
        Ok(position)
    }

    /// Writes bytes at the start of a block.
    fn write_at_block(&mut self, block: u64, bytes: &[u8]) -> Result<(), VolumeError> {
        let position = block.saturating_mul(BLOCK_SIZE_U64);
        self.writer.write(self.disk, position, bytes)
    }

    /// Writes the content of an extent tree. Returns its root and the number of its blocks.
    fn write_extents(
        &mut self,
        extents: &[Extent],
        number: u32,
    ) -> Result<(Location, u64), VolumeError> {
        let mut blocks = extents.iter().fold(0_u64, |sum, extent| {
            sum.saturating_add(extent.length.into())
        });
        let seed = inode::checksum_seed(self.seed, number);
        let root = extent_tree::write(extents, seed, |block| {
            blocks = blocks.saturating_add(1);
            self.write_block(block)
        })?;
        Ok((Location::Extents(root), blocks))
    }

    /// Creates the journal. Returns the root of its extents.
    fn write_journal(&mut self) -> Result<[u8; ROOT_SIZE], VolumeError> {
        let blocks = self.geometry.journal_blocks();
        let range = self.allocator.allocate_contiguous(blocks.into())?;
        let superblock = JournalSuperblock::new(blocks, self.uuid);
        self.write_at_block(range.start, superblock.as_bytes())?;
        let extent = Extent::new(0, &range).ok_or(VolumeError::Full)?;
        let (location, blocks) = self.write_extents(&[extent], JOURNAL_INODE)?;
        let properties = Properties {
            mode: inode::FILE | 0o600,
            user: 0,
            group: 0,
            links: 1,
            size: blocks.saturating_mul(BLOCK_SIZE_U64),
            blocks,
            modified: Timestamp::default(),
            location,
            attribute_block: 0,
            attributes: [0; INODE_SPACE],
        };
        self.write_inode(JOURNAL_INODE, &properties)?;
        Ok(match location {
            Location::Extents(root) => root,
            _ => [0; ROOT_SIZE],
        })
    }

    /// Writes the inode of a file, and its content if that is not on the disk yet. `inodes` are the
    /// inode of the file and that of its directory.
    fn write_node(
        &mut self,
        tree: &FileTree,
        numbering: &Numbering,
        id: NodeId,
        (number, parent): (u32, u32),
    ) -> Result<(), VolumeError> {
        let node = tree.node(id);
        let mut links = node.links;
        let content = match &node.content {
            NodeContent::Directory(directory) => {
                let (content, subdirectories) =
                    self.write_directory(tree, numbering, directory, (number, parent))?;
                self.count_directory(number);
                // The kernel uses the number 1 if there are too many subdirectories.
                let count = subdirectories.saturating_add(2);
                links = if count > MAX_LINKS { 1 } else { count };
                content
            }
            NodeContent::File { size, extents } => {
                let (location, blocks) = self.write_extents(extents, number)?;
                WrittenContent {
                    kind: inode::FILE,
                    size: *size,
                    blocks,
                    location,
                }
            }
            NodeContent::SymbolicLink(target) => self.write_symbolic_link(target, number)?,
            NodeContent::CharacterDevice(number) => {
                let device = Location::Device(*number);
                WrittenContent::without_blocks(inode::CHARACTER_DEVICE, 0, device)
            }
            NodeContent::BlockDevice(number) => {
                let device = Location::Device(*number);
                WrittenContent::without_blocks(inode::BLOCK_DEVICE, 0, device)
            }
            NodeContent::Pipe => WrittenContent::without_blocks(inode::PIPE, 0, Location::None),
        };
        let properties = self.with_attributes(node, links, &content)?;
        self.write_inode(number, &properties)
    }

    /// Writes the block with the attributes of a file, if it needs one, and returns all properties.
    fn with_attributes(
        &mut self,
        node: &Node,
        links: u32,
        content: &WrittenContent,
    ) -> Result<Properties, VolumeError> {
        let mut properties = Properties {
            mode: content.kind | node.permissions,
            user: node.user,
            group: node.group,
            // The tree limits the number of links.
            links: links.try_into().unwrap_or(u16::MAX),
            size: content.size,
            blocks: content.blocks,
            modified: node.modified,
            location: content.location,
            attribute_block: 0,
            attributes: [0; INODE_SPACE],
        };
        match &node.attributes {
            EncodedAttributes::None => {}
            EncodedAttributes::Inode(attributes) => properties.attributes = **attributes,
            EncodedAttributes::Block(block) => {
                let position = self.allocator.allocate(1)?.start;
                let mut block = block.clone();
                attributes::add_checksum(&mut block, self.seed, position);
                self.write_at_block(position, &block[..])?;
                properties.attribute_block = position;
                properties.blocks = properties.blocks.saturating_add(1);
            }
        }
        Ok(properties)
    }

    /// Writes a directory. Returns its content and the number of its subdirectories.
    fn write_directory(
        &mut self,
        tree: &FileTree,
        numbering: &Numbering,
        directory: &Directory,
        (number, parent): (u32, u32),
    ) -> Result<(WrittenContent, u32), VolumeError> {
        let mut extents = Vec::new();
        let mut blocks = 0_u64;
        let mut subdirectories = 0_u32;
        let seed = inode::checksum_seed(self.seed, number);
        let mut writer = DirectoryWriter::new(seed, |block| {
            extent_tree::append(&mut extents, self.write_block(block)?);
            blocks = blocks.saturating_add(1);
            Ok(())
        });
        writer.add(b".", number, FileType::Directory)?;
        writer.add(b"..", parent, FileType::Directory)?;
        for (name, child) in directory.entries() {
            let kind = file_type(&tree.node(child).content);
            if kind == FileType::Directory {
                subdirectories = subdirectories.saturating_add(1);
            }
            writer.add(name, numbering.inode(child), kind)?;
        }
        writer.finish()?;
        let size = blocks.saturating_mul(BLOCK_SIZE_U64);
        let (location, blocks) = self.write_extents(&extents, number)?;
        let content = WrittenContent {
            kind: inode::DIRECTORY,
            size,
            blocks,
            location,
        };
        Ok((content, subdirectories))
    }

    /// Writes a symbolic link. A short target is in the inode.
    fn write_symbolic_link(
        &mut self,
        target: &[u8],
        number: u32,
    ) -> Result<WrittenContent, VolumeError> {
        let kind = inode::SYMBOLIC_LINK;
        let size = ByteSize::from_usize(target.len()).as_u64();
        // A zero follows the target in both places.
        let mut inline = [0; ROOT_SIZE];
        if target.len() < inline.len() {
            for (byte, value) in inline.iter_mut().zip(target) {
                *byte = *value;
            }
            let location = Location::Inline(inline);
            return Ok(WrittenContent::without_blocks(kind, size, location));
        }
        let mut block = [0; BLOCK_SIZE_USIZE];
        for (byte, value) in block.iter_mut().zip(target) {
            *byte = *value;
        }
        let mut extents = Vec::new();
        extent_tree::append(&mut extents, self.write_block(&block)?);
        let (location, blocks) = self.write_extents(&extents, number)?;
        Ok(WrittenContent {
            kind,
            size,
            blocks,
            location,
        })
    }

    /// Returns the group of an inode and its index in the group.
    fn place_of_inode(&self, number: u32) -> (usize, u32) {
        let index = number.saturating_sub(1);
        // A group has at least 16 inodes.
        let per_group = self.geometry.inodes_per_group.max(1);
        let group = usize::try_from(index / per_group).unwrap_or(usize::MAX);
        (group, index % per_group)
    }

    /// Counts an inode as a directory.
    fn count_directory(&mut self, number: u32) {
        let (group, _) = self.place_of_inode(number);
        if let Some(group) = self.groups.get_mut(group) {
            group.directories = group.directories.saturating_add(1);
        }
    }

    /// Writes an inode to the table of its group.
    fn write_inode(&mut self, number: u32, properties: &Properties) -> Result<(), VolumeError> {
        let inode = Inode::new(properties, inode::checksum_seed(self.seed, number));
        let (group, index) = self.place_of_inode(number);
        // The disk has at least as many inodes as the tree.
        let table = self.groups.get(group).ok_or(VolumeError::Full)?.inode_table;
        let position = table
            .saturating_mul(BLOCK_SIZE_U64)
            .saturating_add(u64::from(index).saturating_mul(INODE_SIZE.into()));
        self.inode_writer
            .write(self.disk, position, inode.as_bytes())
    }

    /// Writes the bitmaps, the group descriptors and the superblocks.
    fn finish(
        mut self,
        used_inodes: u32,
        hash_seed: [u8; 16],
        journal_location: [u8; ROOT_SIZE],
    ) -> Result<DiskSummary, VolumeError> {
        self.inode_writer.flush(self.disk)?;
        let descriptors = self.write_bitmaps(used_inodes)?;
        let free_blocks = self.allocator.free_blocks();
        let overhead = self.geometry.overhead();
        let properties = FilesystemProperties {
            geometry: self.geometry,
            free_blocks,
            free_inodes: self.geometry.inodes().saturating_sub(used_inodes),
            overhead: overhead.try_into().unwrap_or(0),
            uuid: self.uuid,
            hash_seed,
            journal_location,
            journal_size: self.geometry.journal_blocks().saturating_mul(BLOCK_SIZE),
        };
        for group in geometry::backup_groups(self.geometry.groups) {
            let superblock = Superblock::new(&properties, group);
            let start = geometry::blocks_of(group).start;
            self.write_at_block(start.saturating_add(1), &descriptors)?;
            let position = match group {
                0 => superblock::OFFSET,
                _ => start.saturating_mul(BLOCK_SIZE_U64),
            };
            self.writer
                .write(self.disk, position, superblock.as_bytes())?;
        }
        self.writer.flush(self.disk)?;

        let blocks = self.geometry.blocks();
        let used = blocks.saturating_sub(free_blocks).saturating_sub(overhead);
        Ok(DiskSummary {
            size: ByteSize::from_bytes(blocks.saturating_mul(BLOCK_SIZE_U64)),
            used: ByteSize::from_bytes(used.saturating_mul(BLOCK_SIZE_U64)),
            files: used_inodes.saturating_sub(FIRST_INODE).saturating_add(2),
        })
    }

    /// Writes the bitmaps of all groups that are in use. Returns the group descriptors.
    fn write_bitmaps(&mut self, used_inodes: u32) -> Result<Vec<u8>, VolumeError> {
        let free: Vec<_> = self.allocator.free_ranges().collect();
        let groups = std::mem::take(&mut self.groups);
        let per_group = self.geometry.inodes_per_group;
        let mut descriptors = Vec::new();
        let mut inodes = used_inodes;
        for (group, layout) in (0..).zip(&groups) {
            let (block_bitmap, free_blocks) = block_bitmap(&free, group);
            let used_in_group = inodes.min(per_group);
            inodes = inodes.saturating_sub(used_in_group);
            let mut properties = GroupProperties {
                block_bitmap: layout.block_bitmap,
                inode_bitmap: layout.inode_bitmap,
                inode_table: layout.inode_table,
                free_blocks,
                free_inodes: per_group.saturating_sub(used_in_group),
                directories: layout.directories,
                flags: INODES_ZEROED,
                block_bitmap_checksum: 0,
                inode_bitmap_checksum: 0,
            };
            // The kernel requires the bitmap of the last group.
            let is_last = group.saturating_add(1) == self.geometry.groups;
            if is_last || free_blocks != self.free_blocks_of_unused_group(group) {
                self.write_at_block(layout.block_bitmap, &block_bitmap)?;
                properties.block_bitmap_checksum = continue_crc32c(self.seed, &block_bitmap);
            } else {
                properties.flags |= BLOCKS_UNINITIALIZED;
            }
            if used_in_group > 0 {
                let bitmap = inode_bitmap(used_in_group, per_group);
                self.write_at_block(layout.inode_bitmap, &bitmap)?;
                let length = usize::try_from(per_group / 8).unwrap_or(usize::MAX);
                let inodes = bitmap.get(..length).unwrap_or(&bitmap);
                properties.inode_bitmap_checksum = continue_crc32c(self.seed, inodes);
            } else {
                properties.flags |= INODES_UNINITIALIZED;
            }
            let descriptor = GroupDescriptor::new(group, &properties, self.seed);
            descriptors.extend_from_slice(descriptor.as_bytes());
        }
        Ok(descriptors)
    }

    /// Returns the number of free blocks in a group that contains only a copy of the superblock and
    /// the descriptors, or nothing.
    fn free_blocks_of_unused_group(&self, group: u32) -> u32 {
        if geometry::has_backup(group) {
            let used = self.geometry.descriptor_blocks().saturating_add(1);
            BLOCKS_PER_GROUP.saturating_sub(used)
        } else {
            BLOCKS_PER_GROUP
        }
    }
}
