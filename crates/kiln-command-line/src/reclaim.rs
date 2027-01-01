//! `kiln reclaim`: returns the free memory of a guest to the host.

use std::io::Write;

use clap::Args;

use crate::Error;
use crate::named_vm::NamedVm;

/// The arguments of `kiln reclaim`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln reclaim web
  kiln snapshot create web /srv/snapshots/web

A guest with a balloon also returns free memory automatically, but only after some seconds and in
large blocks. This command reclaims free memory immediately, for example before a snapshot, a fork
or an idle period, and prints the amount of host memory that it freed. The guest is paused while the
host discards the memory. If the guest kernel lacks free page hinting, the command reclaims nothing
and prints 0B.")]
pub(crate) struct Reclaim {
    /// Name of the VM, a unique prefix of it, its URL, or the path of its API socket. The VM must
    /// be running, and its spec must have a `balloon`.
    #[arg(value_name = "VM")]
    name: String,
}

impl Reclaim {
    /// Reclaims the memory, and prints its size.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let size = NamedVm::find(&self.name)?.client().reclaim_memory()?;
        writeln!(output, "{size}")?;
        Ok(())
    }
}
