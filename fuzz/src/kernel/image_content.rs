//! The content of a boot image.
//!
//! Kiln loads an image in pieces of 2 MiB. A fuzzer would not create such large files from bytes of
//! its input, so an input only describes the large sections.

use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;

use arbitrary::Arbitrary;

/// The maximum size of all sections, which leaves room in guest memory for a second image.
const MAX_SECTIONS_SIZE: usize = 12 << 20;

/// The unit in which holes are created: the size of a page of the file system.
const PAGE: usize = 4096;

/// Arbitrary bytes, followed by large sections.
#[derive(Arbitrary, Debug)]
pub(super) struct ImageContent<'data> {
    /// The first bytes.
    pub(super) start: &'data [u8],
    /// The sections.
    pub(super) sections: Vec<Section>,
}

/// A large part of an image.
#[derive(Arbitrary, Clone, Copy, Debug)]
pub(super) struct Section {
    /// Whether the section contains only zeros.
    is_zero: bool,
    /// The size in units of 64 KiB, the unit in which Kiln skips zeros. The maximum is 4 MiB.
    size: u8,
}

impl ImageContent<'_> {
    /// Returns the bytes.
    pub(super) fn bytes(&self) -> Vec<u8> {
        let mut bytes = self.start.to_vec();
        let max_size = bytes.len() + MAX_SECTIONS_SIZE;
        for section in &self.sections {
            let size = (usize::from(section.size % 64) + 1) << 16;
            let end = max_size.min(bytes.len() + size);
            if section.is_zero {
                bytes.resize(end, 0);
            } else {
                // Each word is unique, so a piece at a wrong position is detected too.
                let first = u64::try_from(bytes.len()).unwrap() + 1;
                bytes.extend((first..).flat_map(u64::to_le_bytes).take(end - bytes.len()));
            }
        }
        bytes
    }
}

/// Creates a file with this content, and opens it for reading. The zero pages of a sparse file are
/// holes.
pub(super) fn write_file(path: &Path, content: &[u8], is_sparse: bool) -> File {
    let file = File::create(path).unwrap();
    if is_sparse {
        file.set_len(content.len().try_into().unwrap()).unwrap();
        for (position, page) in (0..).step_by(PAGE).zip(content.chunks(PAGE)) {
            if page.iter().any(|byte| *byte != 0) {
                file.write_all_at(page, position).unwrap();
            }
        }
    } else {
        file.write_all_at(content, 0).unwrap();
    }
    File::open(path).unwrap()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::MetadataExt;

    use kiln_test_files::TestDirectory;

    use super::*;

    #[test]
    fn a_sparse_file_has_the_same_content() {
        let section = |is_zero, size| Section { is_zero, size };
        let content = ImageContent {
            start: b"start",
            sections: vec![section(false, 0), section(true, 63), section(false, 40)],
        };
        let bytes = content.bytes();
        assert_eq!(bytes.len(), 5 + (106 << 16));
        assert!(bytes.starts_with(b"start\x06\0"));
        let directory = TestDirectory::new("fuzz");
        for is_sparse in [false, true] {
            let path = directory.join(is_sparse.to_string());
            let file = write_file(&path, &bytes, is_sparse);
            assert!(fs::read(&path).unwrap() == bytes);
            // `blocks` counts units of 512 bytes.
            let allocated = file.metadata().unwrap().blocks() * 512;
            assert_eq!(allocated < 4 << 20, is_sparse);
        }
    }

    #[test]
    fn the_size_is_limited() {
        let section = Section {
            is_zero: true,
            size: u8::MAX,
        };
        let content = ImageContent {
            start: b"a",
            sections: vec![section; 100],
        };
        assert_eq!(content.bytes().len(), 1 + MAX_SECTIONS_SIZE);
    }
}
