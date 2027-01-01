//! Tools for tests: a checker that reads complete disks, and a writer of archives.
//!
//! Both are separate implementations of the formats, and share no code with the rest of the crate.
//! A mistake in the understanding of a format is the remaining risk, which the tests with `e2fsck`
//! and `tar` cover.
#![expect(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::indexing_slicing,
    clippy::missing_panics_doc,
    clippy::panic,
    clippy::unwrap_used,
    reason = "a test fails by panicking"
)]

mod archive_writer;
pub(crate) mod directory_index;
mod disk_check;
mod disk_contents;
mod memory_disk;
mod memory_image;

pub use archive_writer::{
    ArchiveWriter, Header, correct_checksum, docker_archive, docker_archive_with,
};
pub use disk_check::check_disk;
pub use disk_contents::{DiskContents, FoundFile, FoundKind};
pub use memory_disk::MemoryDisk;
pub use memory_image::MemoryImage;
