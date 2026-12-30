//! The request to create a VM, from a spec or from a snapshot.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::PathBuf;

use kiln_error_codes::ErrorCode;
use kiln_spec::{LayerServerSpec, PassedPath, SavedClock, SavedMemory, SpecOverrides, VmSpec};
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Serialize};

use crate::{NewNetwork, Problem};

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
    /// Open files in place of files of the snapshots, for example if the user of the VM process
    /// cannot read these. Each key is the absolute path of a file in `path` or in one of the
    /// `parents`, such as `/snapshots/web/memory`. Each value is `/dev/fd/N`, a regular file that
    /// the client has opened for reading only and sends with the request. All other files of the
    /// snapshots are opened by their paths.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<PathBuf, PathBuf>,
    /// Host resources that differ from those of the saved VM. All paths are absolute.
    #[serde(default, skip_serializing_if = "is_default")]
    pub overrides: Box<SpecOverrides>,
    /// How to load the memory.
    #[serde(default, skip_serializing_if = "is_default")]
    pub memory: SavedMemory,
    /// The disk server that provides the files of the disks on demand while the guest runs. The
    /// directories of the snapshot and its parents then need not contain these files. The file of
    /// the disk `root` in the snapshot `ID` is the image `ID/disk-root`. The images become `layers`
    /// in the spec of the VM, whose `layer_server` is this server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_server: Option<LayerServerSpec>,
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
    /// Networks that the client has created, for example with `kiln network create`, keyed by the
    /// ID of the network card. The cards must have the backend `automatic`. A process without the
    /// privileges for such a network, as in a jail, needs one for each of these cards. In this
    /// request, `{"fd": N}` has the same meaning as the path `/dev/fd/N`: the numbers are names,
    /// and the client sends the open files in ascending order of the numbers.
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
                files: BTreeMap::new(),
                overrides: Box::new(overrides),
                memory: SavedMemory::default(),
                disk_server: None,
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

    /// Uses open files of this process, such as `/dev/fd/5`, in place of the snapshot files at
    /// these paths. The process of the VM then needs no permission to open them. The files must
    /// stay open until the request has been sent.
    #[must_use]
    pub fn with_snapshot_files(mut self, files: BTreeMap<PathBuf, PathBuf>) -> Self {
        if let VmOrigin::Snapshot(saved) = &mut self.origin {
            saved.files = files;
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

    /// Reads the disks of a restored VM from a disk server on demand, instead of the snapshot
    /// directories.
    #[must_use]
    pub fn with_disk_server(mut self, server: LayerServerSpec) -> Self {
        if let VmOrigin::Snapshot(saved) = &mut self.origin {
            saved.disk_server = Some(server);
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

    /// Returns the file descriptors that the request refers to, as `/dev/fd/N` or in `networks`.
    /// The client sends the open files with the request, in ascending order of these numbers.
    #[must_use]
    pub fn descriptors(&self) -> BTreeSet<u32> {
        let numbers = match &self.origin {
            VmOrigin::Spec(spec) => spec.descriptors(),
            VmOrigin::Snapshot(saved) => {
                let mut numbers = saved.overrides.descriptors();
                let paths = [&saved.path].into_iter().chain(&saved.parents);
                let paths = paths.chain(saved.files.values());
                let paths = paths.chain(&saved.memory.socket);
                numbers.extend(paths.filter_map(PassedPath::descriptor_of));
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_request_contains_the_options_of_the_restore() {
        let request = CreateVm::from_snapshot("/dev/fd/9", SpecOverrides::default());
        let minimal = json!({ "snapshot": { "path": "/dev/fd/9" }, "start": false });
        assert_eq!(serde_json::to_value(&request).unwrap(), minimal);

        let memory = SavedMemory {
            socket: Some("/dev/fd/4".into()),
            ..SavedMemory::default()
        };
        let files = [("/base/memory".into(), "/dev/fd/7".into())];
        let request = request
            .with_parents(vec!["/base".into(), "/dev/fd/5".into()])
            .with_snapshot_files(files.into())
            .with_memory(memory)
            .with_disk_server(LayerServerSpec::new("/disks"))
            .with_clock(SavedClock::Continue)
            .started();
        let complete = json!({
            "snapshot": {
                "path": "/dev/fd/9",
                "parents": ["/base", "/dev/fd/5"],
                "files": { "/base/memory": "/dev/fd/7" },
                "memory": { "load": "lazy", "source": "file", "socket": "/dev/fd/4" },
                "disk_server": { "socket": "/disks", "on_timeout": "fail" },
                "clock": "continue",
            },
            "start": true,
        });
        assert_eq!(serde_json::to_value(&request).unwrap(), complete);
        assert_eq!(request.descriptors(), [4, 5, 7, 9].into());
        assert_eq!(
            serde_json::from_value::<CreateVm>(complete).unwrap(),
            request
        );
    }
}
