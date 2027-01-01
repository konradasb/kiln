//! Request and response documents.

mod create_vm;
mod snapshot_files;

use std::collections::BTreeMap;
use std::fmt::{self, Display, Formatter};
use std::net::Ipv4Addr;

use kiln_spec::{VmSpec, size_schema};
use kiln_units::ByteSize;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Feature, Problem, openapi};
pub use create_vm::{CreateVm, SavedVm, VmOrigin};

/// A VM.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct Vm {
    /// The name of the VM.
    pub name: String,
    /// The state of the VM.
    pub state: VmState,
    /// How the VM stopped. Present only if it is stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<Stop>,
    /// Whether the guest kernel has panicked since its boot. A panicked guest can still run, for
    /// example to save a crash dump, or stay halted. False if the VM is stopped, because `stop`
    /// then contains the cause.
    #[serde(default)]
    pub panicked: bool,
    /// The memory of the guest. Absent if the VM is stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<VmMemory>,
    /// The vCPUs of the guest. Absent if the VM is stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<VmCpu>,
    /// The deadline of the VM, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline: Option<VmDeadline>,
    /// The process that runs the VM.
    pub process: HostProcess,
    /// The addresses at which the host reaches the guest, keyed by the ID of the network card. Only
    /// networks created by Kiln have one. The guest itself has a different address.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub addresses: BTreeMap<String, Ipv4Addr>,
    /// The disks, keyed by ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub disks: BTreeMap<String, VmDisk>,
    /// The removed disks whose overlays lack writes that the guest had not flushed, because the
    /// host could not write them. Each ID has the error. A disk is no longer included after a
    /// device with its ID was added.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub lost_writes: BTreeMap<String, Problem>,
    /// The spec, with all defaults filled in.
    pub spec: VmSpec,
}

/// The state of a VM.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum VmState {
    /// The VM has not run yet.
    Created,
    /// The VM is running.
    Running,
    /// The VM is paused and can be resumed.
    Paused,
    /// The VM has stopped.
    Stopped,
}

/// The current state of a disk.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct VmDisk {
    /// The current size of the disk.
    #[schemars(schema_with = "size_schema")]
    pub size: ByteSize,
}

/// The current state of a guest's vCPUs.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct VmCpu {
    /// The number of vCPUs that the guest may use. It exceeds that in the spec until the guest has
    /// released the other vCPUs.
    #[schemars(range(min = 1, max = 255))]
    pub count: u32,
}

/// The current state of the deadline of a VM.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct VmDeadline {
    /// The remaining time in milliseconds. If it is zero, the deadline has passed, and the VM
    /// cannot run until a client extends or removes the deadline.
    pub time_left_ms: u64,
}

/// The current state of a guest's memory.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct VmMemory {
    /// Whether all memory is present, and what the VM depends on.
    pub state: MemoryState,
    /// The amount of memory that has not been loaded yet, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "size_schema")]
    pub missing: Option<ByteSize>,
    /// The current memory size. It differs from that in the spec until the guest has completed a
    /// resize.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "size_schema")]
    pub size: Option<ByteSize>,
}

/// Whether all memory of the guest is present.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MemoryState {
    /// All memory is present, and the VM does not depend on a snapshot.
    Resident,
    /// All memory is present, but pages that the guest has not written to are mapped from the
    /// snapshot files, which must not change.
    Mapped,
    /// Some memory has not been loaded yet from the snapshot files or the memory server.
    Restoring,
}

/// How a VM stopped.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct Stop {
    /// The reason.
    pub reason: StopReason,
    /// The error, if there was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<Problem>,
    /// The exit code of the program, if the VM was started from a container image and its program
    /// has ended. For a program that a signal terminated, it is 128 plus the number of the signal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<u8>,
}

/// An event in the life of a VM.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct Event {
    /// The number of the event. Numbers increase, also across processes of the same VM.
    pub id: u64,
    /// The time of the event, in UTC, in the format of RFC 3339.
    #[schemars(extend("format" = "date-time"))]
    pub time: String,
    /// What happened.
    #[serde(flatten)]
    pub change: Change,
}

/// A change in the life of a VM.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
#[non_exhaustive]
pub enum Change {
    /// The VM was created.
    Created,
    /// The VM started.
    Started,
    /// The VM was paused.
    Paused,
    /// The VM resumed.
    Resumed,
    /// All memory of the restored VM is present. The VM no longer needs the memory server or the
    /// memory files of the snapshots.
    MemoryRestored,
    /// The guest has reached the requested memory size. This event is sent once for each request,
    /// except for one that was superseded by a later request. A guest loses its hotplugged memory
    /// in a reboot, so the event is sent again when the guest has the memory again.
    MemoryResized {
        /// The memory size.
        #[schemars(schema_with = "size_schema")]
        size: ByteSize,
    },
    /// The guest has the requested number of vCPUs. This event is sent once for each request,
    /// except for one that was superseded by a later request.
    VcpusResized {
        /// The number of vCPUs.
        #[schemars(range(min = 1, max = 255))]
        count: u32,
    },
    /// A part of a snapshot was written. This event is sent at most twenty times for each snapshot,
    /// and never for one that completes within 100 ms.
    SnapshotProgress {
        /// The ID of the snapshot.
        snapshot: String,
        /// The amount of memory and disk data that has been processed. The host may still have to
        /// write some of it to storage.
        #[schemars(schema_with = "size_schema")]
        written: ByteSize,
        /// The total amount of memory and disk data. It grows once, because the disks are not
        /// included before all memory is copied. The files can be smaller, because zeros are stored
        /// as holes.
        #[schemars(schema_with = "size_schema")]
        size: ByteSize,
    },
    /// A disk was added to the running VM.
    DiskAdded {
        /// The ID of the disk.
        disk: String,
    },
    /// The guest has released a disk, and the VM no longer has it.
    DiskRemoved {
        /// The ID of the disk.
        disk: String,
    },
    /// A network card was added to the running VM.
    NetworkAdded {
        /// The ID of the network card.
        network: String,
    },
    /// The guest has released a network card, and the VM no longer has it.
    NetworkRemoved {
        /// The ID of the network card.
        network: String,
    },
    /// A shared directory was added to the running VM.
    ShareAdded {
        /// The tag of the share.
        share: String,
    },
    /// The guest has released a shared directory, and the VM no longer has it.
    ShareRemoved {
        /// The tag of the share.
        share: String,
    },
    /// A vhost-user device was added to the running VM.
    VhostUserAdded {
        /// The ID of the vhost-user device.
        vhost_user: String,
    },
    /// The guest has released a vhost-user device, and the VM no longer has it.
    VhostUserRemoved {
        /// The ID of the vhost-user device.
        vhost_user: String,
    },
    /// A pmem device was added to the running VM.
    PmemAdded {
        /// The ID of the pmem device.
        pmem: String,
    },
    /// The guest has released a pmem device, and the VM no longer has it.
    PmemRemoved {
        /// The ID of the pmem device.
        pmem: String,
    },
    /// A PCI device of the host was added to the running VM.
    HostDeviceAdded {
        /// The ID of the device.
        host_device: String,
    },
    /// The guest has released a PCI device of the host, and the host can use it again.
    HostDeviceRemoved {
        /// The ID of the device.
        host_device: String,
    },
    /// The guest was asked to shut down.
    ShutdownRequested,
    /// The guest kernel panicked. The VM continues to run, unless `lifecycle.on_panic` is `stop`.
    Panicked,
    /// The guest rebooted, and the VM continues to run.
    Rebooted,
    /// The deadline of the VM passed. A VM that was running is now paused or stopped, which the
    /// next event reports.
    DeadlinePassed,
    /// The VM stopped.
    Stopped {
        /// The reason.
        stop: Stop,
    },
    /// Earlier events, up to this one, are no longer available.
    Missed,
    /// An event type that this version does not know. Kiln never sends it.
    #[serde(other, skip_serializing)]
    #[schemars(skip)]
    Unknown,
}

/// Why a VM stopped.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum StopReason {
    /// The guest powered off.
    PoweredOff,
    /// The guest rebooted.
    Rebooted,
    /// The guest crashed.
    Crashed,
    /// A client or a signal killed the VM.
    Killed,
    /// Kiln or the host failed.
    Failed,
    /// The VM was migrated to another process, which continues to run it.
    Migrated,
    /// The deadline of the VM passed, and its action is `stop`.
    Deadline,
}

/// A process on the host.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct HostProcess {
    /// The process ID.
    pub id: u32,
}

/// The version and the capabilities of a Kiln process.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct Version {
    /// The version of Kiln.
    pub version: String,
    /// The version of the API. The major number is that in the paths, and the minor number
    /// increases with each addition.
    pub api: String,
    /// The features that VMs can use on this host. Empty if the host cannot run VMs.
    pub features: Vec<String>,
    /// The supported versions of the snapshot format.
    pub snapshot_format: SnapshotFormats,
    /// The supported versions of the memory server protocol.
    #[serde(default)]
    pub memory_protocol: Vec<u32>,
    /// The ID that the option `--launch-id` gave to this process. A client that starts a process
    /// recognises it by this ID. Another process can serve at the same socket instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_id: Option<String>,
}

/// The supported versions of the snapshot format.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct SnapshotFormats {
    /// The version that this Kiln writes.
    pub writes: u32,
    /// The versions that this Kiln reads.
    pub reads: Vec<u32>,
}

impl Version {
    /// Returns the document of this version of Kiln, with these features.
    #[must_use]
    pub fn new(version: &str, features: &[Feature], snapshot_format: SnapshotFormats) -> Self {
        Self {
            version: version.to_owned(),
            api: openapi::VERSION.to_owned(),
            features: features.iter().map(Feature::to_string).collect(),
            snapshot_format,
            memory_protocol: kiln_memory_protocol::VERSIONS.to_vec(),
            launch_id: None,
        }
    }

    /// Returns whether the process supports a feature.
    #[must_use]
    pub fn has(&self, feature: Feature) -> bool {
        self.features.iter().any(|name| name == feature.name())
    }

    /// Returns whether the process accepts [`NewNetwork::vhost`](crate::NewNetwork::vhost), which
    /// is new in version 1.4 of the API. An earlier process refuses a request with this field.
    #[must_use]
    pub fn accepts_vhost_files(&self) -> bool {
        let minor = self.api.strip_prefix("1.");
        minor.is_some_and(|minor| minor.parse::<u32>().is_ok_and(|minor| minor >= 4))
    }
}

/// The VMs of a Kiln process.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct VmList {
    /// The VMs.
    pub vms: Vec<Vm>,
}

impl Display for VmState {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Created => "created",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Stopped => "stopped",
        })
    }
}

impl Display for StopReason {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::PoweredOff => "powered-off",
            Self::Rebooted => "rebooted",
            Self::Crashed => "crashed",
            Self::Killed => "killed",
            Self::Failed => "failed",
            Self::Migrated => "migrated",
            Self::Deadline => "deadline",
        })
    }
}
