//! Extended attributes, such as the capabilities of a program.
//!
//! ext4 stores them after the fields of an inode, where 92 bytes are free, or in a separate block.
//! In both places, the entries with the names grow from the start, and the values from the end.

use kiln_crc32c::continue_crc32c;
use thiserror::Error;
use zerocopy::little_endian::{U16, U32};
use zerocopy::{Immutable, IntoBytes, Unaligned};

use super::BLOCK_SIZE_USIZE;
use crate::limits::MAX_NAME_LENGTH;
use crate::tar::ExtendedAttribute;

/// The magic number before the attributes, in an inode and in a block.
const MAGIC: U32 = U32::new(0xea02_0000);

/// The space for attributes in an inode, with the magic number.
pub(super) const INODE_SPACE: usize = 96;

/// The size of the header in an inode: the magic number.
const INODE_HEADER_SIZE: usize = 4;

/// The size of the header in a block.
const BLOCK_HEADER_SIZE: usize = 32;

/// The namespaces, with their numbers. The kernel stores the number instead of the prefix.
const NAMESPACES: [(&[u8], u8); 3] = [(b"user.", 1), (b"trusted.", 4), (b"security.", 6)];

/// The names of access control lists, which are stored in another format, with their numbers.
const ACCESS_LISTS: [(&[u8], u8); 2] = [
    (b"system.posix_acl_access", 2),
    (b"system.posix_acl_default", 3),
];

/// An extended attribute cannot be stored.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum AttributeError {
    /// The name is empty or too long.
    #[error("invalid name of the extended attribute `{0}`")]
    Name(String),
    /// The access control list is invalid.
    #[error("invalid access control list in the extended attribute `{0}`")]
    AccessList(String),
    /// The attributes do not fit in a block.
    #[error("the extended attributes have more than {BLOCK_SIZE_USIZE} bytes")]
    Size,
}

/// The header of a block with attributes.
#[derive(Immutable, IntoBytes)]
#[repr(C)]
struct BlockHeader {
    /// The magic number.
    magic: U32,
    /// The number of inodes that use the block.
    references: U32,
    /// The number of blocks.
    blocks: U32,
    /// The hash of all attributes.
    hash: U32,
    /// The checksum of the block.
    checksum: U32,
    /// Unused bytes.
    reserved: [U32; 3],
}

/// The fixed part of an entry, which precedes the name.
#[derive(Immutable, IntoBytes, Unaligned)]
#[repr(C)]
struct EntryHeader {
    /// The length of the name without its prefix.
    name_length: u8,
    /// The number of the prefix.
    namespace: u8,
    /// The position of the value.
    value_offset: U16,
    /// The inode with the value, which this writer does not use.
    value_inode: U32,
    /// The size of the value.
    value_size: U32,
    /// The hash of the name and the value.
    hash: U32,
}

/// An attribute in the format of the disk.
#[derive(Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Attribute {
    /// The number of the prefix.
    namespace: u8,
    /// The length of the name. The kernel requires this order in a block.
    name_length: u8,
    /// The name without its prefix.
    name: Vec<u8>,
    /// The value.
    value: Vec<u8>,
}

impl Attribute {
    /// Converts an attribute. Returns nothing for a namespace that Linux does not have, such as
    /// `com.apple`. Docker also ignores these.
    fn new(attribute: ExtendedAttribute) -> Result<Option<Self>, AttributeError> {
        let display = || attribute.name.escape_ascii().to_string();
        let access_list = ACCESS_LISTS
            .iter()
            .find(|(name, _)| *name == attribute.name);
        if let Some((_, namespace)) = access_list {
            let value = access_list_to_disk(&attribute.value);
            return Ok(Some(Self {
                namespace: *namespace,
                name_length: 0,
                name: Vec::new(),
                value: value.ok_or_else(|| AttributeError::AccessList(display()))?,
            }));
        }
        let namespace = NAMESPACES
            .iter()
            .find_map(|(prefix, number)| Some((attribute.name.strip_prefix(*prefix)?, *number)));
        let Some((name, namespace)) = namespace else {
            return Ok(None);
        };
        let length = u8::try_from(name.len()).ok().filter(|length| *length > 0);
        Ok(Some(Self {
            namespace,
            name_length: length.ok_or_else(|| AttributeError::Name(display()))?,
            name: name.to_vec(),
            value: attribute.value,
        }))
    }

    /// Returns the hash of the name and the value.
    fn hash(&self) -> u32 {
        let name = self
            .name
            .iter()
            .fold(0_u32, |hash, byte| hash.rotate_left(5) ^ u32::from(*byte));
        self.value.chunks(4).fold(name, |hash, chunk| {
            let mut word = [0; 4];
            for (byte, value) in word.iter_mut().zip(chunk) {
                *byte = *value;
            }
            hash.rotate_left(16) ^ u32::from_le_bytes(word)
        })
    }
}

/// Converts an access control list from the format of the system calls to that of the disk, which
/// has no IDs for entries that do not need one. Returns nothing for a list that Linux refuses. It
/// could not read such a list from the disk, and would deny access to the file.
fn access_list_to_disk(value: &[u8]) -> Option<Vec<u8>> {
    /// The tags of entries for a user and for a group with an ID.
    const WITH_ID: [u16; 2] = [0x02, 0x08];
    /// The tags of entries for the owner, the group of the file, the mask and all others.
    const WITHOUT_ID: [u16; 4] = [0x01, 0x04, 0x10, 0x20];

    let (version, entries) = value.split_first_chunk::<4>()?;
    if u32::from_le_bytes(*version) != 2 {
        return None;
    }
    let (entries, []) = entries.as_chunks::<8>() else {
        return None;
    };
    let mut list = 1_u32.to_le_bytes().to_vec();
    for [tag_1, tag_2, permission_1, permission_2, id @ ..] in entries {
        list.extend([tag_1, tag_2, permission_1, permission_2]);
        let tag = u16::from_le_bytes([*tag_1, *tag_2]);
        if WITH_ID.contains(&tag) {
            list.extend(id);
        } else if !WITHOUT_ID.contains(&tag) {
            return None;
        }
    }
    Some(list)
}

/// The attributes of a file in the format of the disk.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) enum EncodedAttributes {
    /// The file has no attributes.
    #[default]
    None,
    /// The attributes are in the inode.
    Inode(Box<[u8; INODE_SPACE]>),
    /// The attributes are in a block, whose checksum is missing.
    Block(Box<[u8; BLOCK_SIZE_USIZE]>),
}

impl EncodedAttributes {
    /// Converts attributes.
    ///
    /// # Errors
    ///
    /// Fails if an attribute is invalid, or if they need more than a block.
    pub(crate) fn new(attributes: Vec<ExtendedAttribute>) -> Result<Self, AttributeError> {
        const { assert!(size_of::<BlockHeader>() == BLOCK_HEADER_SIZE) };
        const { assert!(MAX_NAME_LENGTH == 255) };
        let mut converted = Vec::new();
        for attribute in attributes {
            converted.extend(Attribute::new(attribute)?);
        }
        if converted.is_empty() {
            return Ok(Self::None);
        }
        converted.sort();
        let mut inode = Box::new([0; INODE_SPACE]);
        // The offsets in an inode count from the first entry, and those in a block from its start.
        if encode(&converted, &mut inode[..], INODE_HEADER_SIZE, 0).is_some() {
            write_at(&mut inode[..], 0, MAGIC.as_bytes()).ok_or(AttributeError::Size)?;
            return Ok(Self::Inode(inode));
        }
        let mut block = Box::new([0; BLOCK_SIZE_USIZE]);
        let hash = encode(
            &converted,
            &mut block[..],
            BLOCK_HEADER_SIZE,
            BLOCK_HEADER_SIZE,
        )
        .ok_or(AttributeError::Size)?;
        let header = BlockHeader {
            magic: MAGIC,
            references: U32::new(1),
            blocks: U32::new(1),
            hash: U32::new(hash),
            checksum: U32::ZERO,
            reserved: [U32::ZERO; 3],
        };
        write_at(&mut block[..], 0, header.as_bytes()).ok_or(AttributeError::Size)?;
        Ok(Self::Block(block))
    }

    /// Returns the memory for the attributes, in bytes.
    pub(crate) fn memory(&self) -> usize {
        match self {
            Self::None => 0,
            Self::Inode(_) => INODE_SPACE,
            Self::Block(_) => BLOCK_SIZE_USIZE,
        }
    }
}

/// Writes entries and values. `header` is the size of the header, and `base` the value offset of
/// the first entry. Returns the hash of all attributes, or nothing if there is not enough space.
fn encode(attributes: &[Attribute], space: &mut [u8], header: usize, base: usize) -> Option<u32> {
    let mut entry_start = header;
    let mut value_start = space.len();
    let mut block_hash = 0_u32;
    for attribute in attributes {
        let value_size = attribute.value.len().checked_next_multiple_of(4)?;
        value_start = value_start.checked_sub(value_size)?;
        let hash = attribute.hash();
        let offset = value_start.checked_sub(header)?.checked_add(base)?;
        let entry = EntryHeader {
            name_length: attribute.name_length,
            namespace: attribute.namespace,
            // The kernel expects the offset 0 for an empty value.
            value_offset: match attribute.value.len() {
                0 => U16::ZERO,
                _ => U16::new(offset.try_into().ok()?),
            },
            value_inode: U32::ZERO,
            value_size: U32::new(attribute.value.len().try_into().ok()?),
            hash: U32::new(hash),
        };
        let name_start = entry_start.checked_add(size_of::<EntryHeader>())?;
        let entry_end = name_start
            .checked_add(attribute.name.len())?
            .checked_next_multiple_of(4)?;
        // Four zeros follow the last entry.
        if entry_end.checked_add(4)? > value_start {
            return None;
        }
        write_at(space, entry_start, entry.as_bytes())?;
        write_at(space, name_start, &attribute.name)?;
        write_at(space, value_start, &attribute.value)?;
        entry_start = entry_end;
        block_hash = block_hash.rotate_left(16) ^ hash;
    }
    Some(block_hash)
}

/// Copies bytes to a position.
fn write_at(space: &mut [u8], position: usize, bytes: &[u8]) -> Option<()> {
    let end = position.checked_add(bytes.len())?;
    space.get_mut(position..end)?.copy_from_slice(bytes);
    Some(())
}

/// Adds the checksum to a block with attributes, which depends on the position of the block.
pub(super) fn add_checksum(block: &mut [u8; BLOCK_SIZE_USIZE], seed: u32, position: u64) {
    let checksum = continue_crc32c(continue_crc32c(seed, &position.to_le_bytes()), block);
    // The field is always inside the block.
    let _ = write_at(block, 16, &checksum.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attribute(name: &str, value: &[u8]) -> ExtendedAttribute {
        ExtendedAttribute {
            name: name.into(),
            value: value.to_vec(),
        }
    }

    #[test]
    fn small_attributes_are_in_the_inode() {
        let capability = attribute("security.capability", &[1; 20]);
        let encoded = EncodedAttributes::new(vec![capability]).unwrap();
        let EncodedAttributes::Inode(bytes) = encoded else {
            panic!("{encoded:?}");
        };
        assert_eq!(bytes[..4], [0, 0, 2, 0xea]);
        assert_eq!(bytes[4..8], [10, 6, 72, 0]);
        assert_eq!(&bytes[20..30], b"capability");
        assert_eq!(bytes[76..], [1; 20]);
    }

    #[test]
    fn large_attributes_are_in_a_block() {
        let large = attribute("user.large", &[1; 100]);
        let encoded = EncodedAttributes::new(vec![large]).unwrap();
        assert!(matches!(encoded, EncodedAttributes::Block(_)));
        let larger = attribute("user.large", &[1; 4096]);
        assert_eq!(
            EncodedAttributes::new(vec![larger]),
            Err(AttributeError::Size)
        );
    }

    #[test]
    fn attributes_of_other_systems_are_ignored() {
        let foreign = attribute("com.apple.provenance", b"1");
        assert_eq!(
            EncodedAttributes::new(vec![foreign]),
            Ok(EncodedAttributes::None)
        );
        EncodedAttributes::new(vec![attribute("user.", b"1")]).unwrap_err();
    }

    #[test]
    fn an_access_list_is_converted() {
        let list = [
            2, 0, 0, 0, // version
            1, 0, 6, 0, 0xff, 0xff, 0xff, 0xff, // the owner
            2, 0, 4, 0, 0xe8, 3, 0, 0, // the user 1000
        ];
        let expected = [1, 0, 0, 0, 1, 0, 6, 0, 2, 0, 4, 0, 0xe8, 3, 0, 0];
        assert_eq!(access_list_to_disk(&list).as_deref(), Some(&expected[..]));
        assert_eq!(access_list_to_disk(&list[..15]), None);
        let mut unknown = list;
        unknown[4] = 3;
        assert_eq!(access_list_to_disk(&unknown), None);
        assert_eq!(access_list_to_disk(&expected), None);
    }
}
