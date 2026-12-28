//! Disk images in formats other than raw, from untrusted files.

mod qcow2;
mod vhd;
mod vhdx;
mod vmdk;

use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;

use arbitrary::Arbitrary;
use kiln_image_formats::{ImageFormat, ImageMap, ImageOutline, Place, ReferencedFile, SECTOR_SIZE};

pub use qcow2::qcow2;
pub use vhd::vhd;
pub use vhdx::vhdx;
pub use vmdk::vmdk;

/// The maximum number of runs and blocks to check, because an image can contain millions.
const MAX_CHECKED: usize = 1000;

/// The name of the file that images refer to.
const REFERENCED: &str = "referenced";

/// Modifications of a file.
#[derive(Arbitrary, Debug)]
struct Changes<'data> {
    /// The new length, if it changes.
    size: Option<u32>,
    /// The new bytes, with their positions.
    written: Vec<(u32, &'data [u8])>,
}

impl Changes<'_> {
    /// Modifies the file. Its size stays below 16 MiB.
    fn apply(&self, file: &File) {
        const MAX_SIZE: u32 = 16 << 20;
        if let Some(size) = self.size {
            file.set_len((size % MAX_SIZE).into()).unwrap();
        }
        for (position, bytes) in &self.written {
            let position = position % MAX_SIZE;
            file.write_all_at(bytes, position.into()).unwrap();
        }
    }
}

/// Creates an empty file.
fn create(path: &Path) -> File {
    let mut options = File::options();
    let options = options.read(true).write(true).create_new(true);
    options.open(path).unwrap()
}

/// Reads an image, which can refer to the second file. In an accepted image, each sector of the
/// disk has one location, which is in one of the two files. All blocks can be decoded, or are
/// refused.
fn check(format: ImageFormat, files: [&File; 2], has_reference: bool) {
    let sizes = files.map(|file| file.metadata().unwrap().len());
    let path = Path::new(REFERENCED);
    let referenced = [ReferencedFile {
        path,
        file: files[1],
    }];
    let referenced = if has_reference { &referenced[..] } else { &[] };
    let outline = ImageOutline::read(format, files[0]);
    let Ok(map) = ImageMap::read(format, files[0], referenced) else {
        return;
    };
    let count = map.sector_count();
    assert_eq!(outline.unwrap().size.as_u64(), count * SECTOR_SIZE);
    let mut next = 0;
    for _ in 0..MAX_CHECKED {
        if next == count {
            break;
        }
        let run = map.run(next..count);
        assert!(run.end > next && run.end <= count);
        match run.place {
            Place::Zeros => {}
            Place::File { file, position } => {
                assert!(position + (run.end - next) * SECTOR_SIZE <= sizes[file]);
            }
            Place::Block(index) => {
                let block = map.block(index).unwrap();
                let end = block.offset_of(run.end - 1) + 512;
                assert!(end <= block.content_size());
                decode(&map, index, files);
            }
        }
        next = run.end;
    }
}

/// Decodes a block.
fn decode(map: &ImageMap, index: usize, files: [&File; 2]) {
    let block = map.block(index).unwrap();
    let mut stored = vec![0; block.stored_size()];
    let file = files[block.file()];
    file.read_exact_at(&mut stored, block.position()).unwrap();
    let mut content = vec![0; block.content_size()];
    // The compressed data can be invalid.
    let _ = block.decode(&stored, &mut content);
}
