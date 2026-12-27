//! Errors of images.

use std::fmt::{self, Display, Formatter};
use std::io;

use thiserror::Error;

use crate::ImageFormat;
use crate::image_map::MAX_FILES;

/// The reason why an image cannot be used.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum FormatError {
    /// The file does not have the format that the user specified.
    #[error("the file is not a {expected} image{}", SeemsToBe(*found))]
    OtherFormat {
        /// The format that the user specified.
        expected: ImageFormat,
        /// The format that the first bytes of the file suggest.
        found: Option<ImageFormat>,
    },
    /// The host cannot read the file.
    #[error("cannot read the {part} at byte {position}: {source}")]
    Read {
        /// The part of the image.
        part: &'static str,
        /// The position in the file.
        position: u64,
        /// The cause.
        source: io::Error,
    },
    /// A part of the image is beyond the end of its file.
    #[error(
        "the {part} at byte {position} is beyond the end of the file, which has {file_size} bytes; \
         the file may be truncated"
    )]
    BeyondEnd {
        /// The part of the image.
        part: &'static str,
        /// The position in the file.
        position: u64,
        /// The size of the file.
        file_size: u64,
    },
    /// A field has a value that the format does not permit.
    #[error("the image is invalid: the {field} is {value:#x}")]
    InvalidField {
        /// The name of the field.
        field: &'static str,
        /// The value.
        value: u64,
    },
    /// A part of the image does not have its checksum.
    #[error("the {part} of the image is damaged: its checksum is wrong")]
    WrongChecksum {
        /// The part of the image.
        part: &'static str,
    },
    /// The image needs a feature that Kiln does not have.
    #[error(transparent)]
    Unsupported(#[from] Unsupported),
    /// The tables of the image exceed a limit.
    #[error(
        "the image has too many scattered clusters or too large tables; copy it with `qemu-img \
         convert`, which places the clusters in order"
    )]
    TooLarge,
    /// The image consists of too many files.
    #[error("an image can have at most {MAX_FILES} files")]
    TooManyFiles,
    /// The image refers to a file that the user has not named.
    #[error(
        "the image refers to the file {name:?}; name this file in `referenced_files`, if the guest \
         may read it"
    )]
    NotNamed {
        /// The reference in the image.
        name: String,
    },
    /// The user has named two files with the same file name.
    #[error("several files in `referenced_files` have the name {name:?}")]
    SameName {
        /// The file name.
        name: String,
    },
    /// The image does not refer to a file that the user has named.
    #[error("the image does not refer to {name:?}, which is in `referenced_files`")]
    NotReferenced {
        /// The file name.
        name: String,
    },
    /// Two images of a chain refer to the same file.
    #[error("the image refers to the file {name:?} twice")]
    ReferencedTwice {
        /// The file name.
        name: String,
    },
    /// A file that the image refers to cannot be used.
    #[error("cannot use the referenced file {name:?}: {source}")]
    InReferencedFile {
        /// The file name.
        name: String,
        /// The cause.
        source: Box<Self>,
    },
}

/// A feature of an image that Kiln does not have.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum Unsupported {
    /// The version of the format is unknown.
    #[error("version {0} of the format is not supported")]
    Version(u32),
    /// The content is encrypted.
    #[error("encrypted images are not supported; decrypt the image with `qemu-img convert`")]
    Encryption,
    /// A program that wrote to the image did not close it.
    #[error(
        "the image was not closed properly after the last write; repair it with `qemu-img check -r \
         all`"
    )]
    NotClosed,
    /// A program that wrote to a VMDK image did not close it.
    #[error(
        "the image was not closed properly after the last write; open and close it with the program \
         that wrote it"
    )]
    UncleanShutdown,
    /// The file is one of several extents of a VMDK image.
    #[error(
        "the file is only one extent of an image; specify the file with the descriptor of the image, \
         and name the extents in `referenced_files`"
    )]
    SingleExtent,
    /// The type of a VMDK image is unknown, or it is not a file.
    #[error("images of the type {0:?} are not supported; copy the image with `qemu-img convert`")]
    ImageType(String),
    /// The type of an extent of a VMDK image is unknown.
    #[error("extents of the type {0:?} are not supported; copy the image with `qemu-img convert`")]
    ExtentType(String),
    /// Another program has found an error in the metadata.
    #[error("the image is marked as corrupt; repair it with `qemu-img check -r all`")]
    MarkedCorrupt,
    /// Feature bits that a reader must know are set, but unknown.
    #[error("the image uses unknown features (bits {0:#x})")]
    UnknownFeatures(u64),
    /// The image has a part of an unknown kind that a reader must know.
    #[error("the image has an unknown {0}, which is necessary to read it")]
    UnknownPart(&'static str),
    /// The image contains only the differences from another image.
    #[error("differencing images are not supported; merge the image into its parent")]
    Differencing,
    /// The log contains changes that are not in the tables yet.
    #[error(
        "the image was not closed properly after the last write, and its log contains changes; \
         repair it with `qemu-img check -r all`"
    )]
    UsedLog,
    /// The disk has sectors of another size, so its partition table has another layout.
    #[error("disks with sectors of {0} bytes are not supported, only those with 512 bytes")]
    SectorSize(u32),
    /// The compression method is unknown.
    #[error("the compression method {0} is not supported")]
    Compression(u64),
    /// The image does not name the format of its backing file. Kiln never guesses a format.
    #[error(
        "the image does not name the format of its backing file {name:?}; add it with `qemu-img \
         rebase -u -F FORMAT -b FILE IMAGE`"
    )]
    NoBackingFormat {
        /// The backing file.
        name: String,
    },
    /// The format of the backing file is neither raw nor qcow2.
    #[error("the backing file has the format {0:?}; only `raw` and `qcow2` are supported")]
    BackingFormat(String),
}

/// The end of a message, with the format that a file seems to have.
struct SeemsToBe(Option<ImageFormat>);

impl Display for SeemsToBe {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(format) => write!(formatter, ", but seems to be a {format} image"),
            None => Ok(()),
        }
    }
}
