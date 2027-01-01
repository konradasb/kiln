//! Locked image files and block devices for the disks and pmem devices of a VM.
//!
//! An image has one writer or any number of readers. An [`Image`] is locked for as long as it is
//! open, so two VMs cannot write to the same file system.
#![forbid(unsafe_code)]
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]

mod claims;
mod error;
mod image;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod synced_file;
mod synchronization;

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;

pub use claims::{WhenInUse, check_same, lock, once_free};
pub use error::ImageError;
pub use image::{Image, ImageAccess, ImagePlace, open_file};
pub use kiln_direct_io::{Alignment, AlignmentError, PageCache};
pub use synced_file::{FlushState, SyncedFile};
