//! `kiln metrics`: metrics of VMs in the Prometheus text format.

use std::io::Write;
use std::path::PathBuf;
use std::str::FromStr;

use clap::Args;
use kiln_api::{StopReason, VmState};
use kiln_error_codes::ErrorCode;
use kiln_metrics::{Document, merge};
use kiln_sdk::Client;
use kiln_spec::check_name;

use crate::Error;
use crate::background::BackgroundVm;
use crate::command_trace;
use crate::concurrent_operations::for_all;
use crate::diagnostics::tell;
use crate::failure::Failure;
use crate::named_vm::NamedVm;
use crate::state_metrics::{document_of_unresponsive, document_without_process, with_response};
use crate::terminal_text::escape;
use crate::vm_client::VmClient;

/// The arguments of `kiln metrics`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln metrics
  kiln metrics web | grep kiln_disk_bytes_total
  kiln metrics --socket web=/srv/kiln/web/run/api.sock

Prometheus cannot scrape Unix sockets. Write the output to a file for the textfile collector of the
node exporter, or use `kiln expose`. docs/metrics.md describes both.")]
pub(crate) struct ShowMetrics {
    /// API socket of `kiln serve` or `kiln jail`, and the name of its VM. The output contains this
    /// VM in addition to the others. Can be repeated.
    #[arg(long = "socket", value_name = "NAME=PATH")]
    sockets: Vec<NamedSocket>,
    /// Names of the VMs, unique prefixes of them, their URLs, or the paths of their API sockets
    /// [default: all VMs of the current user].
    #[arg(value_name = "VM")]
    names: Vec<String>,
}

/// The API socket of a VM outside the runtime directory.
///
/// The name is not read from the process, which a guest may have compromised. The process could
/// otherwise claim to be another VM.
#[derive(Clone, Debug, Eq, PartialEq)]
struct NamedSocket {
    /// The name of the VM.
    name: String,
    /// The path of the socket.
    path: PathBuf,
}

impl FromStr for NamedSocket {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let (name, path) = text
            .split_once('=')
            .filter(|(_, path)| !path.is_empty())
            .ok_or("expected the name of the VM and a path, such as web=/run/web.sock")?;
        check_name(name).map_err(|error| error.to_string())?;
        Ok(Self {
            name: name.to_owned(),
            path: PathBuf::from(path),
        })
    }
}

/// The metrics that a process has returned.
struct Metrics {
    /// The only VM that the process may describe, or `None` if it may be a gateway to several VMs.
    vm: Option<String>,
    /// The document.
    text: String,
}

impl ShowMetrics {
    /// Prints one document with the metrics of all requested VMs. Each group of VMs is asked at the
    /// same time, so several unresponsive ones delay it as long as one.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let mut documents = Vec::new();
        let mut failures = Vec::new();
        if self.names.is_empty() {
            let answers = BackgroundVm::with_answers(BackgroundVm::all()?, Metrics::of_each);
            documents.extend(answers.into_iter().map(|(_, metrics)| metrics));
        }
        let answers = for_all(&self.names, |name| match NamedVm::find(name)? {
            NamedVm::Background(vm) => Metrics::of_background(&vm),
            NamedVm::AtSocket(client) => {
                let text = client.metrics()?;
                Ok(Metrics::of(
                    client.name(),
                    with_response(client.name(), &text),
                ))
            }
            NamedVm::Remote(client) => client.metrics().map(|text| Metrics { vm: None, text }),
        });
        for (name, answer) in self.names.iter().zip(answers) {
            match answer {
                Ok(metrics) => documents.push(metrics),
                Err(failure) => failures.push(Failure::about(failure, name)),
            }
        }
        let answers = for_all(&self.sockets, Metrics::of_socket);
        documents.extend(answers.into_iter().flatten());
        let written = output.write_all(merged(&documents).as_bytes());
        Error::unless_empty(failures)?;
        Ok(written?)
    }
}

impl Metrics {
    /// Returns the metrics of a VM.
    fn of(name: &str, text: String) -> Self {
        Self {
            vm: Some(name.to_owned()),
            text,
        }
    }

    /// Requests the metrics of a background VM.
    fn of_background(vm: &BackgroundVm) -> Result<Self, Failure> {
        let name = vm.directory().name();
        Ok(Self::of(name, vm.metrics()?))
    }

    /// Requests the metrics of one of all background VMs. The metrics of a process that does not
    /// respond show this.
    fn of_each(vm: &BackgroundVm) -> Result<Self, Failure> {
        Self::of_background(vm).or_else(|failure| {
            if vm.exists() {
                Ok(Self::of_unresponsive(vm.directory().name(), &failure))
            } else {
                Err(failure)
            }
        })
    }

    /// Requests the metrics of the VM at a socket. Returns nothing if the process has removed the
    /// socket at its end, or has no VM yet.
    fn of_socket(socket: &NamedSocket) -> Option<Self> {
        let NamedSocket { name, path } = socket;
        let client = command_trace::continued_by(Client::new(path.clone()));
        let text = match VmClient::new(client, name.clone(), name.clone()).metrics() {
            Ok(text) if text.is_empty() => return None,
            Ok(text) => text,
            Err(failure) if failure.code == ErrorCode::ProcessGone => {
                // A killed process cannot remove its socket.
                let failed = Some(StopReason::Failed);
                let text = document_without_process(name, VmState::Stopped, failed);
                return path.exists().then(|| Self::of(name, text));
            }
            Err(failure) => return Some(Self::of_unresponsive(name, &failure)),
        };
        if !text.contains(&format!("{{vm=\"{name}\"")) {
            tell(format_args!(
                "warning: the VM at {} does not have the name `{name}`, so its metrics are missing",
                path.display()
            ));
        }
        Some(Self::of(name, with_response(name, &text)))
    }

    /// Reports a process that exists but has not returned its metrics.
    fn of_unresponsive(name: &str, failure: &Failure) -> Self {
        tell(format_args!("warning: `{name}`: {}", failure.detail));
        Self::of(name, document_of_unresponsive(name))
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
    use std::path::Path;
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use kiln_spec::VmSpec;
    use kiln_test_files::TestDirectory;

    use super::*;
    use crate::background::tests::running_vm;
    use crate::runtime_directory::RuntimeDirectory;

    /// The metrics of the VM `web` from its process.
    const OWN: &str = "# TYPE kiln_vm_vcpus gauge\nkiln_vm_vcpus{vm=\"web\"} 1\n";

    /// Starts a process that answers the next request at a socket with these metrics. Without
    /// metrics, it closes the connections of the request and of its repetition.
    fn answer_at(socket: &Path, metrics: Option<String>) -> JoinHandle<()> {
        let listener = UnixListener::bind(socket).unwrap();
        thread::spawn(move || {
            let (mut connection, _) = listener.accept().unwrap();
            connection.read_exact(&mut [0]).unwrap();
            let Some(body) = metrics else {
                drop(connection);
                listener.accept().unwrap().0.read_exact(&mut [0]).unwrap();
                return;
            };
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
            connection.write_all((head + &body).as_bytes()).unwrap();
            let _ = connection.read_to_end(&mut Vec::new());
        })
    }

    /// Returns the samples in the metrics, without the descriptions.
    fn samples(metrics: Metrics) -> Vec<String> {
        let text = merged(&[metrics]);
        let samples = text.lines().filter(|line| !line.starts_with('#'));
        samples.map(str::to_owned).collect()
    }

    /// Returns the sample that shows whether the process of the VM `web` has responded.
    fn responding(value: u8) -> String {
        format!("kiln_vm_process_responding{{vm=\"web\"}} {value}")
    }

    #[test]
    fn a_background_vm_cannot_describe_another_vm() {
        let files = TestDirectory::new("metrics");
        let directory = RuntimeDirectory::at(files.join("runtime")).vm("web");
        let claim = directory.clone().claim().unwrap();
        let claimed = "kiln_vm_process_responding{vm=\"web\"} 7\n";
        let body = format!("{OWN}kiln_vm_vcpus{{vm=\"other\"}} 1\n{claimed}");
        let process = answer_at(&directory.api_socket(), Some(body));
        let vm = BackgroundVm::new(directory);
        let metrics = Metrics::of_background(&vm).unwrap();
        assert!(metrics.text.contains("other"));
        let expected = [&*responding(1), "kiln_vm_vcpus{vm=\"web\"} 1"];
        assert_eq!(samples(metrics), expected);
        drop(vm);
        process.join().unwrap();
        drop(claim);
    }

    #[test]
    fn a_process_without_an_answer_is_in_the_metrics_of_all_vms() {
        let files = TestDirectory::new("silent");
        let directory = RuntimeDirectory::at(files.join("runtime")).vm("web");
        let claim = directory.clone().claim().unwrap();
        directory.write_vm(&running_vm(VmSpec::default())).unwrap();
        let process = answer_at(&directory.api_socket(), None);
        let metrics = Metrics::of_each(&BackgroundVm::new(directory)).unwrap();
        assert_eq!(samples(metrics), [responding(0)]);
        process.join().unwrap();
        drop(claim);
    }

    #[test]
    fn a_process_that_does_not_respond_delays_the_metrics_for_a_short_time() {
        let files = TestDirectory::new("slow-metrics");
        let path = files.join("api.sock");
        // The kernel accepts the connection, and nothing reads the request.
        let _process = UnixListener::bind(&path).unwrap();
        let name = "web".to_owned();
        let started = Instant::now();
        let metrics = Metrics::of_socket(&NamedSocket { name, path }).unwrap();
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(samples(metrics), [responding(0)]);
    }

    #[test]
    fn a_socket_shows_the_end_of_its_process() {
        let files = TestDirectory::new("metrics-socket");
        let path = files.join("api.sock");
        let socket = NamedSocket {
            name: "web".to_owned(),
            path: path.clone(),
        };
        let current = || {
            let metrics = Metrics::of_socket(&socket)?;
            let samples = samples(metrics).into_iter();
            Some(
                samples
                    .filter(|line| !line.ends_with("\"} 0") || line.contains("responding"))
                    .collect::<Vec<_>>(),
            )
        };
        // A process that ends by itself removes its socket.
        assert_eq!(current(), None);
        for (answer, expected) in [
            (
                Some(OWN.to_owned()),
                Some(vec![
                    responding(1),
                    "kiln_vm_vcpus{vm=\"web\"} 1".to_owned(),
                ]),
            ),
            (None, Some(vec![responding(0)])),
            // The process has no VM yet.
            (Some(String::new()), None),
        ] {
            let process = answer_at(&path, answer);
            assert_eq!(current(), expected);
            process.join().unwrap();
            std::fs::remove_file(&path).unwrap();
        }
        drop(UnixListener::bind(&path).unwrap());
        let killed = [
            "kiln_vm_state{vm=\"web\",state=\"stopped\"} 1",
            "kiln_vm_stop_reason{vm=\"web\",reason=\"failed\"} 1",
        ];
        assert_eq!(current().unwrap(), killed);
    }

    #[test]
    fn a_socket_needs_a_valid_name() {
        let socket: NamedSocket = "web=/run/a=b.sock".parse().unwrap();
        assert_eq!(
            (&*socket.name, &*socket.path),
            ("web", Path::new("/run/a=b.sock"))
        );
        for text in ["", "web", "web=", "=/run/web.sock", "a b=/run/web.sock"] {
            assert!(text.parse::<NamedSocket>().is_err(), "{text}");
        }
    }
}
