//! Description of the CPU caches of the host, for the firmware tables of a guest.
//!
//! An aarch64 guest cannot measure its caches with an instruction, so the device tree or an ACPI
//! table describes them. The guest runs on the CPUs of the host, which the host kernel describes.
#![deny(unsafe_code)]

mod host;

use kiln_units::ByteSize;

pub use host::of_host;

/// One level of the caches.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CacheLevel {
    /// The caches of this level. The first level can have separate caches for instructions and
    /// data. All other levels have one unified cache.
    pub caches: Vec<Cache>,
    /// The vCPUs that use the same cache.
    pub sharing: CacheSharing,
}

/// A cache.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Cache {
    /// The contents.
    pub kind: CacheKind,
    /// The capacity, less than 4 GiB.
    pub size: ByteSize,
    /// The size of a cache line.
    pub line_size: ByteSize,
    /// The number of sets, if the host kernel knows it.
    pub sets: Option<u32>,
}

/// The contents of a cache.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CacheKind {
    /// Only instructions.
    Instructions,
    /// Only data.
    Data,
    /// Instructions and data.
    Unified,
}

/// The vCPUs that use the same cache.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CacheSharing {
    /// Each vCPU has its own cache.
    Private,
    /// All vCPUs share one cache.
    AllVcpus,
}
