//! `kiln snapshot inspect`: the metadata of a snapshot.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use clap::Args;
use kiln_api::Snapshot;
use kiln_snapshot::{Description, ReadError, STATE_FILE, SnapshotStream, read_state};
use serde::Serialize;
use serde_json::Value;

use super::stream_file::{not_opened, open_stream};
use crate::Error;
use crate::failure::Failure;
use crate::output_format::write_document;

/// The arguments of `kiln snapshot inspect`.
#[derive(Debug, Args)]
#[command(after_help = "\
Example:
  kiln snapshot inspect web.snapshot | jq .spec.disks")]
pub(super) struct Inspect {
    /// Directory of the snapshot, a file with a stream, or - for a stream on standard input.
    #[arg(value_name = "SNAPSHOT")]
    snapshot: PathBuf,
}

/// The metadata of a snapshot and of its VM.
#[derive(Debug, Serialize)]
struct InspectedSnapshot {
    /// The metadata of the snapshot.
    #[serde(flatten)]
    snapshot: Snapshot,
    /// The spec of the VM.
    spec: Value,
}

impl Inspect {
    /// Prints the metadata. This does not parse the machine state, so it also works for snapshots
    /// that this host cannot restore.
    pub(super) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let (description, mut state) = read(&self.snapshot)?;
        let inspected = InspectedSnapshot {
            snapshot: Snapshot::from(&description),
            spec: state["spec"].take(),
        };
        Ok(write_document(output, &inspected)?)
    }
}

/// Reads the state from a snapshot directory or stream.
pub(super) fn read(snapshot: &Path) -> Result<(Description, Value), Failure> {
    if !snapshot.is_dir() {
        let stream = SnapshotStream::open(open_stream(snapshot)?)?;
        return read_state(stream.state()).map_err(|error| not_read(snapshot, &error));
    }
    let path = snapshot.join(STATE_FILE);
    let file = File::open(&path).map_err(|error| not_opened(&path, &error))?;
    read_state(file).map_err(|error| not_read(&path, &error))
}

/// Returns the failure for an invalid state.
fn not_read(path: &Path, error: &ReadError) -> Failure {
    Failure {
        code: error.code(),
        detail: format!("cannot read {}: {error}", path.display()),
        fix: None,
    }
}
