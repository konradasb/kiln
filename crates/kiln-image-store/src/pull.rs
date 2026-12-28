//! The download of an image from a registry.
//!
//! Two confined processes download an image. The first one finds the documents of the image. This
//! process then locks the image in the store and creates a file for each layer, and the second
//! process fills the files. Therefore two commands download an image only once, and the processes
//! with a connection to the network open no files. A third process without a network converts the
//! layers.
//!
//! The files of the layers stay in the store if the download is interrupted, and the next command
//! continues them.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::FileExt;
use std::slice;

use kiln_oci_image::{
    Architecture, BlobSource, Digest, FilePart, ImageReference, MAX_DOCUMENT_SIZE,
};
use kiln_registry::{ImageDocuments, LayerFile, Registry, RegistryError};
use kiln_units::ByteSize;
use rustix::fs::{MemfdFlags, fstatvfs, memfd_create};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::StoreError;
use crate::process::{Task, run_confined};
use crate::source::{Imported, write_confined};
use crate::store::{ImageStore, PartialLayer};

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

/// The layers of an image in files of the store.
struct Layers {
    /// The files.
    files: BTreeMap<Digest, PartialLayer>,
    /// The sizes in the manifest.
    sizes: BTreeMap<Digest, ByteSize>,
}

impl BlobSource for Layers {
    type Reader = FilePart;

    fn open(&self, digest: &Digest) -> io::Result<FilePart> {
        let layer = self.files.get(digest).zip(self.sizes.get(digest));
        let (layer, size) = layer.ok_or(io::ErrorKind::NotFound)?;
        Ok(FilePart::whole(layer.file.try_clone()?, *size))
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
            // The same layer can occur several times in an image.
            let sizes: BTreeMap<_, _> = image.layer_files().collect();
            let files = self.open_layers(sizes.keys().copied())?;
            let layers = Layers { files, sizes };
            let downloaded =
                self.download_layers(reference, registry, &documents, &layers, observe);
            let converted = downloaded.and_then(|()| {
                let is_wanted = || observe(PullStep::Conversion);
                write_confined(&image, image.open_layers(&layers)?, disk, &is_wanted)
            });
            let can_continue = converted.as_ref().is_err_and(is_interruption);
            // The first error is the important one.
            converted.and(self.close_layers(layers.files.into_values(), can_continue))
        })?;
        Ok(Imported {
            image: stored,
            names: names.to_vec(),
        })
    }

    /// Downloads the missing parts of the layers of an image.
    fn download_layers(
        &self,
        reference: &ImageReference,
        registry: &Registry,
        documents: &ImageDocuments,
        layers: &Layers,
        observe: &dyn Fn(PullStep) -> bool,
    ) -> Result<(), StoreError> {
        let sum = |sizes: &mut dyn Iterator<Item = ByteSize>| {
            let sizes = sizes.map(ByteSize::as_u64);
            ByteSize::from_bytes(sizes.fold(0, u64::saturating_add))
        };
        let total = sum(&mut layers.sizes.values().copied());
        // The size of a file is the progress of its download.
        let received = || sum(&mut layers.files.values().map(PartialLayer::size));
        if let Some(layer) = layers.files.values().next() {
            let missing = total.as_u64().saturating_sub(received().as_u64());
            let missing = ByteSize::from_bytes(missing);
            if check_free_space(&layer.file, missing).is_err() {
                self.remove_interrupted_downloads()?;
                check_free_space(&layer.file, missing)?;
            }
        }
        let files: Vec<_> = layers
            .files
            .iter()
            .zip(layers.sizes.values())
            .map(|((digest, layer), size)| LayerFile {
                digest: *digest,
                size: *size,
                file: &layer.file,
            })
            .collect();
        let is_wanted = || {
            let received = received();
            observe(PullStep::Download { received, total })
        };
        let work = || registry.download_layers(reference, documents, &files);
        let descriptors: Vec<_> = files.iter().map(|layer| layer.file.as_raw_fd()).collect();
        download::<()>(&descriptors, work, &is_wanted)
    }
}

/// Returns whether a later command can continue after an error. After any other error, the layers
/// could be wrong, or occupy the storage that the user needs.
fn is_interruption(error: &StoreError) -> bool {
    match error {
        StoreError::Cancelled | StoreError::Killed => true,
        StoreError::Registry(error) => matches!(
            error,
            RegistryError::AccessDenied { .. }
                | RegistryError::RateLimit { .. }
                | RegistryError::NotReachable { .. }
                | RegistryError::Response { .. }
        ),
        _ => false,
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
