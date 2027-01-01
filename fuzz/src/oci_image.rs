//! Container images from untrusted registries and archives.

mod archive;

use std::fs::File;

use arbitrary::Arbitrary;
use kiln_oci_image::verification::{
    ArchiveWriter, Header, MemoryDisk, MemoryImage, check_disk, correct_checksum,
};
use kiln_oci_image::{DiskSettings, ImageArchive, ImageError, write_disk};
use kiln_units::ByteSize;
use rustix::fs::{MemfdFlags, memfd_create};
use rustix::io::write;

use archive::Archive;

/// The names in paths. There are few, so that the files of the layers often meet.
const NAMES: [&str; 8] = ["a", "b", "c", "..", ".wh.a", ".wh.b", ".wh..wh..opq", "."];

/// The maximum size of a disk.
const MAX_DISK_SIZE: ByteSize = ByteSize::from_mib(256);

/// An image.
#[derive(Arbitrary, Debug)]
struct Input<'data> {
    /// The layers.
    layers: Vec<Layer<'data>>,
    /// The archive with the image, or nothing for an image without an archive.
    archive: Option<Archive<'data>>,
}

/// The file with a layer.
#[derive(Arbitrary, Debug)]
enum Layer<'data> {
    /// An archive with modifications.
    Files(Vec<Member<'data>>, Vec<Change<'data>>),
    /// Arbitrary bytes, which can look like compressed data.
    Bytes(&'data [u8]),
}

/// A file in a layer.
#[derive(Arbitrary, Debug)]
struct Member<'data> {
    /// The type in the archive. The most important types have the numbers 0 to 7.
    kind: u8,
    /// The path, with three bits for each name.
    path: (u8, [u8; 2]),
    /// The path of the target of a link.
    target: (u8, [u8; 2]),
    /// The permissions.
    permissions: u16,
    /// The owner.
    user: u32,
    /// The time of the last modification.
    modified: (i32, u16),
    /// The value of an extended attribute.
    attribute: Option<(u8, &'data [u8])>,
    /// The number of repetitions of the content.
    repetitions: u8,
    /// The content.
    content: &'data [u8],
    /// The gaps between the parts of a sparse file.
    gaps: Option<Vec<u32>>,
}

/// The positions of the fields of a header: the name, the mode, the user, the group, the size, the
/// time of the last modification, the type, the target, the magic number, the device, the prefix of
/// the name, and the map and the size of a sparse file of GNU tar.
const FIELDS: [usize; 13] = [
    0, 100, 108, 116, 124, 136, 156, 157, 257, 329, 345, 386, 483,
];

/// A modification of an archive.
#[derive(Arbitrary, Debug)]
enum Change<'data> {
    /// Overwrites any bytes.
    Bytes {
        /// The position.
        position: u32,
        /// The new bytes.
        bytes: &'data [u8],
    },
    /// Overwrites a field of a header. The checksum of the header stays correct, because a fuzzer
    /// almost never finds the new one.
    Field {
        /// The index of the header.
        header: u16,
        /// The index of the field in [`FIELDS`].
        field: u8,
        /// The new bytes.
        bytes: &'data [u8],
    },
}

/// Returns a path of up to four names.
fn path((count, choices): (u8, [u8; 2])) -> String {
    let choices = u16::from_le_bytes(choices);
    let names = (0..=count % 4).map(|index| NAMES[usize::from(choices >> (3 * index) & 7)]);
    names.collect::<Vec<_>>().join("/")
}

/// Overwrites parts of an archive.
fn modify(archive: &mut [u8], changes: &[Change<'_>]) {
    let overwrite = |old: &mut [u8], new: &[u8]| {
        for (byte, new) in old.iter_mut().zip(new) {
            *byte = *new;
        }
    };
    for change in changes {
        match change {
            Change::Bytes { position, bytes } => {
                let position = usize::try_from(*position).unwrap() % archive.len();
                overwrite(&mut archive[position..], bytes);
            }
            Change::Field {
                header,
                field,
                bytes,
            } => {
                let (blocks, _) = archive.as_chunks_mut();
                let mut headers = blocks.iter_mut().filter(|block| is_header(block));
                if let Some(header) = headers.nth((*header).into()) {
                    let position = FIELDS[usize::from(*field) % FIELDS.len()];
                    overwrite(&mut header[position..], bytes);
                    correct_checksum(header);
                }
            }
        }
    }
}

/// Returns whether a block of an archive is a header with a correct checksum.
fn is_header(block: &[u8; 512]) -> bool {
    let mut corrected = *block;
    correct_checksum(&mut corrected);
    corrected == *block
}

impl Member<'_> {
    /// Adds the file to an archive.
    fn write(&self, writer: &mut ArchiveWriter) {
        let path = path(self.path);
        let target = self::path(self.target);
        let names = [
            "user.a",
            "security.capability",
            "system.posix_acl_access",
            "other",
        ];
        let attribute = self
            .attribute
            .map(|(name, value)| (names[usize::from(name % 4)], value));
        let header = Header {
            path: path.as_bytes(),
            kind: b'0' + self.kind % 8,
            target: target.as_bytes(),
            permissions: self.permissions & 0o7777,
            user: self.user,
            group: self.user.rotate_left(16),
            modified: (self.modified.0.into(), self.modified.1.into()),
            // Larger major numbers are refused.
            device: (self.user & 0x1fff, self.modified.1.into()),
            attributes: attribute.as_slice(),
        };
        if let Some(gaps) = &self.gaps {
            let mut segments = Vec::new();
            let mut end = 0;
            for gap in gaps {
                let start = end + u64::from(*gap);
                segments.push((start, self.content));
                end = start + u64::try_from(self.content.len()).unwrap();
            }
            writer.add_sparse(&header, end, &segments);
        } else {
            writer.add(&header, &self.content.repeat(self.repetitions.into()));
        }
    }
}

impl Layer<'_> {
    /// Returns the file with the layer.
    fn file(&self) -> Vec<u8> {
        match self {
            Self::Bytes(bytes) => bytes.to_vec(),
            Self::Files(members, changes) => {
                let mut writer = ArchiveWriter::default();
                for member in members {
                    member.write(&mut writer);
                }
                let mut archive = writer.finish();
                modify(&mut archive, changes);
                archive
            }
        }
    }
}

/// Reads an archive from memory.
fn open(archive: &[u8]) -> Result<ImageArchive, ImageError> {
    let file = memfd_create("archive", MemfdFlags::CLOEXEC).unwrap();
    assert_eq!(write(&file, archive).unwrap(), archive.len());
    ImageArchive::read(File::from(file))
}

/// Converts an image to a disk. The disk of an accepted image is a correct filesystem.
pub fn oci_image(data: &[u8]) {
    let Some(input) = super::input::<Input<'_>>(data) else {
        return;
    };
    let layers: Vec<_> = input.layers.iter().map(Layer::file).collect();
    let Some(archive) = input.archive else {
        let _ = MemoryImage::new(&layers).convert_and_check(MAX_DISK_SIZE);
        return;
    };
    let selection = archive.selection();
    let mut bytes = archive.bytes(&layers);
    modify(&mut bytes, &archive.changes);
    let Ok(archive) = open(&bytes) else {
        return;
    };
    let Ok(image) = archive.image(&selection) else {
        return;
    };
    let disk = MemoryDisk::default();
    let settings = DiskSettings {
        free_space: ByteSize::from_bytes(0),
        max_size: MAX_DISK_SIZE,
    };
    let layers = image.open_layers(&archive);
    if layers.is_ok_and(|layers| write_disk(&image, layers, &disk, settings).is_ok()) {
        let _ = check_disk(&disk);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Detects a target whose modified headers are all refused.
    #[test]
    fn a_modified_header_describes_a_sparse_file_of_gnu_tar() {
        let mut writer = ArchiveWriter::default();
        writer.add(&Header::default(), &[7; 512]);
        let mut archive = writer.finish();
        let change = |field, bytes| Change::Field {
            header: 0,
            field,
            bytes,
        };
        let changes = [
            change(0, &b"sparse"[..]),
            change(6, b"S"),
            // The offset and the length of the only segment.
            change(11, b"00000010000\x0000000001000\0"),
            change(12, b"00000020000\0"),
        ];
        modify(&mut archive, &changes);
        let image = MemoryImage::new(&[archive]);
        let disk = image.convert_and_check(MAX_DISK_SIZE).unwrap();
        assert_eq!(disk.files[&b"sparse"[..]].size, 0o20000);
    }
}
