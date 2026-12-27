//! The metadata of a snapshot, which precedes the machine state.

use std::collections::BTreeSet;
use std::fmt::{self, Display, Formatter};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{Checksum, DiskContents, SavedDisk};

/// The smallest page size of all supported processors.
const SMALLEST_PAGE_BYTES: u64 = 4096;

/// The metadata for programs that store, move or select snapshots.
///
/// The metadata is stable across all formats. Fields never change and are never removed. New
/// versions may add fields, which older versions ignore.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Description {
    /// The ID of the snapshot.
    pub id: SnapshotId,
    /// The snapshot with the pages that are not in this one. Only for incremental snapshots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<SnapshotId>,
    /// The version of Kiln that wrote the snapshot.
    pub kiln: String,
    /// The architecture of the guest, such as `x86_64`.
    pub architecture: String,
    /// The creation time in UTC, in the format of RFC 3339.
    pub created: String,
    /// The size of guest memory, which is also the size of the memory file.
    pub memory_bytes: u64,
    /// The page size, which is the granularity of an incremental snapshot.
    pub page_bytes: u64,
    /// The checksum of the page map. Only for incremental snapshots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_pages_crc32: Option<Checksum>,
    /// The disks in the snapshot, with one file each.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disks: Vec<SavedDisk>,
}

impl Description {
    /// Returns the number of pages of the guest.
    #[must_use]
    pub fn page_count(&self) -> u64 {
        self.memory_bytes.checked_div(self.page_bytes).unwrap_or(0)
    }

    /// Returns a description of the first inconsistency, if there is one.
    pub(crate) fn contradiction(&self) -> Option<&'static str> {
        if !self.page_bytes.is_power_of_two() || self.page_bytes < SMALLEST_PAGE_BYTES {
            return Some("the page size is invalid");
        }
        if !self.memory_bytes.is_multiple_of(self.page_bytes) || self.memory_bytes == 0 {
            return Some("the memory size is not a multiple of the page size");
        }
        if self.parent.is_some() != self.changed_pages_crc32.is_some() {
            return Some("a page map is required with a parent, and invalid without one");
        }
        if self.parent == Some(self.id) {
            return Some("the snapshot is its own parent");
        }
        self.contradiction_of_disks()
    }

    /// Returns a description of the first inconsistency of the disks, if there is one.
    fn contradiction_of_disks(&self) -> Option<&'static str> {
        let mut ids = BTreeSet::new();
        for disk in &self.disks {
            if !disk.has_file_name() {
                return Some("a disk ID is not usable as a file name");
            }
            if self.parent.is_none() && disk.contents != DiskContents::Full {
                return Some("a disk is incremental, but the snapshot has no parent");
            }
            if !ids.insert(&disk.id) {
                return Some("it contains a disk twice");
            }
        }
        None
    }

    /// Returns the contents of the disk with this ID. Returns `None` if the snapshot does not
    /// include the disk.
    #[must_use]
    pub fn contents_of_disk(&self, id: &str) -> Option<DiskContents> {
        let disk = self.disks.iter().find(|disk| disk.id == id);
        disk.map(|disk| disk.contents)
    }
}

/// The unique ID of a snapshot.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct SnapshotId([u8; 16]);

impl SnapshotId {
    /// Creates an ID from random bytes.
    #[must_use]
    pub const fn from_random(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }
}

impl Display for SnapshotId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:032x}", u128::from_be_bytes(self.0))
    }
}

impl From<SnapshotId> for String {
    fn from(id: SnapshotId) -> Self {
        id.to_string()
    }
}

impl FromStr for SnapshotId {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let error = "the ID of a snapshot is 32 hexadecimal digits";
        // `from_str_radix` accepts a sign.
        if text.len() != 32 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(error);
        }
        let number = u128::from_str_radix(text, 16).map_err(|_| error)?;
        Ok(Self(number.to_be_bytes()))
    }
}

impl TryFrom<String> for SnapshotId {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_converts_to_text_and_back() {
        let id = SnapshotId::from_random(*b"\x00\x01two and three\xff");
        let text = id.to_string();
        assert_eq!(text, "000174776f20616e64207468726565ff");
        assert_eq!(text.parse(), Ok(id));
        assert!(
            "+00174776f20616e64207468726565ff"
                .parse::<SnapshotId>()
                .is_err()
        );
        assert!(text[1..].parse::<SnapshotId>().is_err());
    }
}
