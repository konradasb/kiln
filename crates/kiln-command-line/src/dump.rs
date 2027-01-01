//! `kiln dump`: writes a crash dump of a guest.

use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};

use clap::Args;
use kiln_error_codes::ErrorCode;

use crate::Error;
use crate::deferred_signals::DeferredSignals;
use crate::diagnostics::tell;
use crate::failure::Failure;
use crate::named_vm::NamedVm;
use crate::snapshot::{ProgressLine, STANDARD_STREAM};

/// The arguments of `kiln dump`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln dump web web.core
  crash vmlinux web.core
  drgn -c web.core
  kiln dump web - | zstd > web.core.zst

The dump is an ELF core file with the memory of the guest and the registers of its vCPUs. It
contains all secrets in this memory, so protect the file. The debuggers `crash` and `drgn` also need
the kernel of the guest with its debug information.

The guest runs while its memory is copied, except for a short pause. The dump is of the moment of
that pause. Unused memory takes no disk space.

To cancel the dump, press Ctrl-C or send SIGTERM. The command then removes the incomplete file.

With - as the file, the command writes the dump to standard output. The VM is paused until the
reader has consumed the dump.

To write a dump when the kernel of the guest panics, set `lifecycle.panic_dump` in the spec.")]
pub(crate) struct DumpMemory {
    /// Name of the VM, a unique prefix of it, its URL, or the path of its API socket.
    #[arg(value_name = "VM")]
    name: String,
    /// New file for the dump, or - for standard output.
    #[arg(value_name = "FILE")]
    file: PathBuf,
}

impl DumpMemory {
    /// Writes the dump.
    pub(crate) fn run(&self) -> Result<(), Error> {
        let vm = NamedVm::find(&self.name)?;
        let dump = if self.file == Path::new(STANDARD_STREAM) {
            let output = io::stdout();
            if output.is_terminal() {
                return Err(Error::Failure(Failure {
                    code: ErrorCode::InvalidValue,
                    detail: "a crash dump cannot be written to a terminal".to_owned(),
                    fix: Some("redirect standard output to a file or a pipe".to_owned()),
                }));
            }
            let _progress = ProgressLine::show(vm.client());
            vm.client().dump_to_stream(&output)?
        } else {
            let signals = DeferredSignals::block()?;
            let client = vm.client().cancelled_by(signals.file()?);
            let _progress = ProgressLine::show(&client);
            client.dump(&self.file)?
        };
        if dump.kernel.is_none() {
            tell(format_args!(
                "warning: the memory of the guest has no description of a Linux kernel \
                 (VMCOREINFO), so debuggers may not recognise the dump"
            ));
        }
        Ok(())
    }
}
