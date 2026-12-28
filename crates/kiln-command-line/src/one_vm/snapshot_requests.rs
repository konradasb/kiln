//! Conversion of snapshot requests from the types of the API to those of the VMM.
//!
//! The API represents the ID of a snapshot as text. The error for an invalid ID contains its
//! position in the request.

use std::fs::File;

use kiln_api::Problem;
use kiln_error_codes::ErrorCode;
use kiln_snapshot::SnapshotId;
use kiln_vmm::{DumpTarget, IncrementalFiles, Saved, SnapshotFiles, SnapshotTarget, StreamTarget};

/// Returns the target of a snapshot with the basis of an incremental one.
pub(super) fn snapshot_target(
    target: kiln_api::SnapshotTarget,
) -> Result<SnapshotTarget, Box<Problem>> {
    Ok(match target {
        kiln_api::SnapshotTarget::Files(files) => SnapshotTarget::Files(SnapshotFiles {
            state: files.state,
            memory: files.memory,
            incremental: files.incremental.map(incremental_files).transpose()?,
            disks: files.disks,
        }),
        kiln_api::SnapshotTarget::Stream(stream) => SnapshotTarget::Stream(StreamTarget {
            output: stream.output,
            preamble: stream.preamble,
            parent: stream
                .parent
                .map(|parent| snapshot_id(&parent, "/stream/parent"))
                .transpose()?,
            disks: stream.disks,
        }),
    })
}

/// Returns the target of a crash dump.
pub(super) fn dump_target(target: kiln_api::DumpTarget) -> DumpTarget {
    match target {
        kiln_api::DumpTarget::File(file) => DumpTarget::File(file),
        kiln_api::DumpTarget::Stream { output, preamble } => {
            DumpTarget::Stream { output, preamble }
        }
    }
}

/// Returns the document for a completed snapshot, crash dump or merge of disk layers.
pub(super) fn saved_document(saved: &Saved) -> kiln_api::Saved {
    match saved {
        Saved::Snapshot(description) => kiln_api::Saved::Snapshot(description.into()),
        Saved::Dump(dump) => kiln_api::Saved::Dump(kiln_api::Dump {
            kernel: dump.kernel.clone(),
        }),
        Saved::Layers(counts) => kiln_api::Saved::Layers(kiln_api::LayerCounts {
            listed: counts.listed,
            unlisted: counts.unlisted,
        }),
    }
}

/// Returns the basis of an incremental snapshot.
fn incremental_files(
    (parent, changed_pages): (String, File),
) -> Result<IncrementalFiles, Box<Problem>> {
    Ok(IncrementalFiles {
        parent: snapshot_id(&parent, "/incremental/parent")?,
        changed_pages,
    })
}

/// Parses the ID of a snapshot at `pointer` in the request.
pub(super) fn snapshot_id(text: &str, pointer: &str) -> Result<SnapshotId, Box<Problem>> {
    text.parse().map_err(|error: &str| {
        Box::new(Problem {
            pointer: Some(pointer.to_owned()),
            ..Problem::new(ErrorCode::InvalidValue, error.to_owned())
        })
    })
}
