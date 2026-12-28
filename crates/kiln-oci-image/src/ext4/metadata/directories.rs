//! The directories of a tree, with an index if they need more than one block.

use super::{MetadataWriter, WrittenContent};
use crate::ext4::directory::{self, DirectoryWriter, FileType};
use crate::ext4::directory_index::{self, HashedFile, IndexedDirectory};
use crate::ext4::disk_file::DiskFile;
use crate::ext4::inode::{self, Location};
use crate::ext4::inode_numbering::Numbering;
use crate::ext4::name_hash::name_hash;
use crate::ext4::{BLOCK_SIZE_U64, VolumeError, extent_tree};
use crate::file_tree::{Directory, FileTree, NodeContent};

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

impl<D: DiskFile> MetadataWriter<'_, D> {
    /// Writes a directory. Returns its content and the number of its subdirectories.
    pub(super) fn write_directory(
        &mut self,
        tree: &FileTree,
        numbering: &Numbering,
        directory: &Directory,
        (number, parent): (u32, u32),
    ) -> Result<(WrittenContent, u32), VolumeError> {
        let files = || {
            let entries = directory.entries();
            entries.map(|(name, child)| {
                let kind = file_type(&tree.node(child).content);
                (name, numbering.inode(child), kind)
            })
        };
        let indexed = self.with_index(directory, files());
        let mut extents = Vec::new();
        let mut blocks = 0_u64;
        let seed = inode::checksum_seed(self.seed, number);
        let write_block = |block: &_| {
            extent_tree::append(&mut extents, self.write_block(block)?);
            blocks = blocks.saturating_add(1);
            Ok(())
        };
        if let Some(indexed) = &indexed {
            indexed.write((number, parent), seed, write_block)?;
        } else {
            let mut writer = DirectoryWriter::new(seed, write_block);
            writer.add(b".", number, FileType::Directory)?;
            writer.add(b"..", parent, FileType::Directory)?;
            for (name, inode, kind) in files() {
                writer.add(name, inode, kind)?;
            }
            writer.finish_block()?;
        }
        let size = blocks.saturating_mul(BLOCK_SIZE_U64);
        let (location, blocks) = self.write_extents(&extents, number)?;
        let location = match location {
            Location::Extents(root) if indexed.is_some() => Location::IndexedExtents(root),
            location => location,
        };
        let content = WrittenContent {
            kind: inode::DIRECTORY,
            size,
            blocks,
            location,
        };
        let subdirectories = files().filter(|(_, _, kind)| *kind == FileType::Directory);
        // The memory limit of the tree keeps the number far below 2³².
        let subdirectories = subdirectories.count().try_into().unwrap_or(u32::MAX);
        Ok((content, subdirectories))
    }

    /// Returns a directory with an index, or nothing if it is too small or too large for one.
    fn with_index<'tree>(
        &self,
        directory: &Directory,
        files: impl Iterator<Item = (&'tree [u8], u32, FileType)>,
    ) -> Option<IndexedDirectory<'tree>> {
        let size = directory::entries_size(directory.names().map(<[u8]>::len));
        if !directory_index::is_useful(directory.file_count(), size) {
            return None;
        }
        let files = files.map(|(name, inode, kind)| HashedFile {
            hash: name_hash(name, &self.hash_seed),
            inode,
            name,
            kind,
        });
        IndexedDirectory::new(files.collect())
    }

    /// Counts an inode as a directory.
    pub(super) fn count_directory(&mut self, number: u32) {
        let (group, _) = self.place_of_inode(number);
        if let Some(group) = self.groups.get_mut(group) {
            group.directories = group.directories.saturating_add(1);
        }
    }
}
