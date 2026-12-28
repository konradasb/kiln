//! Tests of whole conversions. The disks are in memory, and every one is checked completely.

mod compression;
mod damage;
mod directories;
mod files;
mod format_version;
mod images;
mod layers;
mod model;
mod reference_tools;

use std::collections::BTreeMap;

use kiln_units::ByteSize;

use crate::verification::{ArchiveWriter, FoundFile, FoundKind, Header, MemoryImage};
use crate::{FileError, ImageError, LayerError};

/// The maximum size of the disks.
const MAX_SIZE: ByteSize = ByteSize::from_gib(1);

/// Returns a layer with files.
fn layer(files: &[(Header<'_>, &[u8])]) -> Vec<u8> {
    let mut writer = ArchiveWriter::default();
    for (header, content) in files {
        writer.add(header, content);
    }
    writer.finish()
}

/// Returns a file with a path, for an archive.
fn file<'content>(
    path: &'content str,
    content: &'content str,
) -> (Header<'content>, &'content [u8]) {
    let header = Header {
        path: path.as_bytes(),
        ..Header::default()
    };
    (header, content.as_bytes())
}

/// Returns a file without content, for an archive.
fn special<'content>(
    path: &'content str,
    kind: u8,
    target: &'content str,
) -> (Header<'content>, &'content [u8]) {
    let header = Header {
        path: path.as_bytes(),
        kind,
        target: target.as_bytes(),
        permissions: 0o755,
        ..Header::default()
    };
    (header, b"")
}

/// Returns a directory, for an archive.
fn directory(path: &str) -> (Header<'_>, &[u8]) {
    special(path, b'5', "")
}

/// Converts layers, and returns the files by their paths.
fn convert(layers: &[Vec<u8>]) -> Result<BTreeMap<String, FoundFile>, ImageError> {
    let contents = MemoryImage::new(layers).convert_and_check(MAX_SIZE)?;
    let files = contents.files.into_iter();
    Ok(files
        .map(|(path, file)| (String::from_utf8(path).unwrap(), file))
        .collect())
}

/// Returns the paths of all files except directories.
fn paths(files: &BTreeMap<String, FoundFile>) -> Vec<&str> {
    let files = files.iter();
    files
        .filter(|(_, file)| file.kind != FoundKind::Directory)
        .map(|(path, _)| path.as_str())
        .collect()
}

/// Returns the error for a file in the first layer.
fn file_error(layers: &[Vec<u8>]) -> FileError {
    match convert(layers) {
        Err(ImageError::Layer {
            source: LayerError::File { source, .. },
            ..
        }) => source,
        other => panic!("{other:?}"),
    }
}

/// Returns the content of a file.
fn content(file: &FoundFile) -> Vec<u8> {
    let FoundKind::File(blocks) = &file.kind else {
        panic!("{file:?}");
    };
    let mut content = vec![0; usize::try_from(file.size).unwrap()];
    for (number, block) in blocks {
        let start = usize::try_from(number * 4096).unwrap();
        let end = content.len().min(start + 4096);
        content[start..end].copy_from_slice(&block[..end - start]);
        assert!(block[end - start..].iter().all(|byte| *byte == 0));
    }
    content
}
