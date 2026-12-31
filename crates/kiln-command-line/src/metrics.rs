//! `kiln metrics`: metrics of VMs in the Prometheus text format.

use std::io::Write;

use clap::Args;

use crate::Error;
use crate::background::BackgroundVm;
use crate::concurrent_operations::for_all;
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
    /// Prints one document with the metrics of all requested VMs. Unresponsive VMs delay it only
    /// once, by the time limit of a request.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let mut documents = Vec::new();
        let mut failures = Vec::new();
        if self.names.is_empty() {
            let answers = BackgroundVm::with_answers(BackgroundVm::all()?, BackgroundVm::metrics);
            documents.extend(answers.into_iter().map(|(_, document)| document));
        }
        let answers = for_all(&self.names, |name| {
            NamedVm::find(name).and_then(|vm| vm.metrics())
        });
        for (name, answer) in self.names.iter().zip(answers) {
            match answer {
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
