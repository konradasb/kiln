//! `kiln disk`: operations on the files of disks.

mod images;

use std::io::Write;
use std::path::{PathBuf, absolute};

use clap::{Args, Subcommand};
use kiln_vmm::merge_layers;

use crate::Error;
use crate::background::BackgroundVm;
use crate::deferred_signals::DeferredSignals;
use crate::failure::{Failure, host_failure};
use crate::vm_at_socket;
use images::{Convert, Inspect};

/// The arguments of `kiln disk`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln disk merge --output warm.overlay first.overlay second.overlay
  kiln disk merge --output warm.overlay --vm web
  kiln disk convert debian.qcow2 debian.img --from qcow2
  kiln disk inspect debian.qcow2")]
pub(crate) struct Disks {
    /// The subcommand.
    #[command(subcommand)]
    command: Command,
}

/// The subcommands of `kiln disk`.
#[derive(Debug, Subcommand)]
enum Command {
    /// Merge several overlay layers into one.
    Merge(Merge),
    /// Convert an image to a raw image.
    Convert(Convert),
    /// Print the format, the size and the referenced files of an image.
    Inspect(Inspect),
}

impl Disks {
    /// Runs the subcommand.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        match &self.command {
            Command::Merge(merge) => merge.run(),
            Command::Convert(convert) => convert.run(),
            Command::Inspect(inspect) => inspect.run(output),
        }
    }
}

/// The arguments of `kiln disk merge`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln disk merge --output warm.overlay first.overlay second.overlay
  kiln disk merge --output warm.overlay --vm web
  kiln disk merge --output warm.overlay --vm web --disk data

Each fork of a VM adds an entry to the `layers` of its disks: a read-only overlay. A disk can have
at most 16 layers. This command merges consecutive layers into a new file, which can replace them in
the spec of each VM that uses them.

With `--vm`, the command merges all layers of a disk of this VM, and the VM then uses the new file.
The guest continues to run during the merge, and is paused only for the replacement.

A temporary overlay becomes a layer without a path. If the VM is running, the command merges such
layers too. Keep the new file, which is then in the spec of the VM: if the VM is stopped and started
again, its disk has the content of this file. During the merge, the VM cannot be forked or saved.

If Ctrl-C interrupts the merge, no new file remains.

The command does not change the old layers, and VMs can use them during the merge. Remove the old
layers once no spec and no snapshot refers to them.")]
struct Merge {
    /// File for the merged layer. It must not exist.
    #[arg(long, short, value_name = "FILE")]
    output: PathBuf,
    /// Merge the layers of this VM: its name, or a unique prefix of it.
    #[arg(long, value_name = "VM", conflicts_with = "layers")]
    vm: Option<String>,
    /// ID of the disk. Not necessary if only one disk of the VM has several layers or a temporary
    /// overlay.
    #[arg(long, value_name = "ID", requires = "vm")]
    disk: Option<String>,
    /// Consecutive layers, in the order of the spec.
    #[arg(required_unless_present = "vm", value_name = "LAYER")]
    layers: Vec<PathBuf>,
}

impl Merge {
    /// Merges the layers.
    fn run(&self) -> Result<(), Error> {
        let signals = DeferredSignals::block()?;
        if let Some(name) = &self.vm {
            vm_at_socket::refuse(
                name,
                "merge the files of the layers without `--vm`, and replace them with the request \
                 `PUT /v1/vms/NAME/disks/ID/merged-layer`",
            )?;
            let vm = BackgroundVm::named(name)?;
            // The spec of the VM requires an absolute path.
            let output = absolute(&self.output)
                .map_err(|error| host_failure("to determine the current directory", &error))?;
            vm.merge_disk_layers(self.disk.as_deref(), &output, &signals)?;
            return Ok(());
        }
        let merged = merge_layers(&self.layers, &self.output, || signals.are_absent());
        merged.map_err(|error| Failure {
            code: error.code(),
            detail: error.to_string(),
            fix: None,
        })?;
        Ok(())
    }
}
