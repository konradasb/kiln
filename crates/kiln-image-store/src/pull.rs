//! The download of an image from a registry.
//!
//! Two confined processes download an image. The first one finds the documents of the image. This
//! process then locks the image in the store and creates a file for each layer, and the second
//! process fills the files. Therefore two commands download an image only once, and the processes
//! with a connection to the network open no files. A third process without a network converts the
//! layers.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::FileExt;
use std::slice;

use kiln_oci_image::{
    Architecture, BlobSource, Digest, FilePart, Image, ImageReference, MAX_DOCUMENT_SIZE,
};
use kiln_registry::{ImageDocuments, LayerFile, Registry, RegistryError};
use kiln_units::ByteSize;
use rustix::fs::{MemfdFlags, fstatvfs, memfd_create};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::StoreError;
use crate::process::{Task, run_confined};
use crate::source::{Imported, write_confined};
use crate::store::ImageStore;

/// The maximum size of the result of a download process, in bytes. It contains two documents as
/// JSON texts, in which a character can need up to six bytes, and a token.
const MAX_RESULT_SIZE: u64 = 13 * MAX_DOCUMENT_SIZE;

/// The current work of [`ImageStore::pull`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PullStep {
    /// The registry is asked for the image.
    Search,
    /// The layers are being downloaded.
    Download {
        /// The number of downloaded bytes.
        received: ByteSize,
        /// The number of bytes of all layers.
        total: ByteSize,
    },
    /// The layers are being converted to a disk.
    Conversion,
}

/// The layers of an image in temporary files.
struct Layers(BTreeMap<Digest, (File, ByteSize)>);

impl BlobSource for Layers {
    type Reader = FilePart;

    fn open(&self, digest: &Digest) -> io::Result<FilePart> {
        let (file, size) = self.0.get(digest).ok_or(io::ErrorKind::NotFound)?;
        Ok(FilePart::whole(file.try_clone()?, *size))
    }
}

impl ImageStore {
    /// Downloads an image and adds it to the store with the name `reference`, unless the store
    /// already contains the newest one. `observe` is called regularly with the current step. If it
    /// returns false, the operation is cancelled.
    ///
    /// This process must not have other threads.
    ///
    /// # Errors
    ///
    /// Fails if the registry does not provide the image, if the image is invalid, or if the store
    /// cannot be written.
    pub fn pull(
        &self,
        reference: &ImageReference,
        registry: &Registry,
        observe: &dyn Fn(PullStep) -> bool,
    ) -> Result<Imported, StoreError> {
        let names = slice::from_ref(reference);
        // A name with a digest always means the same image.
        if reference.digest().is_some()
            && let Ok(image) = self.find(&reference.to_string())
        {
            return Ok(Imported {
                image,
                names: names.to_vec(),
            });
        }
        let architecture = Architecture::HOST;
        let is_wanted = || observe(PullStep::Search);
        let find = || registry.find_image(reference, architecture);
        let documents: ImageDocuments = download(&[], find, &is_wanted)?;
        let image = documents.image(architecture)?;
        let stored = self.add(&image, names, &is_wanted, |disk| {
            let layers = self.download_layers(reference, registry, &documents, &image, observe)?;
            let is_wanted = || observe(PullStep::Conversion);
            write_confined(&image, image.open_layers(&layers)?, disk, &is_wanted)
        })?;
        Ok(Imported {
            image: stored,
            names: names.to_vec(),
        })
    }

    /// Downloads the layers of an image to temporary files.
    fn download_layers(
        &self,
        reference: &ImageReference,
        registry: &Registry,
        documents: &ImageDocuments,
        image: &Image,
        observe: &dyn Fn(PullStep) -> bool,
    ) -> Result<Layers, StoreError> {
        let mut layers = BTreeMap::new();
        // The same layer can occur several times in an image.
        for (digest, size) in image.layer_files() {
            if let Entry::Vacant(entry) = layers.entry(digest) {
                entry.insert((self.temporary_file()?, size));
            }
        }
        let files: Vec<_> = layers
            .iter()
            .map(|(digest, (file, size))| LayerFile {
                digest: *digest,
                size: *size,
                file,
            })
            .collect();
        let sum = |sizes: &mut dyn Iterator<Item = u64>| {
            ByteSize::from_bytes(sizes.fold(0, u64::saturating_add))
        };
        let total = sum(&mut files.iter().map(|layer| layer.size.as_u64()));
        if let Some(layer) = files.first() {
            check_free_space(layer.file, total)?;
        }
        let is_wanted = || {
            // The size of a file is the progress of its download.
            let sizes = files.iter().map(|layer| layer.file.metadata());
            let received = sum(&mut sizes.map(|file| file.map_or(0, |file| file.len())));
            observe(PullStep::Download { received, total })
        };
        let work = || registry.download_layers(reference, documents, &files);
        let descriptors: Vec<_> = files.iter().map(|layer| layer.file.as_raw_fd()).collect();
        download::<()>(&descriptors, work, &is_wanted)?;
        Ok(Layers(layers))
    }
}

/// Fails if the disk of a file has less free space than a download needs. The registry chooses the
/// size, so the disk would otherwise become full before the command fails.
fn check_free_space(file: &File, needed: ByteSize) -> Result<(), StoreError> {
    let space = fstatvfs(file).map_err(|error| StoreError::Process(error.into()))?;
    let free = ByteSize::from_bytes(space.f_bavail.saturating_mul(space.f_frsize));
    if needed <= free {
        return Ok(());
    }
    Err(StoreError::NotWritten(format!(
        "the layers have {} bytes, but only {} bytes are free",
        needed.as_u64(),
        free.as_u64()
    )))
}

/// Runs the work of a client in a confined process, which can use the open files `kept`. Returns
/// its result.
fn download<T: Serialize + DeserializeOwned>(
    kept: &[RawFd],
    work: impl FnOnce() -> Result<T, RegistryError>,
    is_wanted: &dyn Fn() -> bool,
) -> Result<T, StoreError> {
    // The result can contain a token, so it must not reach a disk.
    let output = memfd_create("kiln-download", MemfdFlags::CLOEXEC);
    let output = File::from(output.map_err(|error| StoreError::Process(error.into()))?);
    let mut kept = kept.to_vec();
    kept.push(output.as_raw_fd());
    let write_result = || {
        let result = serde_json::to_vec(&work()).map_err(io::Error::from);
        let written = result.and_then(|result| output.write_all_at(&result, 0));
        written.map_err(StoreError::Process)
    };
    run_confined(Task::Download, &kept, write_result, is_wanted)?;
    // The process was exposed to the network, so its result has a limit too.
    let mut content = Vec::new();
    let read = (&output).take(MAX_RESULT_SIZE).read_to_end(&mut content);
    read.map_err(StoreError::Process)?;
    let result: Result<T, RegistryError> =
        serde_json::from_slice(&content).map_err(|error| StoreError::Process(error.into()))?;
    Ok(result?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_download_needs_free_space() {
        let file = File::open(".").unwrap();
        check_free_space(&file, ByteSize::ZERO).unwrap();
        let error = check_free_space(&file, ByteSize::from_bytes(u64::MAX)).unwrap_err();
        assert!(matches!(error, StoreError::NotWritten(_)), "{error:?}");
    }
}
