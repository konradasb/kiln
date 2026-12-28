//! The resources of a host, as printed by `kiln host status`.

use kiln_units::ByteSize;
use serde::{Deserialize, Serialize};

/// The version of Kiln on a host, and the resources of the host. The field names are part of the
/// interface (`docs/INTERFACE.md`).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct HostStatus {
    /// The version of Kiln.
    pub version: String,
    /// The CPUs.
    pub cpu: CpuStatus,
    /// The memory.
    pub memory: MemoryStatus,
    /// The numbers of the user's VMs.
    pub vms: VmCounts,
}

/// The CPUs of a host.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct CpuStatus {
    /// The name of the processor.
    pub model: String,
    /// The number of CPUs, including hardware threads.
    pub count: u32,
    /// The number of CPUs that were idle on average during the last minute, which is the total
    /// number without the load average.
    pub free: f64,
}

/// The memory of a host.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct MemoryStatus {
    /// The total size.
    pub total: ByteSize,
    /// The size that is available to new programs, including the page cache.
    pub free: ByteSize,
}

/// The numbers of the VMs of the user on a host.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct VmCounts {
    /// All VMs.
    pub total: u32,
    /// The running VMs.
    pub running: u32,
}
