//! `kiln snapshot receive`: stores a snapshot stream as a directory.

use std::io::Write;
use std::path::{Path, PathBuf};

use clap::Args;
use kiln_snapshot::receive_snapshot;

use super::stream_file::{STANDARD_STREAM, open_stream};
use crate::Error;
use crate::deferred_signals::{DeferredSignals, InterruptibleInput};
use crate::failure::Failure;

/// The arguments of `kiln snapshot receive`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln snapshot receive web-1 < web.snapshot
  kiln snapshot create web - | ssh other kiln snapshot receive web-1

The command reads a stream from `kiln snapshot create` on standard input, and prints the ID of the
snapshot. The result is identical to a snapshot written directly to a directory. If the stream is
incomplete or damaged, or Ctrl-C interrupts the command, no directory remains.")]
pub(super) struct Receive {
    /// New directory for the snapshot.
    #[arg(value_name = "DIRECTORY")]
    directory: PathBuf,
}

impl Receive {
    /// Stores the stream, and prints the ID of the snapshot.
    pub(super) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let file = open_stream(Path::new(STANDARD_STREAM))?;
        let signals = &DeferredSignals::block()?;
        let input = InterruptibleInput { file, signals };
        let description = receive_snapshot(input, &self.directory).map_err(Failure::from)?;
        writeln!(output, "{}", description.id)?;
        Ok(())
    }
}
