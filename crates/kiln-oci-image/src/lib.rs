//! Reader of OCI images, and conversion of their layers to an ext4 filesystem.
//!
//! [`LayoutDirectory`] and [`ImageArchive`] find an [`Image`] in a directory or an archive.
//! [`Image::open_layers`] opens its layers, so that the conversion needs no access to paths.
//! [`write_disk`] merges its layers and writes them to a file, which a guest can use as its root
//! disk.
//!
//! [`ManifestDocument`] is for a client of a registry, which downloads the documents one by one.
//!
//! An image is untrusted. The crate never uses a path of an image on the host: the layers are
//! merged in memory, and their content is only written to the disk.
#![forbid(unsafe_code)]

mod architecture;
mod blob_source;
mod compression;
mod conversion;
mod digest;
mod documents;
mod error;
mod ext4;
mod file_tree;
mod image;
mod image_archive;
mod layer;
mod layout_directory;
mod limits;
mod manifest_document;
mod read_ahead;
mod reference;
mod tar;
#[cfg(any(test, feature = "verification"))]
pub mod verification;

pub use architecture::Architecture;
pub use blob_source::BlobSource;
pub use compression::{CompressionError, decompress};
pub use conversion::{FORMAT_VERSION, write_disk};
pub use digest::{Digest, IncrementalDigest, InvalidDigest};
pub use error::ImageError;
pub use ext4::{
    AttributeError, DeviceNumberError, DiskFile, DiskSettings, DiskSummary, VolumeError,
};
pub use file_tree::TreeError;
pub use image::{Image, ImageConfiguration, Selection};
pub use image_archive::{FilePart, ImageArchive};
pub use layer::{FileError, LayerError};
pub use layout_directory::LayoutDirectory;
pub use limits::MAX_DOCUMENT_SIZE;
pub use manifest_document::ManifestDocument;
pub use reference::{ImageReference, InvalidReference};
pub use tar::TarError;

#[cfg(test)]
mod tests;
