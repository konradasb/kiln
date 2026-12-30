//! `kiln snapshot`: creates, restores and manages snapshots.
//!
//! Snapshots require Linux. On another system, the command can only save a remote VM.

mod cpu_requirements;
mod create;
mod inspect;
mod merge;
mod progress_line;
mod receive;
mod record;
mod restore;
mod source;
mod stream_file;

use std::fs;
use std::io::Write;
use std::path::Path;

use clap::{Args, Subcommand};

use crate::Error;
use create::Create;
use inspect::Inspect;
use merge::Merge;
pub(crate) use progress_line::ProgressLine;
use receive::Receive;
use record::Record;
use restore::Restore;
pub(crate) use source::{Contents, SnapshotSource};
pub(crate) use stream_file::STANDARD_STREAM;

/// The arguments of `kiln snapshot`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln snapshot create web web.snapshot
  kiln rm --force web && kiln snapshot restore web.snapshot")]
pub(crate) struct Snapshots {
    /// The subcommand.
    #[command(subcommand)]
    command: Command,
}

/// The subcommands of `kiln snapshot`.
#[derive(Debug, Subcommand)]
enum Command {
    /// Save the state of a VM. The guest runs meanwhile, except for a short pause.
    Create(Create),
    /// Restore a snapshot as a new background VM.
    Restore(Box<Restore>),
    /// Store a snapshot stream as a directory.
    Receive(Receive),
    /// Record the working set of a restored VM, to speed up later restores.
    Record(Record),
    /// Merge a chain of incremental snapshots.
    Merge(Merge),
    /// Print the metadata of a snapshot, its requirements for the CPU of a host, and its spec.
    Inspect(Inspect),
}

impl Snapshots {
    /// Runs the subcommand.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        match &self.command {
            Command::Create(create) => create.run(output),
            Command::Restore(restore) => restore.run(output),
            Command::Receive(receive) => receive.run(output),
            Command::Record(record) => record.run(output),
            Command::Merge(merge) => merge.run(output),
            Command::Inspect(inspect) => inspect.run(output),
        }
    }
}

/// Removes a new snapshot without all its files. Otherwise, the user could mistake it for a
/// complete one, and could not repeat the command.
fn remove_incomplete(directory: &Path) {
    if let Err(error) = fs::remove_dir_all(directory) {
        log::warn!("cannot remove {}: {error}", directory.display());
    }
}
