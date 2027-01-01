//! `kiln inspect`: the state of a VM.

use std::io::Write;

use clap::Args;

use crate::Error;
use crate::named_vm::NamedVm;
use crate::output_format::write_document;

/// The arguments of `kiln inspect`.
#[derive(Debug, Args)]
#[command(after_help = "\
Example:
  kiln inspect web | jq .spec.memory.size")]
pub(crate) struct Inspect {
    /// Name of the VM, a unique prefix of it, its URL, or the path of its API socket.
    #[arg(value_name = "VM")]
    name: String,
}

impl Inspect {
    /// Prints the state and the spec of the VM as JSON.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        write_document(output, &NamedVm::find(&self.name)?.vm()?)?;
        Ok(())
    }
}
