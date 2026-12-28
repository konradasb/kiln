//! The formats, and a description of an image without a map.

use std::fmt::{self, Display, Formatter};
use std::fs::File;

use kiln_units::ByteSize;

use crate::{FormatError, qcow2, vhd, vhdx, vmdk};

/// A format of disk images other than raw.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImageFormat {
    /// The format of QEMU, in version 2 or 3.
    Qcow2,
    /// The format of Virtual PC, older versions of Hyper-V, and Azure.
    Vhd,
    /// The format of Hyper-V.
    Vhdx,
    /// The format of `VMware`.
    Vmdk,
}

/// The properties of an image in its header.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImageOutline {
    /// The size of the disk.
    pub size: ByteSize,
    /// The size of a cluster or block, the unit of allocation in the image, unless the image
    /// contains the whole disk in order.
    pub cluster_size: Option<ByteSize>,
    /// The files that the image refers to, as they are in the image. They can refer to further
    /// files.
    pub references: Vec<String>,
}

impl ImageFormat {
    /// All formats.
    pub const ALL: [Self; 4] = [Self::Qcow2, Self::Vhd, Self::Vhdx, Self::Vmdk];

    /// Returns the format that the signature of a file suggests.
    ///
    /// The result is only suitable for messages. The guest of a raw disk can write any signature to
    /// it, and could then choose how Kiln interprets the disk.
    #[must_use]
    pub fn suggested_by(file: &File) -> Option<Self> {
        Self::ALL.into_iter().find(|format| match format {
            Self::Qcow2 => qcow2::has_signature(file),
            Self::Vhd => vhd::has_signature(file),
            Self::Vhdx => vhdx::has_signature(file),
            Self::Vmdk => vmdk::has_signature(file),
        })
    }

    /// Returns the name in specs and messages.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Qcow2 => "qcow2",
            Self::Vhd => "vhd",
            Self::Vhdx => "vhdx",
            Self::Vmdk => "vmdk",
        }
    }
}

impl Display for ImageFormat {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

impl ImageOutline {
    /// Reads the header of an image. The files that it refers to are not necessary.
    ///
    /// # Errors
    ///
    /// Fails if the header is invalid, or if the image needs an unsupported feature.
    pub fn read(format: ImageFormat, image: &File) -> Result<Self, FormatError> {
        match format {
            ImageFormat::Qcow2 => qcow2::outline(image),
            ImageFormat::Vhd => vhd::outline(image),
            ImageFormat::Vhdx => vhdx::outline(image),
            ImageFormat::Vmdk => vmdk::outline(image),
        }
    }
}
