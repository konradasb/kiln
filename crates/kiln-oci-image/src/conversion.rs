//! The conversion of an image to a disk.
//!
//! Each layer passes through three threads: one reads the file and computes its digest, one
//! decompresses, and one unpacks the files and writes the disk. The layers are processed one after
//! the other, from the lowest to the highest.

use std::io::{self, Read};
use std::thread;

use kiln_units::ByteSize;

use crate::blob_source::check_digest;
use crate::compression::Decompressor;
use crate::digest::{Digest, DigestReader};
use crate::error::ImageError;
use crate::ext4::{DiskFile, DiskSettings, DiskSummary, Volume};
use crate::file_tree::FileTree;
use crate::image::{DigestScope, Image};
use crate::layer::{self, LayerError, LimitedReader};
use crate::read_ahead::ReadAhead;
use crate::tar::TarError;

/// The version of the disks. It changes whenever [`write_disk`] writes another disk for the same
/// image and the same settings.
pub const FORMAT_VERSION: u32 = 2;

/// Writes an ext4 filesystem with the files of an image to an empty file. `layers` are the layers
/// from [`Image::open_layers`].
///
/// The content of the file depends only on the image and the settings. It is not necessarily
/// durable after the function returns.
///
/// # Errors
///
/// Fails if a layer is invalid or does not have the right digest, or if the disk cannot be
/// written. The content of the file is then incomplete.
pub fn write_disk(
    image: &Image,
    layers: Vec<impl Read + Send>,
    disk: &impl DiskFile,
    settings: DiskSettings,
) -> Result<DiskSummary, ImageError> {
    let mut volume = Volume::new(disk, settings);
    let mut tree = FileTree::new();
    if layers.len() != image.layers().len() {
        return Err(ImageError::LayerCount {
            layers: image.layers().len(),
            digests: layers.len(),
        });
    }
    let numbers = (0..).zip(1_usize..);
    for ((index, number), (layer, file)) in numbers.zip(image.layers().iter().zip(layers)) {
        let (digest, result) = read_layer(file, layer.scope, settings.max_size, |archive| {
            layer::unpack(archive, index, &mut tree, &mut volume)
        });
        // Damaged content usually makes the archive invalid too, but the digest is the better
        // explanation.
        if let Some(digest) = digest {
            check_digest(&format!("layer {number}"), &layer.digest, &digest)?;
        }
        result.map_err(|source| ImageError::Layer {
            number,
            digest: layer.digest,
            source,
        })?;
    }
    Ok(volume.finish(&tree, image.digest())?)
}

/// Decompresses a layer and passes the archive to `unpack`. Returns the digest of the layer, which
/// is missing if the layer could not be read to its end, and the result of `unpack`.
fn read_layer(
    file: impl Read + Send,
    scope: DigestScope,
    limit: ByteSize,
    unpack: impl FnOnce(&mut dyn Read) -> Result<(), LayerError>,
) -> (Option<Digest>, Result<(), LayerError>) {
    thread::scope(|scope_of_threads| {
        let file = DigestReader::new(file, scope == DigestScope::File);
        let start = |file| -> io::Result<_> {
            let file = ReadAhead::start(scope_of_threads, "layer-digest", file)?;
            let archive =
                DigestReader::new(Decompressor::new(file)?, scope == DigestScope::Archive);
            let archive = LimitedReader::new(archive, limit);
            ReadAhead::start(scope_of_threads, "decompression", archive)
        };
        let mut archive = match start(file) {
            Ok(archive) => archive,
            Err(error) => return (None, Err(TarError::Read(error).into())),
        };
        let mut result = unpack(&mut archive);
        // The digest and the checksum of the compression also cover the padding after the archive.
        let archive = if result.is_ok() {
            let (archive, rest) = archive.finish();
            result = rest.map_err(|error| TarError::Read(error).into());
            archive
        } else {
            archive.stop()
        };
        let (decompressor, archive_digest) = archive.into_source().finish();
        let (file, rest) = decompressor.into_source().finish();
        let (_, file_digest) = file.finish();
        let result = result.and(rest.map_err(|error| TarError::Read(error).into()));
        (file_digest.or(archive_digest), result)
    })
}
