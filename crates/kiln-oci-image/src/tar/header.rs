//! The header of a file in an archive: a block with fields at fixed positions.

use zerocopy::{FromBytes, Immutable, KnownLayout, Unaligned};

use super::{BLOCK_SIZE, Block, TarError};

/// Type: a file, in the original format of Unix 7.
pub(super) const OLD_FILE: u8 = 0;

/// Type: a file.
pub(super) const FILE: u8 = b'0';

/// Type: a hard link.
pub(super) const HARD_LINK: u8 = b'1';

/// Type: a symbolic link.
pub(super) const SYMBOLIC_LINK: u8 = b'2';

/// Type: a character device.
pub(super) const CHARACTER_DEVICE: u8 = b'3';

/// Type: a block device.
pub(super) const BLOCK_DEVICE: u8 = b'4';

/// Type: a directory.
pub(super) const DIRECTORY: u8 = b'5';

/// Type: a named pipe.
pub(super) const PIPE: u8 = b'6';

/// Type: a file with contiguous blocks, which is a file for every other system.
const CONTIGUOUS_FILE: u8 = b'7';

/// Type: a sparse file in the format of GNU tar.
pub(super) const GNU_SPARSE: u8 = b'S';

/// The magic number of a header in the POSIX formats. The version `00` follows, but some programs
/// write another one, which has no effect in the Go library and GNU tar either.
const POSIX_MAGIC: &[u8] = b"ustar\0";

/// The end of a header from the program `star`, whose `prefix` is shorter.
const STAR_MAGIC: &[u8; 4] = b"tar\0";

/// The length of the field `prefix` in a header from the program `star`.
const STAR_PREFIX_LENGTH: usize = 131;

/// The fields of a header.
#[derive(Clone, Debug, FromBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
struct Fields {
    /// The end of the path, or the whole path.
    name: [u8; 100],
    /// The permissions.
    mode: [u8; 8],
    /// The ID of the user.
    user: [u8; 8],
    /// The ID of the group.
    group: [u8; 8],
    /// The size of the content.
    size: [u8; 12],
    /// The time of the last modification.
    modified: [u8; 12],
    /// The sum of all bytes in the header.
    checksum: [u8; 8],
    /// The type of the file.
    kind: u8,
    /// The target of a link.
    target: [u8; 100],
    /// The magic number and the version.
    magic: [u8; 8],
    /// The names of the user and the group, which only the host of the archive knows.
    names: [u8; 64],
    /// The major number of a device.
    major: [u8; 8],
    /// The minor number of a device.
    minor: [u8; 8],
    /// The start of the path in the POSIX formats. GNU tar has other fields here.
    prefix: [u8; 155],
    /// Unused bytes.
    padding: [u8; 12],
}

/// The part of a header from GNU tar that describes a sparse file.
const GNU_SPARSE_PART: std::ops::Range<usize> = 386..483;

/// The position of the size of a sparse file in a header from GNU tar.
const GNU_REAL_SIZE: std::ops::Range<usize> = 483..495;

/// The meaning of a header.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum HeaderKind {
    /// The header describes a file of this type.
    Entry(u8),
    /// The content consists of records for the next file.
    PaxRecords,
    /// The content consists of records for all further files.
    PaxGlobalRecords,
    /// The content is the path of the next file.
    LongPath,
    /// The content is the link target of the next file.
    LongTarget,
    /// The header contains only the name of the archive.
    VolumeLabel,
}

/// A header with a valid checksum.
pub(super) struct Header {
    /// The whole header.
    block: Block,
    /// The fields.
    fields: Fields,
}

impl Header {
    /// Checks the checksum of a header.
    pub(super) fn new(block: &Block) -> Result<Self, TarError> {
        const { assert!(size_of::<Fields>() == BLOCK_SIZE) };
        let fields = Fields::read_from_bytes(block).map_err(|_| TarError::Checksum)?;
        let expected = number(&fields.checksum, "checksum").map_err(|_| TarError::Checksum)?;
        // The checksum itself counts as spaces. Some old programs treat bytes as signed.
        let spaces = 8 * i64::from(b' ');
        let sum = |value: fn(u8) -> i64| -> i64 {
            let all: i64 = block.iter().copied().map(value).sum();
            let checksum: i64 = fields.checksum.iter().copied().map(value).sum();
            all - checksum + spaces
        };
        let unsigned = sum(i64::from);
        let signed = sum(|byte| i64::from(byte.cast_signed()));
        if ![unsigned, signed]
            .map(i64::cast_unsigned)
            .contains(&expected)
        {
            return Err(TarError::Checksum);
        }
        Ok(Self {
            block: *block,
            fields,
        })
    }

    /// Returns the meaning of the header.
    pub(super) fn kind(&self) -> HeaderKind {
        match self.fields.kind {
            b'x' => HeaderKind::PaxRecords,
            b'g' => HeaderKind::PaxGlobalRecords,
            b'L' => HeaderKind::LongPath,
            b'K' => HeaderKind::LongTarget,
            b'V' => HeaderKind::VolumeLabel,
            CONTIGUOUS_FILE => HeaderKind::Entry(FILE),
            kind => HeaderKind::Entry(kind),
        }
    }

    /// Returns the path of the file.
    pub(super) fn path(&self) -> Vec<u8> {
        let name = text(&self.fields.name);
        if !self.fields.magic.starts_with(POSIX_MAGIC) {
            return name.to_vec();
        }
        let is_star = self.block.ends_with(STAR_MAGIC);
        let length = if is_star { STAR_PREFIX_LENGTH } else { 155 };
        match text(self.fields.prefix.get(..length).unwrap_or_default()) {
            [] => name.to_vec(),
            prefix => [prefix, name].join(&b'/'),
        }
    }

    /// Returns the target of a link.
    pub(super) fn target(&self) -> Vec<u8> {
        text(&self.fields.target).to_vec()
    }

    /// Returns the permissions, with the bits for the user ID, the group ID and the sticky bit.
    pub(super) fn permissions(&self) -> Result<u16, TarError> {
        // Some programs also store the type of the file.
        let mode = number(&self.fields.mode, "mode")? & 0o7777;
        u16::try_from(mode).map_err(|_| TarError::Number("mode"))
    }

    /// Returns the ID of the user.
    pub(super) fn user(&self) -> Result<u32, TarError> {
        id(&self.fields.user, "uid")
    }

    /// Returns the ID of the group.
    pub(super) fn group(&self) -> Result<u32, TarError> {
        id(&self.fields.group, "gid")
    }

    /// Returns the size of the content in the archive.
    pub(super) fn size(&self) -> Result<u64, TarError> {
        number(&self.fields.size, "size")
    }

    /// Returns the size of a sparse file in the format of GNU tar.
    pub(super) fn real_size(&self) -> Result<u64, TarError> {
        let field = self.block.get(GNU_REAL_SIZE).unwrap_or_default();
        number(field, "realsize")
    }

    /// Returns the part with the map of a sparse file in the format of GNU tar.
    pub(super) fn sparse_part(&self) -> &[u8] {
        self.block.get(GNU_SPARSE_PART).unwrap_or_default()
    }

    /// Returns the time of the last modification, in seconds since 1970.
    pub(super) fn modified(&self) -> Result<i64, TarError> {
        signed_number(&self.fields.modified, "mtime")
    }

    /// Returns the major and the minor number of a device.
    pub(super) fn device(&self) -> Result<(u32, u32), TarError> {
        let major = id(&self.fields.major, "devmajor")?;
        Ok((major, id(&self.fields.minor, "devminor")?))
    }
}

/// Returns the type of an entry in the original format, which marks a directory only by its path.
pub(super) fn type_of_old_file(path: &[u8]) -> u8 {
    if path.ends_with(b"/") {
        DIRECTORY
    } else {
        FILE
    }
}

/// Returns whether files of this type have content.
pub(super) fn has_content(kind: u8) -> bool {
    !matches!(
        kind,
        HARD_LINK | SYMBOLIC_LINK | CHARACTER_DEVICE | BLOCK_DEVICE | DIRECTORY | PIPE
    )
}

/// Returns the bytes before the first zero.
fn text(field: &[u8]) -> &[u8] {
    field.split(|byte| *byte == 0).next().unwrap_or_default()
}

/// Reads a number of 32 bits.
fn id(field: &[u8], name: &'static str) -> Result<u32, TarError> {
    u32::try_from(number(field, name)?).map_err(|_| TarError::Number(name))
}

/// Reads a number that is not negative.
pub(super) fn number(field: &[u8], name: &'static str) -> Result<u64, TarError> {
    u64::try_from(signed_number(field, name)?).map_err(|_| TarError::Number(name))
}

/// Reads a number. It consists of octal digits, or is a binary number if the first bit is set.
fn signed_number(field: &[u8], name: &'static str) -> Result<i64, TarError> {
    let invalid = TarError::Number(name);
    if let Some((first, rest)) = field.split_first().filter(|(first, _)| **first >= 0x80) {
        // The second bit is the sign.
        let start = i64::from(first & 0x3f) - if first & 0x40 == 0 { 0 } else { 0x40 };
        return rest
            .iter()
            .try_fold(start, |number, byte| {
                number.checked_mul(256)?.checked_add(i64::from(*byte))
            })
            .ok_or(invalid);
    }
    let digits = field.trim_ascii_start();
    let end = digits.iter().position(|byte| matches!(byte, 0 | b' '));
    let digits = end.and_then(|end| digits.get(..end)).unwrap_or(digits);
    let number = digits.iter().try_fold(0_i64, |number, digit| match digit {
        b'0'..=b'7' => number.checked_mul(8)?.checked_add(i64::from(digit - b'0')),
        _ => None,
    });
    number.ok_or(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_is_octal_or_binary() {
        for (field, expected) in [
            (&b"0000644\0"[..], 0o644),
            (b"   644 \0", 0o644),
            (b"77777777", 0o77_777_777),
            (b"\0\0\0\0\0\0\0\0", 0),
            (b"\x80\0\0\0\0\0\x01\0", 256),
            (b"\xff\xff\xff\xff\xff\xff\xff\xff", -1),
            (b"\xff\xff\xff\xff\xff\xff\xff\0", -256),
        ] {
            assert_eq!(signed_number(field, "size").unwrap(), expected, "{field:?}");
        }
    }

    #[test]
    fn an_invalid_number_is_refused() {
        for field in [&b"0000648\0"[..], b"-1", b"\x90\0\0\0\0\0\0\0\0\0\0\0"] {
            signed_number(field, "size").unwrap_err();
        }
        number(b"\xff\xff\xff\xff\xff\xff\xff\xff", "size").unwrap_err();
    }
}
