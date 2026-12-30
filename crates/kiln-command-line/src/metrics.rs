//! `kiln metrics`: metrics of VMs in the Prometheus text format.

use std::io::Write;

use clap::Args;

use crate::Error;
use crate::background::BackgroundVm;
use crate::diagnostics::tell;
use crate::failure::Failure;
use crate::named_vm::NamedVm;
use crate::terminal_text::escape;

/// The arguments of `kiln metrics`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln metrics
  kiln metrics web | grep kiln_disk_bytes_total

Prometheus cannot scrape Unix sockets. Write the output to a file for the textfile collector of the
node exporter, or use `kiln expose`. docs/metrics.md describes both.")]
pub(crate) struct ShowMetrics {
    /// Names of the VMs, unique prefixes of them, or URLs of remote VMs [default: all VMs of the
    /// current user].
    #[arg(value_name = "VM")]
    names: Vec<String>,
}

impl ShowMetrics {
    /// Prints one document with the metrics of all requested VMs. An unresponsive VM does not
    /// affect the others.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let mut documents = Vec::new();
        let mut failures = Vec::new();
        if self.names.is_empty() {
            for vm in BackgroundVm::all()? {
                match vm.metrics() {
                    Ok(document) => documents.push(document),
                    // Another process may have removed the VM.
                    Err(_) if !vm.exists() => {}
                    Err(failure) => {
                        tell(format_args!(
                            "warning: `{}`: {}",
                            vm.client().label(),
                            failure.detail
                        ));
                    }
                }
            }
        }
        for name in &self.names {
            match NamedVm::find(name).and_then(|vm| vm.metrics()) {
                Ok(document) => documents.push(document),
                Err(failure) => failures.push(Failure::about(failure, name)),
            }
        }
        let merged = kiln_metrics::merge(documents.iter().map(String::as_str));
        // The text can be from a process that a guest has compromised.
        let written = output.write_all(escape(&merged).as_bytes());
        Error::unless_empty(failures)?;
        Ok(written?)
    }
}
