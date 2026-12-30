//! Store of converted container images.
//!
//! An [`ImageStore`] is a directory with one read-only disk for each image. VMs use these disks
//! with overlays. An image comes from an [`ImageSource`] of this host, or from a registry
//! ([`ImageStore::pull`]).
//!
//! An image is untrusted. Its layers are decompressed and converted in a separate process, which
//! has no access to other files. The download has another process (see `process.rs`).
#![deny(unsafe_code)]
#![cfg(any(target_os = "linux", target_os = "macos"))]

mod error;
#[cfg_attr(not(target_os = "linux"), path = "process/absent.rs")]
#[cfg_attr(
    target_os = "linux",
    expect(unsafe_code, reason = "the conversion runs in a fork of this process")
)]
mod process;
mod pull;
mod source;
mod store;

pub use error::StoreError;
pub use process::require_support;
pub use pull::PullStep;
pub use source::{ImageSource, Imported};
pub use store::{ImageStore, Removed, StoredImage};
