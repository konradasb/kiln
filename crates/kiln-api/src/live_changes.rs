//! Changes to a running VM, and the state of its memory balloon.

use std::collections::BTreeMap;

use kiln_spec::{
    BalloonOverrides, DeadlineSpec, Destination, Metadata, RateLimitSpec, size_schema,
};
use kiln_units::ByteSize;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Changes to a running VM. The fields are those of the spec, which has the new values from then
/// on, except the size of a disk. Absent fields remain unchanged.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct UpdateVm {
    /// The vCPUs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu: Option<CpuUpdate>,
    /// The memory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory: Option<MemoryUpdate>,
    /// The balloon.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub balloon: Option<BalloonOverrides>,
    /// The disks, keyed by ID.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub disks: BTreeMap<String, DiskUpdate>,
    /// The pmem devices, keyed by ID.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub pmem: BTreeMap<String, PmemUpdate>,
    /// The network cards, keyed by ID.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub networks: BTreeMap<String, NetworkUpdate>,
    /// The serial port.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial: Option<SerialUpdate>,
    /// The reactions to lifecycle events.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<LifecycleUpdate>,
    /// The shared rate limits, keyed by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub rate_limits: BTreeMap<String, RateLimitSpec>,
    /// The new metadata document, which replaces the previous one. The spec must have had
    /// `metadata` when the VM was created, which can have been empty.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Metadata>,
}

/// Changes to the vCPUs of a VM.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CpuUpdate {
    /// The new number of vCPUs, from 1 up to `max` in the spec. The guest can use additional vCPUs
    /// at once, and releases vCPUs asynchronously.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 255))]
    pub count: Option<u32>,
}

/// Changes to the memory of a VM.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct MemoryUpdate {
    /// The new target size, from the size at boot up to `max` in the spec. The change is
    /// asynchronous, and the guest keeps memory that it cannot free.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "size_schema")]
    pub size: Option<ByteSize>,
}

/// Changes to a disk.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DiskUpdate {
    /// The new size, a multiple of 512 bytes. A disk with an overlay can only grow. Without an
    /// overlay, a smaller file is grown, if the guest can write to it. Any other file or block
    /// device must already have this size.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "size_schema")]
    pub size: Option<ByteSize>,
    /// The new rate limit. An empty limit removes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit: Option<RateLimitSpec>,
}

/// Changes to a pmem device.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PmemUpdate {
    /// The new rate limit for syncs of the image: only `operations` and `operations_burst`. An
    /// empty limit removes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit: Option<RateLimitSpec>,
}

/// Changes to the serial port.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SerialUpdate {
    /// The new rate limit of the guest's output. An empty limit removes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit: Option<RateLimitSpec>,
}

/// Changes to the reactions to lifecycle events.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LifecycleUpdate {
    /// The new deadline, which counts from now. An empty deadline removes it. The VM can be in any
    /// state. A VM that was paused at its deadline stays paused until a client resumes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deadline: Option<DeadlineSpec>,
}

/// Changes to a network card.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct NetworkUpdate {
    /// The new list of destinations that the guest may reach, if Kiln created the network. The list
    /// also applies to existing connections. `["everything"]` removes the restriction.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<Vec<String>>")]
    pub reach: Option<Vec<Destination>>,
    /// The new rate limit for frames to the guest. An empty limit removes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receive_rate_limit: Option<RateLimitSpec>,
    /// The new rate limit for frames from the guest. An empty limit removes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub send_rate_limit: Option<RateLimitSpec>,
}

/// The state of a VM's balloon.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct BalloonStatus {
    /// The target size, as in the spec.
    #[schemars(schema_with = "size_schema")]
    pub size: ByteSize,
    /// The size that the guest has reported.
    #[schemars(schema_with = "size_schema")]
    pub actual_size: ByteSize,
    /// The guest's memory statistics. Absent if the guest is not running or has not answered in
    /// time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest: Option<GuestMemoryUse>,
}

/// The result of reclaiming the free memory of a guest.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct ReclaimedMemory {
    /// The amount of host memory that was freed. It excludes free memory that the guest has never
    /// used. For a restored VM, it can include pages of the snapshot in the host's page cache,
    /// which remain there.
    #[schemars(schema_with = "size_schema")]
    pub size: ByteSize,
}

/// Memory statistics reported by the guest. The guest is not trusted, and may omit any of them.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default)]
pub struct GuestMemoryUse {
    /// The memory usable by the guest, without what its kernel reserves at boot. Linux includes the
    /// balloon only if `deflate_on_oom` is set.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "size_schema")]
    pub total: Option<ByteSize>,
    /// Unused memory.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "size_schema")]
    pub free: Option<ByteSize>,
    /// Memory that programs can still obtain without swapping.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "size_schema")]
    pub available: Option<ByteSize>,
    /// Memory that caches file contents and can be reclaimed.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "size_schema")]
    pub file_caches: Option<ByteSize>,
    /// The amount of data read from swap space since boot.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "size_schema")]
    pub swapped_in: Option<ByteSize>,
    /// The amount of data written to swap space since boot.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "size_schema")]
    pub swapped_out: Option<ByteSize>,
    /// The number of page faults since boot that waited for a disk.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub major_faults: Option<u64>,
    /// The number of all other page faults since boot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minor_faults: Option<u64>,
    /// The number of processes that the guest kernel has killed for lack of memory since boot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub out_of_memory_kills: Option<u64>,
}
