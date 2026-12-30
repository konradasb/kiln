//! `kiln snapshot merge`: merges a chain of incremental snapshots into one.

use std::io::Write;
use std::path::PathBuf;

use clap::Args;
use kiln_vmm::merge_snapshots;

use super::inspect::read;
use super::remove_incomplete;
use crate::Error;
use crate::deferred_signals::DeferredSignals;
use crate::failure::Failure;
use crate::image_vm::copy_saved_initramfs;

/// The arguments of `kiln snapshot merge`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln snapshot merge --output full --parent monday --parent tuesday wednesday
  kiln snapshot merge --output changes --since monday --parent tuesday wednesday

An incremental snapshot requires all its ancestors. This command merges the chain into a new full
snapshot. With --since, the new snapshot is incremental instead: it contains only the changes since
that ancestor, and has it as its parent.

The new snapshot replaces the last one, `wednesday` in the examples. It has the same ID, which the
command prints, so it can also replace `wednesday` as the parent of later snapshots.

If Ctrl-C interrupts the command, no directory remains.

The command does not change the old snapshots. Remove them once no running VM was restored from
them, and no other snapshot depends on them.")]
pub(super) struct Merge {
    /// New directory for the merged snapshot.
    #[arg(long, short, value_name = "DIRECTORY")]
    output: PathBuf,
    /// Directory of an ancestor of the last snapshot. Can be repeated, in any order.
    #[arg(long = "parent", value_name = "DIRECTORY")]
    parents: Vec<PathBuf>,
    /// Merge only the changes since the snapshot in this directory.
    #[arg(long, value_name = "DIRECTORY")]
    since: Option<PathBuf>,
    /// Directory of the last snapshot.
    #[arg(value_name = "DIRECTORY")]
    directory: PathBuf,
}

impl Merge {
    /// Merges the snapshots, and prints the ID of the new one.
    pub(super) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let since = self.since.as_deref().map(read).transpose();
        let since = since?;
        let since = since.map(|(description, _)| description.id);
        let signals = DeferredSignals::block()?;
        let is_wanted = || signals.are_absent();
        let merged = merge_snapshots(
            &self.directory,
            &self.parents,
            since,
            &self.output,
            is_wanted,
        );
        let merged = merged.map_err(Failure::from)?;
        copy_saved_initramfs(&self.directory, &self.output)
            .inspect_err(|_| remove_incomplete(&self.output))?;
        writeln!(output, "{}", merged.id)?;
        Ok(())
    }
}
