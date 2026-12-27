//! The files of one layer, and their effect on the merged files.

use std::io::{self, Read};

use kiln_units::ByteSize;
use thiserror::Error;

use crate::ext4::{
    AttributeError, DeviceNumber, DeviceNumberError, DiskFile, EncodedAttributes, Volume,
    VolumeError,
};
use crate::file_tree::{FileTree, LayerNumber, Node, NodeContent, Place, TreeError};
use crate::tar::{Entry, EntryKind, Sequential, TarError, TarReader};

/// The start of the name of a file that removes another one.
const WHITEOUT_PREFIX: &[u8] = b".wh.";

/// The name of a file that removes everything else in its directory.
const OPAQUE_WHITEOUT: &[u8] = b".wh..wh..opq";

/// The start of the names with a special meaning. Only AUFS, a former storage driver of Docker, has
/// written others than [`OPAQUE_WHITEOUT`], and they contain nothing for the image.
const SPECIAL_PREFIX: &[u8] = b".wh..wh.";

/// The archive of a layer cannot be unpacked.
#[derive(Debug, Error)]
pub enum LayerError {
    /// The archive is invalid, or cannot be read.
    #[error(transparent)]
    Archive(#[from] TarError),
    /// A file cannot be added to the disk.
    #[error("cannot unpack `{path}`: {source}")]
    File {
        /// The path in the archive, with escape sequences for special characters.
        path: String,
        /// The cause.
        source: FileError,
    },
}

/// A file of a layer cannot be added to the disk.
#[derive(Debug, Error)]
pub enum FileError {
    /// The file has no place in the tree.
    #[error(transparent)]
    Tree(#[from] TreeError),
    /// An extended attribute cannot be stored.
    #[error(transparent)]
    Attribute(#[from] AttributeError),
    /// The number of a device is too large.
    #[error(transparent)]
    Device(#[from] DeviceNumberError),
    /// The content cannot be written.
    #[error(transparent)]
    Volume(#[from] VolumeError),
}

/// A reader that fails after a number of bytes, because compressed data can expand without limit.
pub(crate) struct LimitedReader<R> {
    /// The source.
    source: R,
    /// The number of bytes until the limit.
    rest: u64,
}

impl<R> LimitedReader<R> {
    /// Returns a reader with a limit.
    pub(crate) fn new(source: R, limit: ByteSize) -> Self {
        Self {
            source,
            rest: limit.as_u64(),
        }
    }

    /// Returns the source.
    pub(crate) fn into_source(self) -> R {
        self.source
    }
}

impl<R: Read> Read for LimitedReader<R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let count = self.source.read(bytes)?;
        let rest = self.rest.checked_sub(ByteSize::from_usize(count).as_u64());
        self.rest = rest.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::FileTooLarge,
                "the decompressed content is larger than the maximum size of a disk",
            )
        })?;
        Ok(count)
    }
}

/// Adds the files of a layer to the tree, and their content to the disk. `archive` is not
/// compressed.
///
/// # Errors
///
/// Fails if the archive is invalid, or if the disk cannot be written.
pub(crate) fn unpack<D: DiskFile>(
    archive: impl Read,
    layer: LayerNumber,
    tree: &mut FileTree,
    volume: &mut Volume<'_, D>,
) -> Result<(), LayerError> {
    let mut archive = TarReader::new(Sequential(archive));
    while let Some(entry) = archive.next_entry()? {
        // Most files are valid, so the path is only copied for an error.
        let result = match whiteout(&entry.path) {
            Some(whiteout) => remove(tree, &entry.path, whiteout, layer),
            None => add(&mut archive, &entry, layer, tree, volume),
        };
        result.map_err(|source| LayerError::File {
            path: String::from_utf8_lossy(&entry.path)
                .escape_debug()
                .to_string(),
            source,
        })?;
        volume.release(&tree.take_released());
    }
    Ok(())
}

/// The effect of a file whose name starts with [`WHITEOUT_PREFIX`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Whiteout {
    /// The file with the rest of the name is removed.
    File,
    /// All files in the directory are removed.
    Directory,
    /// The file has no effect.
    None,
}

/// Returns the effect of a file, or nothing if it is an ordinary one.
fn whiteout(path: &[u8]) -> Option<Whiteout> {
    let mut names = path.rsplit(|byte| *byte == b'/');
    let name = names.find(|name| !matches!(name, [] | [b'.']))?;
    if !name.starts_with(WHITEOUT_PREFIX) {
        return None;
    }
    Some(if name == OPAQUE_WHITEOUT {
        Whiteout::Directory
    } else if name.starts_with(SPECIAL_PREFIX) {
        Whiteout::None
    } else {
        Whiteout::File
    })
}

/// Removes files of the layers below.
fn remove(
    tree: &mut FileTree,
    path: &[u8],
    whiteout: Whiteout,
    layer: LayerNumber,
) -> Result<(), FileError> {
    if whiteout == Whiteout::None {
        return Ok(());
    }
    let Some(Place::Name { directory, name }) = tree.existing_place(path)? else {
        return Ok(());
    };
    if whiteout == Whiteout::Directory {
        tree.clear_lower(directory, layer);
        return Ok(());
    }
    let name = match name.strip_prefix(WHITEOUT_PREFIX) {
        None | Some(b"" | b"." | b"..") => return Err(TreeError::Whiteout.into()),
        Some(name) => name.into(),
    };
    tree.remove_lower(&Place::Name { directory, name }, layer);
    Ok(())
}

/// Adds a file, whose content is next in the archive.
fn add<D: DiskFile>(
    archive: &mut impl Read,
    entry: &Entry,
    layer: LayerNumber,
    tree: &mut FileTree,
    volume: &mut Volume<'_, D>,
) -> Result<(), FileError> {
    let place = tree.place(&entry.path, layer)?;
    let content = match &entry.kind {
        EntryKind::HardLink(target) => {
            let target = tree.existing_place(target)?.ok_or(TreeError::LinkTarget)?;
            // The properties of the target are those of its own entry.
            return Ok(tree.link(&place, &target, layer)?);
        }
        EntryKind::File(map) => NodeContent::File {
            size: map.size(),
            extents: volume.write_file(map, archive)?.into(),
        },
        EntryKind::Directory => NodeContent::Directory(crate::file_tree::Directory::default()),
        EntryKind::SymbolicLink(target) if target.is_empty() => {
            return Err(TreeError::EmptyLink.into());
        }
        EntryKind::SymbolicLink(target) if target.len() > crate::limits::MAX_PATH_LENGTH => {
            return Err(TreeError::PathLength.into());
        }
        EntryKind::SymbolicLink(target) => NodeContent::SymbolicLink(target.as_slice().into()),
        EntryKind::CharacterDevice(major, minor) => {
            NodeContent::CharacterDevice(DeviceNumber::new(*major, *minor)?)
        }
        EntryKind::BlockDevice(major, minor) => {
            NodeContent::BlockDevice(DeviceNumber::new(*major, *minor)?)
        }
        EntryKind::Pipe => NodeContent::Pipe,
    };
    let node = Node {
        // Linux ignores the permissions of a symbolic link, and always reports these.
        permissions: match &content {
            NodeContent::SymbolicLink(_) => 0o777,
            _ => entry.permissions,
        },
        user: entry.user,
        group: entry.group,
        modified: entry.modified,
        attributes: EncodedAttributes::new(entry.attributes.clone())?,
        links: 0,
        content,
    };
    Ok(tree.insert(&place, node, layer)?)
}
