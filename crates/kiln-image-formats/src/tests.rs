//! Tests of the public interface, with images of the test writers and of `qemu-img`.

use std::fs::{self, File};
use std::os::unix::fs::FileExt;
use std::path::Path;

use kiln_test_files::unlinked_file;

use crate::{ConversionError, FormatError, ImageFormat, ImageMap, ReferencedFile, convert_to_raw};

mod block_model;
mod qcow2;
mod qcow2_model;
mod qemu_images;
mod vhd;
mod vhdx;
mod vmdk;
mod vmdk_model;

/// Reads the map of an image. `referenced` contains the names of the other files.
fn read_map(
    format: ImageFormat,
    image: &File,
    referenced: &[(&str, &File)],
) -> Result<ImageMap, FormatError> {
    let referenced: Vec<_> = referenced
        .iter()
        .map(|(name, file)| ReferencedFile {
            path: Path::new(name),
            file,
        })
        .collect();
    ImageMap::read(format, image, &referenced)
}

/// Returns the content of the disk in an image.
fn content_of(format: ImageFormat, image: &File, referenced: &[(&str, &File)]) -> Vec<u8> {
    let map = read_map(format, image, referenced).unwrap();
    converted(&map, image, referenced).unwrap()
}

/// Returns the content of a disk with this map.
fn converted(
    map: &ImageMap,
    image: &File,
    referenced: &[(&str, &File)],
) -> Result<Vec<u8>, ConversionError> {
    let others = referenced.iter().map(|(_, file)| *file);
    let files: Vec<&File> = [image].into_iter().chain(others).collect();
    let raw = unlinked_file(b"");
    convert_to_raw(map, &files, &raw, || true)?;
    let mut content = vec![0; usize::try_from(raw.metadata().unwrap().len()).unwrap()];
    raw.read_exact_at(&mut content, 0).unwrap();
    Ok(content)
}

/// Returns `size` bytes that differ for each seed. Half of them are compressible.
fn pattern(seed: u64, size: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let bytes = (0..size).map(|index| {
        if index % 1024 < 512 {
            return u8::try_from(seed % 251).unwrap();
        }
        state = state
            .wrapping_mul(0x5851_f42d_4c95_7f2d)
            .wrapping_add(0x1405_7b7e_f767_814f);
        u8::try_from(state >> 56).unwrap()
    });
    bytes.collect()
}
