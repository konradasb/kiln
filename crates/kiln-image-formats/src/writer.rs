//! Writers of images, for tests.
//!
//! They write clusters in the order of the calls, so a test can create any fragmentation. The
//! images lack the parts that this crate does not read, such as reference counts.

mod qcow2;
mod vhd;
mod vhdx;
mod vmdk;

pub use qcow2::{Cluster, Qcow2Settings, Qcow2Writer};
pub use vhd::{VhdBlock, VhdSettings, correct_vhd_checksums, write_vhd};
pub use vhdx::{VhdxBlock, VhdxContent, VhdxSettings, correct_vhdx_checksums, write_vhdx};
pub use vmdk::{VmdkGrain, VmdkSettings, vmdk_descriptor, write_vmdk_extent};
