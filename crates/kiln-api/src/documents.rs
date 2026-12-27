//! Request and response documents.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Display, Formatter};
use std::net::Ipv4Addr;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::PathBuf;

use kiln_error_codes::ErrorCode;
use kiln_spec::{SavedClock, SavedMemory, SpecOverrides, VmSpec, descriptor_in, size_schema};
use kiln_units::ByteSize;
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Serialize};

use crate::{Feature, NewNetwork, Problem, openapi};

/// A request to create a VM, either from a spec or from a snapshot.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "CreateVmDocument", into = "CreateVmDocument")]
pub struct CreateVm {
    /// The source of the VM.
    pub origin: VmOrigin,
    /// Networks that the client has created, keyed by the ID of the network card.
    pub networks: BTreeMap<String, NewNetwork>,
    /// Whether to start a new VM, or resume a restored one, at once.
    pub start: bool,
}

/// The source of a new VM.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VmOrigin {
    /// A new VM, whose guest boots. All paths are absolute.
    Spec(Box<VmSpec>),
    /// A restored VM, whose guest continues from the snapshot.
    Snapshot(SavedVm),
}

/// The snapshot to restore a VM from.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SavedVm {
    /// The absolute path of the snapshot directory. It can also be the path of a regular file or a
    /// named pipe with a snapshot stream. `/dev/fd/N` is an open directory or stream that the
    /// client sends with the request. A stream is read to its end before the VM exists, so
    /// `memory.load` has no effect.
    pub path: PathBuf,
    /// The absolute paths of the snapshots that an incremental snapshot builds on, up to a full
    /// one, in any order. `/dev/fd/N` is an open directory that the client sends with the request.
    /// Additional snapshots in the list are ignored.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parents: Vec<PathBuf>,
    /// Host resources that differ from those of the saved VM. All paths are absolute.
    #[serde(default, skip_serializing_if = "is_default")]
    pub overrides: Box<SpecOverrides>,
    /// How to load the memory.
    #[serde(default, skip_serializing_if = "is_default")]
    pub memory: SavedMemory,
    /// The clocks of the guest when it first runs.
    #[serde(default, skip_serializing_if = "is_default")]
    pub clock: SavedClock,
}

/// Returns whether a field has its default value.
fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// A request to create a VM, either from a spec or from a snapshot.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "CreateVm")]
#[schemars(extend("oneOf" = [{ "required": ["spec"] }, { "required": ["snapshot"] }]))]
struct CreateVmDocument {
    /// The spec of a new VM. All paths in it are absolute.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    spec: Option<Box<VmSpec>>,
    /// The snapshot to restore the VM from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    snapshot: Option<SavedVm>,
    /// Networks that the client has created, for example with `kiln network create`, keyed by the ID
    /// of the network card. The cards must have the backend `automatic`. A process without the
    /// privileges for such a network, as in a jail, needs one for each of these cards. In this
    /// request, `{"fd": N}` has the same meaning as the path `/dev/fd/N`: the numbers are names, and
    /// the client sends the open files in ascending order of the numbers.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    networks: BTreeMap<String, NewNetwork>,
    /// Whether to start a new VM, or resume a restored one, at once.
    #[serde(default)]
    start: bool,
}

impl CreateVm {
    /// Returns the request for a new VM.
    #[must_use]
    pub fn new(spec: VmSpec) -> Self {
        Self {
            origin: VmOrigin::Spec(Box::new(spec)),
            networks: BTreeMap::new(),
            start: false,
        }
    }

    /// Returns the request to restore a VM from a snapshot directory, with these host resources.
    #[must_use]
    pub fn from_snapshot(path: impl Into<PathBuf>, overrides: SpecOverrides) -> Self {
        Self {
            origin: VmOrigin::Snapshot(SavedVm {
                path: path.into(),
                parents: Vec::new(),
                overrides: Box::new(overrides),
                memory: SavedMemory::default(),
                clock: SavedClock::default(),
            }),
            networks: BTreeMap::new(),
            start: false,
        }
    }

    /// Adds the directories of the snapshots that an incremental snapshot depends on.
    #[must_use]
    pub fn with_parents(mut self, parents: Vec<PathBuf>) -> Self {
        if let VmOrigin::Snapshot(saved) = &mut self.origin {
            saved.parents = parents;
        }
        self
    }

    /// Sets how to load the memory of a restored VM.
    #[must_use]
    pub fn with_memory(mut self, memory: SavedMemory) -> Self {
        if let VmOrigin::Snapshot(saved) = &mut self.origin {
            saved.memory = memory;
        }
        self
    }

    /// Sets the clocks of a restored VM.
    #[must_use]
    pub fn with_clock(mut self, clock: SavedClock) -> Self {
        if let VmOrigin::Snapshot(saved) = &mut self.origin {
            saved.clock = clock;
        }
        self
    }

    /// Adds a network that this process has created for the network card with this ID, which must
    /// have the backend `automatic`. The files of `network` must stay open until the request has
    /// been sent.
    #[must_use]
    pub fn with_network(
        mut self,
        id: impl Into<String>,
        network: &NewNetwork<impl AsRawFd>,
    ) -> Self {
        self.networks.insert(id.into(), network.numbers());
        self
    }

    /// Returns the file descriptors that the request refers to, as `/dev/fd/N` or in `networks`. The
    /// client sends the open files with the request, in ascending order of these numbers.
    #[must_use]
    pub fn descriptors(&self) -> BTreeSet<u32> {
        let numbers = match &self.origin {
            VmOrigin::Spec(spec) => spec.descriptors(),
            VmOrigin::Snapshot(saved) => {
                let mut numbers = saved.overrides.descriptors();
                let paths = [&saved.path].into_iter().chain(&saved.parents);
                let paths = paths.chain(&saved.memory.socket);
                numbers.extend(paths.filter_map(descriptor_in));
                numbers
            }
        };
        self.with_networks(numbers)
    }

    /// Adds the file descriptors in `networks` to those of the origin.
    fn with_networks(&self, mut numbers: BTreeSet<u32>) -> BTreeSet<u32> {
        let files = self.networks.values().flat_map(NewNetwork::files);
        numbers.extend(files.filter_map(|file| u32::try_from(file.fd).ok()));
        numbers
    }

    /// Assigns the files that arrived with the request to the file descriptors in it. Fails if the
    /// request contains a spec with a relative path.
    pub(crate) fn check_files(
        &mut self,
        files: Vec<OwnedFd>,
    ) -> Result<Vec<(u32, OwnedFd)>, Box<Problem>> {
        let numbers = match &mut self.origin {
            VmOrigin::Spec(spec) => {
                let numbers = spec.absolute_descriptors();
                let numbers = numbers.map_err(|error| Problem::of_spec(&error, "/spec"))?;
                self.with_networks(numbers)
            }
            VmOrigin::Snapshot(_) => self.descriptors(),
        };
        if numbers.len() == files.len() {
            return Ok(numbers.into_iter().zip(files).collect());
        }
        let detail = format!(
            "the request refers to {} file descriptors, but {} open files were sent",
            numbers.len(),
            files.len()
        );
        let fix = "send each open file once with the first bytes of the request, in ascending \
                   order of the numbers, as an SDK or the program `kiln` does";
        let problem = Problem::new(ErrorCode::DescriptorNotPassed, detail);
        Err(Box::new(problem.with_fix(Some(fix.to_owned()))))
    }

    /// Sets the VM to start immediately.
    #[must_use]
    pub fn started(self) -> Self {
        Self {
            start: true,
            ..self
        }
    }
}

impl TryFrom<CreateVmDocument> for CreateVm {
    type Error = &'static str;

    fn try_from(document: CreateVmDocument) -> Result<Self, Self::Error> {
        let origin = match (document.spec, document.snapshot) {
            (Some(spec), None) => VmOrigin::Spec(spec),
            (None, Some(snapshot)) => VmOrigin::Snapshot(snapshot),
            _ => return Err("exactly one of `spec` and `snapshot` is required"),
        };
        Ok(Self {
            origin,
            networks: document.networks,
            start: document.start,
        })
    }
}

impl From<CreateVm> for CreateVmDocument {
    fn from(request: CreateVm) -> Self {
        let (spec, snapshot) = match request.origin {
            VmOrigin::Spec(spec) => (Some(spec), None),
            VmOrigin::Snapshot(snapshot) => (None, Some(snapshot)),
        };
        Self {
            spec,
            snapshot,
            networks: request.networks,
            start: request.start,
        }
    }
}

impl JsonSchema for CreateVm {
    fn schema_name() -> Cow<'static, str> {
        CreateVmDocument::schema_name()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        CreateVmDocument::json_schema(generator)
    }
}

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
    /// example to save a crash dump, or stay halted. False if the VM is stopped, because `stop` then
    /// contains the cause.
    #[serde(default)]
    pub panicked: bool,
    /// The memory of the guest. Absent if the VM is stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<VmMemory>,
    /// The vCPUs of the guest. Absent if the VM is stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<VmCpu>,
    /// The process that runs the VM.
    pub process: HostProcess,
    /// The addresses at which the host reaches the guest, keyed by the ID of the network card. Only
    /// networks created by Kiln have one. The guest itself has a different address.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub addresses: BTreeMap<String, Ipv4Addr>,
    /// The disks, keyed by ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub disks: BTreeMap<String, VmDisk>,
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
    /// except for one that was superseded by a later request.
    MemoryResized {
        /// The memory size.
        #[schemars(schema_with = "size_schema")]
        size: ByteSize,
    },
    /// The guest has the requested number of vCPUs. This event is sent once for each request, except
    /// for one that was superseded by a later request.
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
            memory_protocol: vec![kiln_memory_protocol::VERSION],
        }
    }

    /// Returns whether the process supports a feature.
    #[must_use]
    pub fn has(&self, feature: Feature) -> bool {
        self.features.iter().any(|name| name == feature.name())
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
        })
    }
}
