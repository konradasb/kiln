//! `kiln snapshot record`: records the working set of a restored VM.

use std::io::Write;
use std::path::PathBuf;

use clap::Args;

use crate::Error;
use crate::deferred_signals::DeferredSignals;
use crate::named_vm::NamedVm;
use crate::remote_vm;

/// The arguments of `kiln snapshot record`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln snapshot restore web.snapshot
  curl http://10.0.0.2/ && kiln snapshot record web web.snapshot
  kiln rm --force web && kiln snapshot restore web.snapshot

The command adds the file `working-set` to the snapshot. It lists the memory that the VM has used
since it was restored. Later restores of the snapshot prefetch this memory, so that the guest does
not wait for each page. The file affects only performance.

Record the working set right after the guest has finished its typical task. If the guest runs for
longer, later restores prefetch memory that they do not need. To record the working set again,
remove the file, and restore a VM without it.")]
pub(super) struct Record {
    /// Name of the VM, a unique prefix of it, or the path of its API socket. It must have been
    /// restored from this snapshot.
    #[arg(value_name = "VM")]
    name: String,
    /// Directory of the snapshot.
    #[arg(value_name = "DIRECTORY")]
    directory: PathBuf,
}

impl Record {
    /// Records the working set, and prints its size.
    pub(super) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let vm = NamedVm::find(&self.name)?;
        if let NamedVm::Remote(_) = vm {
            return Err(remote_vm::not_possible(&self.name).into());
        }
        let signals = DeferredSignals::block()?;
        let client = vm.client().cancelled_by(signals.file()?);
        let recorded = client.record_working_set(&self.directory)?;
        writeln!(
            output,
            "{} read, {} written",
            recorded.read_size, recorded.written_size
        )?;
        Ok(())
    }
}
