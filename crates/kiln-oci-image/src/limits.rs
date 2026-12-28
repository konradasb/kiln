//! Limits for untrusted images.
//!
//! An image is chosen by its author, and so is each number in it. These limits keep the memory and
//! the time of a conversion proportional to what an ordinary image needs. The largest public images
//! have about 100 layers and one million files.
//!
//! The documents and the table of contents of an archive are read in the process of the caller,
//! which is not confined. The layers are read in a confined process. The limits for documents and
//! archives must therefore bound the work by themselves.

use kiln_units::ByteSize;

/// The maximum number of layers of an image.
pub(crate) const MAX_LAYERS: usize = 500;

/// The maximum size of an index, a manifest or a configuration, in bytes. Registries accept 4 MiB.
pub const MAX_DOCUMENT_SIZE: u64 = 4 << 20;

/// The maximum number of files in an archive that contains an image. An image needs a few for each
/// layer.
pub(crate) const MAX_ARCHIVE_FILES: usize = 100_000;

/// The maximum total length of the paths and the targets of links in an archive that contains an
/// image. [`MAX_ARCHIVE_FILES`] paths with a digest need about 10 MB.
pub(crate) const MAX_ARCHIVE_PATHS: ByteSize = ByteSize::from_mib(32);

/// The maximum number of images in an archive of `docker save`. A manifest with the size
/// [`MAX_DOCUMENT_SIZE`] could otherwise describe more than 100,000 images.
pub(crate) const MAX_ARCHIVE_IMAGES: usize = 1000;

/// The maximum memory for the names and properties of files, in bytes. It is counted over all
/// layers, including the files that a later layer removes.
pub(crate) const MAX_TREE_MEMORY: usize = 1 << 30;

/// The maximum number of files in a directory with an index. The conversion sorts them in memory,
/// for which it needs up to 128 MiB. A larger directory has no index.
pub(crate) const MAX_INDEXED_FILES: usize = 1 << 22;

/// The maximum size of an extended header in a tar archive, in bytes. Go has the same limit.
pub(crate) const MAX_EXTENDED_HEADER_SIZE: u64 = 1 << 20;

/// The maximum number of data segments in a sparse file.
pub(crate) const MAX_SPARSE_SEGMENTS: usize = 1 << 20;

/// The maximum length of a path, in bytes. Linux has the same limit.
pub(crate) const MAX_PATH_LENGTH: usize = 4095;

/// The maximum length of a file name, in bytes. ext4 has the same limit.
pub(crate) const MAX_NAME_LENGTH: usize = 255;

/// The maximum number of symbolic links in the resolution of a path. Linux has the same limit.
pub(crate) const MAX_LINKS_IN_PATH: usize = 40;

/// The maximum total length of the symbolic links that the paths of all files follow, in bytes.
/// Without it, an image of a few megabytes could keep the conversion busy for hours. An image with
/// one million files below a link such as `lib` needs about 10 MB.
pub(crate) const MAX_FOLLOWED_BYTES: usize = 1 << 28;

/// The maximum window of a zstd frame, in bytes. The program `zstd` has the same limit by default.
pub(crate) const MAX_ZSTD_WINDOW: u64 = 128 << 20;
