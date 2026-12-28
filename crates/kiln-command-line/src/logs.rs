//! `kiln logs`: the output of a VM.

#[cfg(target_os = "linux")]
mod local;

use std::io::Write;

use clap::Args;

use crate::Error;
use crate::background::BackgroundVm;
use crate::host_vm;
use crate::on_host::replace_process;

/// The arguments of `kiln logs`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln logs web
  kiln logs --follow web
  kiln logs --kiln web      # Kiln's own messages, such as the cause of a failure
  kiln logs fra1/web        # a VM of a host in `kiln host ls`

The guest's output is printed unfiltered, including terminal escape sequences.")]
pub(crate) struct Logs {
    /// Name of the VM, a unique prefix of it, or HOST/VM.
    #[arg(value_name = "VM")]
    name: String,
    /// Follow the log until the VM stops.
    #[arg(short, long)]
    follow: bool,
    /// Print Kiln's messages instead of the guest's output.
    #[arg(long)]
    kiln: bool,
}

impl Logs {
    /// Prints the log.
    #[cfg_attr(
        not(target_os = "linux"),
        expect(unused_variables, reason = "no VM on this system has a log")
    )]
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        if let Some((host_name, name)) = host_vm::split(&self.name) {
            // The log is a file of the host, which the API does not transfer.
            let host = host_vm::host(host_name)?;
            return Err(replace_process(&host, self.arguments_for(name)).into());
        }
        let vm = BackgroundVm::named(&self.name)?;
        #[cfg(target_os = "linux")]
        return self.print(vm, output);
        #[cfg(not(target_os = "linux"))]
        vm.into_never()
    }

    /// Returns the arguments of `kiln` for the same log of a VM with this name.
    fn arguments_for<'name>(&self, name: &'name str) -> Vec<&'name str> {
        let mut arguments = vec!["logs"];
        arguments.extend(self.follow.then_some("--follow"));
        arguments.extend(self.kiln.then_some("--kiln"));
        arguments.extend(["--", name]);
        arguments
    }
}
