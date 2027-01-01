//! The identities of the disks in a snapshot.
//!
//! Each layer identifies the contents below it, so a file of another snapshot fits if both have the
//! same base. The machine state therefore contains the ID of the contents of each disk, which the
//! highest layer must have. It is not in the public description of the snapshot, because only the
//! newest snapshot of a chain needs it.

use std::path::Path;

use kiln_block::{ContentId, DiskError, OverlayError};
use kiln_spec::list_of_devices;
use kiln_units::HexBytes;
use serde::{Deserialize, Deserializer, Serialize};

/// The identity of a disk in a snapshot.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DiskIdentity {
    /// The ID of the disk.
    disk: String,
    /// The ID of its contents, from the header of its highest layer.
    contents: HexBytes,
}

impl DiskIdentity {
    /// Returns the identity of a disk with these contents.
    pub(crate) fn new(disk: &str, contents: ContentId) -> Self {
        Self {
            disk: disk.to_owned(),
            contents: HexBytes::from(&contents.to_bytes()[..]),
        }
    }
}

/// Checks that a disk has the contents that the snapshot with these identities describes. `highest`
/// is the path of the highest layer, for the error. A snapshot of Kiln 1.0 has no identities, and
/// every disk matches it.
pub(crate) fn check_contents(
    identities: &[DiskIdentity],
    disk: &str,
    contents: ContentId,
    highest: Option<&Path>,
) -> Result<(), DiskError> {
    let found = identities.iter().find(|identity| identity.disk == disk);
    if found.is_none_or(|expected| expected.contents.as_bytes() == contents.to_bytes()) {
        return Ok(());
    }
    let source = OverlayError::OtherContents.into();
    Err(match highest {
        Some(path) => DiskError::Layer {
            path: path.to_owned(),
            source: Box::new(source),
        },
        None => source,
    })
}

/// Deserializes the identities in a machine state.
pub(crate) fn disk_identities<'de, D: Deserializer<'de>>(
    source: D,
) -> Result<Vec<DiskIdentity>, D::Error> {
    list_of_devices("disk_identities", source)
}
