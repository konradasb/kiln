//! Errors of disks.

use std::io;
use std::path::PathBuf;

use kiln_image::{ImageError, ImagePlace};
use kiln_image_formats::{ConversionError, FormatError};
use kiln_overlay::OverlayError;
use kiln_served_image::ServerError;
use kiln_units::ByteSize;
use thiserror::Error;

/// The reason why an operation on a disk failed.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum DiskError {
    /// The image, the overlay or a layer cannot be used.
    #[error(transparent)]
    Image(#[from] ImageError),
    /// The image does not have its format, or needs an unsupported feature.
    #[error(transparent)]
    Format(Box<FormatError>),
    /// The image cannot be converted.
    #[error(transparent)]
    Conversion(#[from] ConversionError),
    /// A file that the image may refer to cannot be opened.
    #[error("cannot use the referenced file {}: {source}", path.display())]
    ReferencedFile {
        /// The path of the file.
        path: PathBuf,
        /// The cause.
        source: Box<ImageError>,
    },
    /// The disk server does not provide the image.
    #[error(transparent)]
    Server(#[from] ServerError),
    /// The thread for the connection to a disk server cannot be created.
    #[error("cannot start the thread for the disk server: {0}")]
    ServerThread(#[source] io::Error),
    /// A guest writes to the file of the disk itself, so no other VM can use it.
    #[error("the guest writes to the disk itself, so no other VM can share it; use an overlay")]
    NotShareable,
    /// The device is not at rest.
    #[error("the disk still has requests in flight")]
    Busy,
    /// The files that another process sent for a new overlay are unsuitable.
    #[error(
        "a new overlay requires two descriptors of the same empty file, one for reading and \
         writing and one for reading only"
    )]
    NotANewOverlay,
    /// The passed descriptors are not those of an overlay.
    #[error(
        "an overlay requires two descriptors of the same regular file, one for reading and \
         writing and one for reading only"
    )]
    NotAPassedOverlay,
    /// The passed descriptor is not that of a layer.
    #[error("a layer requires a read-only descriptor of a regular file")]
    NotAPassedLayer,
    /// A forked VM has received a description of a disk that does not match its files.
    #[error("the description of the disk does not match its files")]
    MissingParts,
    /// The content of a layer would be copied, but a disk server provides it on demand.
    #[error("the layer comes from a disk server, so its file may be incomplete")]
    IncompleteLayer,
    /// A merged layer would replace no layer, or more layers than the disk has.
    #[error("a merged layer cannot replace {count} layers of a disk with {existing}")]
    MergedLayerCount {
        /// The number of layers of the disk.
        existing: usize,
        /// The number of layers in the request.
        count: usize,
    },
    /// The overlay contains data, but the content of the disk is in a snapshot.
    #[error("the overlay of a restored disk must be new or empty")]
    OverlayNotNew,
    /// A migration would replace an existing file with the overlay.
    #[error(
        "the overlay {} already exists, and a migration does not replace it. Select another path \
         for the overlay. Delete the file only if it remains from an interrupted migration, and no \
         VM uses it",
        .0.display()
    )]
    OverlayExists(PathBuf),
    /// A migration needs the path of the overlay to create the file.
    #[error("a migration can copy an overlay only to a path, and not to an open file")]
    NoPathForOverlay,
    /// A kept overlay above a temporary layer could not be opened again.
    #[error("a persistent overlay cannot be on top of a temporary one")]
    KeptOnTemporary,
    /// The process has too many open files.
    #[error("cannot create a pipe: {0}")]
    Pipe(#[source] io::Error),
    /// The process has too many open files.
    #[error("cannot create an event for the disk: {0}")]
    Event(#[source] io::Error),
    /// The size of a disk is not a multiple of the sector size.
    #[error("the size of a disk must be a multiple of 512 bytes, not {0}")]
    NotWholeSectors(ByteSize),
    /// The image is larger than the requested size of the disk.
    #[error("a disk of {wanted} is too small for the {place} of {actual}")]
    LargerImage {
        /// The type of the disk.
        place: ImagePlace,
        /// The size of the image.
        actual: ByteSize,
        /// The requested size.
        wanted: ByteSize,
    },
    /// The file or block device has another size, and Kiln does not change it.
    #[error("the {place} has a size of {actual}, not {wanted}")]
    OtherSize {
        /// The type of the disk.
        place: ImagePlace,
        /// The current size.
        actual: ByteSize,
        /// The requested size.
        wanted: ByteSize,
    },
    /// The host cannot extend the file.
    #[error("cannot extend the file: {0}")]
    Grow(#[source] io::Error),
    /// The overlay is not a regular file.
    #[error("an overlay must be a regular file")]
    OverlayNotAFile,
    /// A layer below the overlay cannot be used.
    #[error("cannot use the layer {}: {source}", path.display())]
    Layer {
        /// The path of the layer.
        path: PathBuf,
        /// The cause.
        source: Box<Self>,
    },
    /// A new file cannot be created.
    #[error("cannot create {}: {source}", path.display())]
    Create {
        /// The path of the file.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The overlay cannot be used.
    #[error(transparent)]
    Overlay(#[from] OverlayError),
    /// The kernel refused a ring, for example because of a lack of memory.
    #[error("cannot set up io_uring for the disk: {0}")]
    IoUring(#[source] io::Error),
}

impl From<FormatError> for DiskError {
    fn from(error: FormatError) -> Self {
        Self::Format(Box::new(error))
    }
}
