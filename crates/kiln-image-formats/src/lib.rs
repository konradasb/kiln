//! Read-only access to qcow2, VHD, VHDX and VMDK disk images.
//!
//! [`ImageMap::read`] reads the metadata of an image once and returns the location of each sector of
//! its disk. Later reads need no metadata, so a guest reads the clusters of an image with the same
//! requests as a raw file.
//!
//! An image is untrusted, and so is each file that it consists of. An image can name further files,
//! but this crate never opens a file: the caller passes the files that the image may refer to.
#![forbid(unsafe_code)]

mod block;
mod block_cache;
mod conversion;
mod error;
mod format;
mod image_map;
mod map_builder;
mod qcow2;
mod references;
mod source_file;
mod vhd;
mod vhdx;
mod vmdk;
#[cfg(any(test, feature = "writer"))]
pub mod writer;

pub use block::{Block, BlockError};
pub use block_cache::BlockCache;
pub use conversion::{ConversionError, convert_to_raw};
pub use error::{FormatError, Unsupported};
pub use format::{ImageFormat, ImageOutline};
pub use image_map::{ImageMap, MAX_FILES, Place, Run, SECTOR_SIZE};
pub use references::ReferencedFile;

#[cfg(test)]
mod tests;
