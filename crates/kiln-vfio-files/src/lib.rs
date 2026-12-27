//! VFIO files of PCI devices of the host.
//!
//! A process controls a PCI device through files in `/dev`. Their names depend on the interface of
//! VFIO that the kernel has, and on numbers in sysfs. This crate finds and opens them. It is
//! separate from the passthrough itself, because clients of Kiln open these files too: the process
//! of a running VM can open no files.
#![forbid(unsafe_code)]

mod error;
mod files;

pub use error::VfioFilesError;
pub use files::HostDeviceFiles;
