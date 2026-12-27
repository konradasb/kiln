//! An image in memory.

use std::collections::HashMap;
use std::io::{self, Cursor};

use kiln_units::ByteSize;

use super::disk_check::check_disk;
use super::disk_contents::DiskContents;
use super::memory_disk::MemoryDisk;
use crate::{Architecture, BlobSource, Digest, DiskSettings, Image, ImageError, write_disk};

/// The parts of an image in memory.
#[derive(Clone, Debug, Default)]
pub struct MemoryImage {
    /// The parts by their digests.
    pub blobs: HashMap<Digest, Vec<u8>>,
    /// The manifest.
    pub manifest: Vec<u8>,
}

impl MemoryImage {
    /// Returns an image with layers, which can be compressed.
    #[must_use]
    pub fn new(layers: &[Vec<u8>]) -> Self {
        Self::for_architecture(Architecture::HOST.name(), layers)
    }

    /// Returns an image with layers for an architecture.
    pub(crate) fn for_architecture(architecture: &str, layers: &[Vec<u8>]) -> Self {
        let mut image = Self::default();
        let digests: Vec<_> = layers.iter().map(|layer| image.add(layer)).collect();
        // The digests without compression do not matter, only their number.
        let quoted: Vec<_> = digests
            .iter()
            .map(|digest| format!("\"{digest}\""))
            .collect();
        let configuration = format!(
            r#"{{"architecture":"{architecture}","os":"linux","rootfs":{{"diff_ids":[{}]}}}}"#,
            quoted.join(",")
        );
        let configuration = image.add(configuration.as_bytes());
        let layers: Vec<_> = digests
            .iter()
            .map(|digest| {
                let media_type = "application/vnd.oci.image.layer.v1.tar+gzip";
                let size = image.blobs[digest].len();
                format!(r#"{{"mediaType":"{media_type}","digest":"{digest}","size":{size}}}"#)
            })
            .collect();
        image.manifest = format!(
            r#"{{"schemaVersion":2,"config":{{"mediaType":"application/vnd.oci.image.config.v1+json",
                "digest":"{configuration}","size":1}},"layers":[{}]}}"#,
            layers.join(",")
        )
        .into_bytes();
        image
    }

    /// Adds a part, and returns its digest.
    pub fn add(&mut self, content: &[u8]) -> Digest {
        let digest = Digest::of(content);
        self.blobs.insert(digest, content.to_vec());
        digest
    }

    /// Converts the image to a disk with at most `max_size` and without additional free space.
    ///
    /// # Errors
    ///
    /// Fails if the image is invalid.
    pub fn convert(&self, max_size: ByteSize) -> Result<MemoryDisk, ImageError> {
        let image = Image::from_manifest(&self.manifest, self, Architecture::HOST)?;
        let disk = MemoryDisk::default();
        let settings = DiskSettings {
            free_space: ByteSize::from_bytes(0),
            max_size,
        };
        let summary = write_disk(&image, image.open_layers(self)?, &disk, settings)?;
        assert_eq!(summary.size.as_u64(), disk.size());
        Ok(disk)
    }

    /// Converts the image, and checks the disk. Returns its files.
    ///
    /// # Errors
    ///
    /// Fails if the image is invalid.
    ///
    /// # Panics
    ///
    /// Panics if the disk is not correct.
    pub fn convert_and_check(&self, max_size: ByteSize) -> Result<DiskContents, ImageError> {
        Ok(check_disk(&self.convert(max_size)?))
    }
}

impl BlobSource for MemoryImage {
    type Reader = Cursor<Vec<u8>>;

    fn open(&self, digest: &Digest) -> io::Result<Self::Reader> {
        let content = self.blobs.get(digest);
        Ok(Cursor::new(content.ok_or(io::ErrorKind::NotFound)?.clone()))
    }
}
