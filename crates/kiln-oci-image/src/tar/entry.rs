//! A file in an archive, with all its properties.

use super::header::{self, Header};
use super::pax::PaxRecords;
use super::{SparseMap, TarError};

/// A time with nanoseconds.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Timestamp {
    /// The seconds since 1970, rounded down.
    pub(crate) seconds: i64,
    /// The nanoseconds since the start of the second.
    pub(crate) nanoseconds: u32,
}

/// An extended attribute of a file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ExtendedAttribute {
    /// The complete name, such as `security.capability`.
    pub(crate) name: Vec<u8>,
    /// The value, in the format of the system call `getxattr`.
    pub(crate) value: Vec<u8>,
}

/// The type of a file, with the properties that only this type has.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum EntryKind {
    /// A file, whose content follows in the archive.
    File(SparseMap),
    /// A directory.
    Directory,
    /// A symbolic link with this target.
    SymbolicLink(Vec<u8>),
    /// Another name of the file with this path.
    HardLink(Vec<u8>),
    /// A character device with a major and a minor number.
    CharacterDevice(u32, u32),
    /// A block device with a major and a minor number.
    BlockDevice(u32, u32),
    /// A named pipe.
    Pipe,
}

/// A file in an archive.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Entry {
    /// The path, as it is in the archive.
    pub(crate) path: Vec<u8>,
    /// The type.
    pub(crate) kind: EntryKind,
    /// The permissions, with the bits for the user ID, the group ID and the sticky bit.
    pub(crate) permissions: u16,
    /// The ID of the user.
    pub(crate) user: u32,
    /// The ID of the group.
    pub(crate) group: u32,
    /// The time of the last modification.
    pub(crate) modified: Timestamp,
    /// The extended attributes.
    pub(crate) attributes: Vec<ExtendedAttribute>,
}

/// Returns an entry for a file with content.
pub(super) fn file(
    header: &Header,
    kind: u8,
    records: PaxRecords,
    long_path: Option<Vec<u8>>,
    map: SparseMap,
) -> Result<Entry, TarError> {
    match kind {
        header::FILE | header::GNU_SPARSE => {
            entry(header, EntryKind::File(map), records, long_path)
        }
        _ => Err(TarError::Kind(kind)),
    }
}

/// Returns an entry for a file without content.
pub(super) fn link_or_special_file(
    header: &Header,
    kind: u8,
    mut records: PaxRecords,
    long_path: Option<Vec<u8>>,
    long_target: Option<Vec<u8>>,
) -> Result<Entry, TarError> {
    let target = long_target.or(records.target.take());
    let kind = match kind {
        header::HARD_LINK => EntryKind::HardLink(target.unwrap_or_else(|| header.target())),
        header::SYMBOLIC_LINK => EntryKind::SymbolicLink(target.unwrap_or_else(|| header.target())),
        header::CHARACTER_DEVICE => {
            let (major, minor) = header.device()?;
            EntryKind::CharacterDevice(major, minor)
        }
        header::BLOCK_DEVICE => {
            let (major, minor) = header.device()?;
            EntryKind::BlockDevice(major, minor)
        }
        header::DIRECTORY => EntryKind::Directory,
        header::PIPE => EntryKind::Pipe,
        _ => return Err(TarError::Kind(kind)),
    };
    entry(header, kind, records, long_path)
}

/// Returns an entry. An extended header has precedence over the fields of the header.
fn entry(
    header: &Header,
    kind: EntryKind,
    records: PaxRecords,
    long_path: Option<Vec<u8>>,
) -> Result<Entry, TarError> {
    let modified = match records.modified {
        Some(modified) => modified,
        None => Timestamp {
            seconds: header.modified()?,
            nanoseconds: 0,
        },
    };
    let sparse_path = records.sparse.and_then(|sparse| sparse.path);
    let path = sparse_path.or(long_path).or(records.path);
    let attributes = records.attributes.into_iter();
    Ok(Entry {
        path: path.unwrap_or_else(|| header.path()),
        kind,
        permissions: header.permissions()?,
        user: records.user.map_or_else(|| header.user(), Ok)?,
        group: records.group.map_or_else(|| header.group(), Ok)?,
        modified,
        attributes: attributes
            .map(|(name, value)| ExtendedAttribute { name, value })
            .collect(),
    })
}
