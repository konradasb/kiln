//! The files of an image in the store.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use kiln_oci_image::{Digest, Image, ImageConfiguration};
use kiln_units::rfc3339;
use serde::{Deserialize, Serialize};

/// The extension of a disk.
const DISK: &str = ".ext4";

/// The extension of a record.
const RECORD: &str = ".json";

/// What the store knows about an image, apart from its names.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Record {
    /// The size of the disk in bytes. A disk with another size is damaged.
    pub(super) size: u64,
    /// The time of the import, as in RFC 3339.
    pub(super) imported: String,
    /// The settings of the program.
    pub(super) configuration: ImageConfiguration,
}

impl Record {
    /// Returns the record for an image that is imported now. The size is not known yet.
    pub(super) fn new(image: &Image) -> Self {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        Self {
            size: 0,
            imported: rfc3339(now.unwrap_or_default()),
            configuration: image.configuration().clone(),
        }
    }
}

/// What identifies a disk in the store.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct DiskName {
    /// The digest of the image.
    pub(super) digest: Digest,
    /// The version of the format of the disk.
    pub(super) format: u32,
}

impl DiskName {
    /// Returns the path of the disk.
    pub(super) fn disk(&self, directory: &Path) -> PathBuf {
        self.path(directory, DISK)
    }

    /// Returns the path of the record.
    pub(super) fn record(&self, directory: &Path) -> PathBuf {
        self.path(directory, RECORD)
    }

    /// Returns the path of a file with an extension.
    fn path(&self, directory: &Path, extension: &str) -> PathBuf {
        let Self { digest, format } = self;
        directory.join(format!("sha256-{}-v{format}{extension}", digest.digits()))
    }

    /// Reads the name of a disk.
    pub(super) fn of_disk(name: &str) -> Option<Self> {
        Self::parse(name, DISK)
    }

    /// Reads the name of a record.
    pub(super) fn of_record(name: &str) -> Option<Self> {
        Self::parse(name, RECORD)
    }

    /// Reads the name of a file with an extension.
    fn parse(name: &str, extension: &str) -> Option<Self> {
        let name = name.strip_prefix("sha256-")?.strip_suffix(extension)?;
        let (digits, format) = name.split_once("-v")?;
        Some(Self {
            digest: format!("sha256:{digits}").parse().ok()?,
            format: format.parse().ok()?,
        })
    }
}
