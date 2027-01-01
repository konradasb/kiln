//! Requests to create a snapshot and to record a working set.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;

use kiln_error_codes::ErrorCode;
use kiln_snapshot::Description;
use kiln_spec::{pointer_step, size_schema};
use kiln_units::ByteSize;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::http::Response;
use crate::routes::SnapshotResponse;
use crate::{Dump, LayerCounts, PassedFile, PassedFiles, Problem};

/// The media type of a snapshot stream.
pub const STREAM_CONTENT_TYPE: &str = "application/vnd.kiln.snapshot-stream";

/// A request to create a snapshot, either as the files of a directory or as a stream. The client
/// opens the files and sends them with the request.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
#[schemars(extend("oneOf" = [{ "required": ["state", "memory"] }, { "required": ["stream"] }]))]
pub struct CreateSnapshot {
    /// The empty file that becomes `state` in the snapshot directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<PassedFile>,
    /// The empty file that becomes `memory` in the snapshot directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<PassedFile>,
    /// Makes the snapshot incremental. Without this, the snapshot is full.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incremental: Option<Incremental>,
    /// The disks to include, keyed by disk ID, each with an empty file that becomes `disk-ID` in
    /// the snapshot directory. A disk with an `overlay` can be included, and one with a
    /// `temporary_overlay` must be.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub disks: BTreeMap<String, PassedFile>,
    /// Writes the snapshot as a stream. No other field can be set together with this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<StreamedSnapshot>,
}

/// A snapshot that is written to one open file, or sent as the response. The VM is paused until the
/// file or the client has accepted all of the snapshot.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StreamedSnapshot {
    /// The position of the open file among those sent with the request. The first is 0. It is a
    /// pipe, a stream socket or a regular file. Without this, the response is the stream, which
    /// also works over a network. It is complete only if it has the `end` record of the format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fd: Option<usize>,
    /// The `id` of the parent, if the snapshot is incremental. The conditions are those for
    /// `incremental.parent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// The IDs of the disks in the snapshot. A disk with an `overlay` can be included, and one with
    /// a `temporary_overlay` must be.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub disks: BTreeSet<String>,
}

/// The parent of an incremental snapshot. The snapshot contains only the changes since the parent,
/// in memory and on the disks that are in both. The VM needs `memory.track_changes`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Incremental {
    /// The `id` of the VM's last snapshot or, if there is none since the restore, of the snapshot
    /// that the VM was restored from.
    pub parent: String,
    /// The empty file that becomes `changed-pages` in the snapshot directory.
    pub changed_pages: PassedFile,
}

/// A completed snapshot.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct Snapshot {
    /// The unique ID of the snapshot.
    pub id: String,
    /// The ID of the parent, if the snapshot is incremental.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// The version of Kiln that wrote the snapshot.
    pub kiln: String,
    /// The architecture of the guest.
    pub architecture: String,
    /// The time of creation, in UTC, in the format of RFC 3339.
    #[schemars(extend("format" = "date-time"))]
    pub created: String,
    /// The length of the guest memory in the snapshot. For a VM with a `memory.max`, it includes the
    /// range for more memory, which is a multiple of 2GiB. It can therefore exceed the maximum, but
    /// the unused part takes no disk space.
    #[schemars(schema_with = "size_schema")]
    pub memory_size: ByteSize,
    /// The IDs of the disks in the snapshot.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disks: Vec<String>,
}

impl From<&Description> for Snapshot {
    fn from(description: &Description) -> Self {
        let disks = description.disks.iter();
        Self {
            id: description.id.to_string(),
            parent: description.parent.map(|parent| parent.to_string()),
            kiln: description.kiln.clone(),
            architecture: description.architecture.clone(),
            created: description.created.clone(),
            memory_size: ByteSize::from_bytes(description.memory_bytes),
            disks: disks.map(|disk| disk.id.clone()).collect(),
        }
    }
}

/// The result of [`VmService::save`](crate::VmService::save),
/// [`VmService::dump`](crate::VmService::dump) or
/// [`VmService::merge_unlisted_layers`](crate::VmService::merge_unlisted_layers).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Saved {
    /// A snapshot.
    Snapshot(Snapshot),
    /// A crash dump.
    Dump(Dump),
    /// A merge of the layers that the spec of a disk does not contain.
    Layers(LayerCounts),
}

/// A request to record the working set of a restored VM.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RecordWorkingSet {
    /// The `id` of the snapshot that the VM was restored from, which must not have had a working
    /// set then.
    pub snapshot: String,
    /// The empty file that becomes `working-set` in the directory of the snapshot.
    pub file: PassedFile,
}

/// The memory that a VM has used since it was restored.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct WorkingSet {
    /// The `id` of the snapshot that the VM was restored from.
    pub snapshot: String,
    /// The amount of memory that was only read.
    #[schemars(schema_with = "size_schema")]
    pub read_size: ByteSize,
    /// The amount of memory that was written.
    #[schemars(schema_with = "size_schema")]
    pub written_size: ByteSize,
}

/// The destination of a snapshot.
#[derive(Debug)]
pub enum SnapshotTarget {
    /// The files of a snapshot directory.
    Files(SnapshotFiles),
    /// A stream.
    Stream(StreamTarget),
}

/// The open file for a snapshot stream.
#[derive(Debug)]
pub struct StreamTarget {
    /// The file.
    pub output: File,
    /// The bytes to write before the stream.
    pub preamble: Vec<u8>,
    /// The `id` of the parent, if the snapshot is incremental.
    pub parent: Option<String>,
    /// The IDs of the disks in the snapshot.
    pub disks: BTreeSet<String>,
}

/// The open files of a snapshot directory.
#[derive(Debug)]
pub struct SnapshotFiles {
    /// The file for the VM state.
    pub state: File,
    /// The file for the guest memory.
    pub memory: File,
    /// For an incremental snapshot, the `id` of the parent and the file for the list of changed
    /// pages.
    pub incremental: Option<(String, File)>,
    /// The files for the disks in the snapshot, by disk ID.
    pub disks: BTreeMap<String, File>,
}

impl RecordWorkingSet {
    /// Takes the file from those that arrived with the request.
    pub(crate) fn file(&self, passed: Vec<OwnedFd>) -> Result<File, Box<Problem>> {
        let file = PassedFiles::new(passed).take(self.file, "/file/fd")?;
        Ok(file.into())
    }
}

/// Duplicates the connection of a client as a file.
pub(crate) fn connection_of(client: &UnixStream) -> Result<OwnedFd, Box<Problem>> {
    client.try_clone().map(OwnedFd::from).map_err(|error| {
        let detail = format!("cannot duplicate the connection: {error}");
        Box::new(Problem::new(ErrorCode::HostExhausted, detail))
    })
}

impl CreateSnapshot {
    /// Returns the kind of the response.
    pub(crate) fn response(&self) -> SnapshotResponse {
        match &self.stream {
            Some(StreamedSnapshot { fd: None, .. }) => SnapshotResponse::Stream,
            _ => SnapshotResponse::Description,
        }
    }

    /// Takes the files from those that arrived with the request.
    pub(crate) fn target(
        &self,
        client: &UnixStream,
        passed: Vec<OwnedFd>,
    ) -> Result<SnapshotTarget, Box<Problem>> {
        let has_files = self.incremental.is_some() || !self.disks.is_empty();
        match (self.state, self.memory, &self.stream) {
            (Some(state), Some(memory), None) => {
                let files = self.files(state, memory, passed)?;
                Ok(SnapshotTarget::Files(files))
            }
            (None, None, Some(stream)) if !has_files => {
                let (output, preamble) = if let Some(fd) = stream.fd {
                    let output = PassedFiles::new(passed).take(PassedFile { fd }, "/stream/fd")?;
                    (output, Vec::new())
                } else {
                    let head = Response::beginning_of(STREAM_CONTENT_TYPE);
                    (connection_of(client)?, head)
                };
                Ok(SnapshotTarget::Stream(StreamTarget {
                    output: output.into(),
                    preamble,
                    parent: stream.parent.clone(),
                    disks: stream.disks.clone(),
                }))
            }
            _ => {
                let detail = "a snapshot needs either the files `state` and `memory`, or a \
                              `stream` and none of the other fields";
                Err(Box::new(Problem::new(ErrorCode::InvalidValue, detail)))
            }
        }
    }

    /// Takes the files of a snapshot directory.
    fn files(
        &self,
        state: PassedFile,
        memory: PassedFile,
        passed: Vec<OwnedFd>,
    ) -> Result<SnapshotFiles, Box<Problem>> {
        let mut passed = PassedFiles::new(passed);
        let mut take = |file, pointer: &str| passed.take(file, pointer).map(File::from);
        Ok(SnapshotFiles {
            state: take(state, "/state/fd")?,
            memory: take(memory, "/memory/fd")?,
            incremental: match &self.incremental {
                Some(incremental) => {
                    let file = take(incremental.changed_pages, "/incremental/changed_pages/fd")?;
                    Some((incremental.parent.clone(), file))
                }
                None => None,
            },
            disks: self
                .disks
                .iter()
                .map(|(id, file)| {
                    let pointer = format!("/disks/{}/fd", pointer_step(id));
                    Ok((id.clone(), take(*file, &pointer)?))
                })
                .collect::<Result<_, Box<Problem>>>()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Returns a connection for tests that do not use it.
    fn client() -> UnixStream {
        UnixStream::pair().unwrap().0
    }

    #[test]
    fn each_disk_requires_a_separate_file() {
        let files = |disks| {
            let request = json!({ "state": { "fd": 0 }, "memory": { "fd": 1 }, "disks": disks });
            let request: CreateSnapshot = serde_json::from_value(request).unwrap();
            let file = File::open("/dev/null").unwrap();
            let passed = (0..4).map(|_| file.try_clone().unwrap().into());
            match request.target(&client(), passed.collect())? {
                SnapshotTarget::Files(files) => Ok::<_, Box<Problem>>(files),
                SnapshotTarget::Stream(stream) => panic!("{stream:?}"),
            }
        };
        let found = files(json!({ "disk0": { "fd": 3 }, "data": { "fd": 2 } })).unwrap();
        assert!(found.disks.keys().eq(["data", "disk0"]));
        for (disks, pointer) in [
            (json!({ "disk0": { "fd": 4 } }), "/disks/disk0/fd"),
            (json!({ "disk0": { "fd": 1 } }), "/disks/disk0/fd"),
            (json!({ "a": { "fd": 2 }, "b": { "fd": 2 } }), "/disks/b/fd"),
            (json!({ "a/~": { "fd": 4 } }), "/disks/a~1~0/fd"),
        ] {
            let problem = files(disks).unwrap_err();
            assert_eq!(problem.pointer.as_deref(), Some(pointer));
        }
    }

    #[test]
    fn a_snapshot_has_either_files_or_a_stream() {
        let target = |request| {
            let request: CreateSnapshot = serde_json::from_value(request).unwrap();
            let file = File::open("/dev/null").unwrap();
            request.target(
                &client(),
                vec![file.try_clone().unwrap().into(), file.into()],
            )
        };
        let request = json!({ "stream": { "fd": 1, "parent": "a", "disks": ["b"] } });
        let SnapshotTarget::Stream(stream) = target(request).unwrap() else {
            unreachable!("the request has a stream")
        };
        assert_eq!(stream.parent.as_deref(), Some("a"));
        assert!(stream.disks.contains("b"));
        for request in [
            json!({}),
            json!({ "state": { "fd": 0 } }),
            json!({ "state": { "fd": 0 }, "memory": { "fd": 1 }, "stream": { "fd": 0 } }),
            json!({ "stream": { "fd": 0 }, "disks": { "a": { "fd": 1 } } }),
        ] {
            let problem = target(request).unwrap_err();
            assert_eq!(problem.code, ErrorCode::InvalidValue.to_string());
        }
        let problem = target(json!({ "stream": { "fd": 2 } })).unwrap_err();
        assert_eq!(problem.pointer.as_deref(), Some("/stream/fd"));
    }
}
