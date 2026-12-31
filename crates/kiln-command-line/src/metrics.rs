//! `kiln metrics`: metrics of VMs in the Prometheus text format.

use std::io::Write;

use clap::Args;
use kiln_metrics::{Document, merge};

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

/// The metrics that a process has returned.
struct Metrics {
    /// The only VM that the process may describe, or `None` if it may be a gateway to several VMs.
    vm: Option<String>,
    /// The document.
    text: String,
}

impl ShowMetrics {
    /// Prints one document with the metrics of all requested VMs. Unresponsive VMs delay it only
    /// once, by the time limit of a request.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let mut documents = Vec::new();
        let mut failures = Vec::new();
        if self.names.is_empty() {
            let answers = BackgroundVm::with_answers(BackgroundVm::all()?, Metrics::of_background);
            documents.extend(answers.into_iter().map(|(_, metrics)| metrics));
        }
        let answers = for_all(&self.names, |name| match NamedVm::find(name)? {
            NamedVm::Background(vm) => Metrics::of_background(&vm),
            NamedVm::Remote(client) => client.metrics().map(|text| Metrics { vm: None, text }),
        });
        for (name, answer) in self.names.iter().zip(answers) {
            match answer {
                Ok(metrics) => documents.push(metrics),
                Err(failure) => failures.push(Failure::about(failure, name)),
            }
        }
        let written = output.write_all(merged(&documents).as_bytes());
        Error::unless_empty(failures)?;
        Ok(written?)
    }
}

impl Metrics {
    /// Requests the metrics of a background VM.
    fn of_background(vm: &BackgroundVm) -> Result<Self, Failure> {
        Ok(Self {
            vm: Some(vm.directory().name().to_owned()),
            text: vm.metrics()?,
        })
    }
}

/// Merges the documents. They can be from processes that a guest has compromised.
fn merged(documents: &[Metrics]) -> String {
    let documents = documents.iter().map(|metrics| Document {
        text: &metrics.text,
        vm: metrics.vm.as_deref(),
    });
    escape(&merge(documents))
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::os::unix::net::UnixListener;
    use std::thread;

    use kiln_test_files::TestDirectory;

    use super::*;
    use crate::runtime_directory::RuntimeDirectory;

    #[test]
    fn a_background_vm_cannot_describe_another_vm() {
        let files = TestDirectory::new("metrics");
        let directory = RuntimeDirectory::at(files.join("runtime")).vm("web");
        let claim = directory.clone().claim().unwrap();
        let listener = UnixListener::bind(directory.api_socket()).unwrap();
        let own = "# TYPE kiln_vm_vcpus gauge\nkiln_vm_vcpus{vm=\"web\"} 1\n";
        let body = format!("{own}kiln_vm_vcpus{{vm=\"other\"}} 1\n");
        let process = thread::spawn(move || {
            let (mut connection, _) = listener.accept().unwrap();
            connection.read_exact(&mut [0]).unwrap();
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
            connection.write_all((head + &body).as_bytes()).unwrap();
            let _ = connection.read_to_end(&mut Vec::new());
        });
        let vm = BackgroundVm::new(directory);
        let metrics = Metrics::of_background(&vm).unwrap();
        assert!(metrics.text.contains("other"));
        assert_eq!(merged(&[metrics]), own);
        drop(vm);
        process.join().unwrap();
        drop(claim);
    }
}
