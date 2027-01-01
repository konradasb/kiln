//! `kiln stop`: shuts VMs down gracefully, and kills them after a time limit.

use std::thread;
use std::time::{Duration, Instant};

use clap::Args;
use kiln_api::VmState;
use kiln_error_codes::ErrorCode;

use crate::Error;
use crate::change_state::Names;
use crate::diagnostics::tell;
use crate::failure::Failure;
use crate::named_vm::NamedVm;

/// The interval between checks whether a VM has stopped.
const INTERVAL: Duration = Duration::from_millis(20);

/// The interval at which a request to shut down is repeated until the guest has stopped. While a
/// guest boots, nothing in it listens to the power button, and the request is lost. A guest that is
/// already shutting down ignores the button.
pub(crate) const REPEAT_INTERVAL: Duration = Duration::from_secs(1);

/// The arguments of `kiln stop`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln stop web database
  kiln stop --timeout 60 database
  kiln stop --force web

Kiln presses the ACPI power button of all VMs, and then waits for them in parallel. It presses the
button again each second, because a guest that is still booting ignores it. A paused VM must be
resumed first, or stopped with --force.")]
pub(crate) struct Stop {
    /// The VMs.
    #[command(flatten)]
    names: Names,
    /// Time limit for the graceful shutdown, in seconds [default: `lifecycle.shutdown_timeout_ms`
    /// of each VM, which is 10 s by default]. Kiln then kills the VMs that still run.
    #[arg(short, long, value_name = "SECONDS")]
    timeout: Option<u32>,
    /// Kill the VMs immediately, without a graceful shutdown.
    #[arg(short, long, conflicts_with = "timeout")]
    force: bool,
}

impl Stop {
    /// Stops the VMs.
    pub(crate) fn run(&self) -> Result<(), Error> {
        if self.force {
            return self.names.for_each(|vm| vm.client().stop());
        }
        let timeout = self.timeout.map(u64::from).map(Duration::from_secs);
        // A VM that does not respond must not delay the requests to the others.
        self.names.for_each_at_once(|vm| shut_down(vm, timeout))
    }
}

/// Shuts a VM down, and kills it after a time limit. Without a `timeout`, the limit is that in the
/// spec of the VM.
fn shut_down(vm: &NamedVm, timeout: Option<Duration>) -> Result<(), Failure> {
    let timeout = ask_to_stop(vm, timeout)?;
    // A busy process accepts the request late, and its guest must not lose this time.
    let started = Instant::now();
    let mut requested = started;
    while !vm.has_stopped() {
        if started.elapsed() >= timeout {
            return kill(vm, timeout);
        }
        if requested.elapsed() >= REPEAT_INTERVAL {
            requested = Instant::now();
            if let Err(failure) = vm.client().shut_down() {
                log::debug!("cannot repeat the request: {}", failure.detail);
            }
        }
        thread::sleep(INTERVAL);
    }
    Ok(())
}

/// Kills a VM whose guest did not shut down in time.
fn kill(vm: &NamedVm, timeout: Duration) -> Result<(), Failure> {
    let seconds = timeout.as_secs_f64();
    let late = format!("`{}` did not shut down within {seconds} s", vm.label());
    vm.client().stop().map_err(|failure| Failure {
        detail: format!("{late}, and was not killed: {}", failure.detail),
        ..failure
    })?;
    tell(format_args!("{late}, and was killed"));
    Ok(())
}

/// Requests the shutdown of a guest, if it is running. Returns the time limit, which is that in the
/// spec of the VM without a `timeout`.
fn ask_to_stop(vm: &NamedVm, timeout: Option<Duration>) -> Result<Duration, Failure> {
    let description = vm.vm()?;
    let timeout = match (timeout, vm) {
        (Some(timeout), _) => timeout,
        // The process of the VM could prolong its own life.
        (None, NamedVm::Background(vm)) => {
            let recorded = vm.directory().read_vm()?;
            recorded.spec.lifecycle.shutdown_timeout()
        }
        (None, NamedVm::AtSocket(_) | NamedVm::Remote(_)) => {
            description.spec.lifecycle.shutdown_timeout()
        }
    };
    match description.state {
        // The guest has not started, so no data can be lost.
        VmState::Created => vm.client().stop(),
        VmState::Paused => {
            vm.check_migration_finished(description.state)?;
            let name = vm.label();
            Err(Failure {
                code: ErrorCode::StateNotAllowed,
                detail: format!("`{name}` is paused, so its guest cannot shut down"),
                fix: Some(format!(
                    "resume it with `kiln resume {name}`, or use `--force`"
                )),
            })
        }
        VmState::Running | VmState::Stopped => vm.client().shut_down(),
    }?;
    Ok(timeout)
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;

    use kiln_api::Vm;
    use kiln_sdk::Client;
    use kiln_test_files::TestDirectory;
    use serde_json::json;

    use super::*;
    use crate::background::BackgroundVm;
    use crate::background::tests::running_vm;
    use crate::runtime_directory::RuntimeDirectory;
    use crate::vm_client::VmClient;

    /// Returns the description of a running VM with this time limit for a shutdown.
    fn vm_with_timeout(shutdown_timeout_ms: u32) -> Vm {
        let lifecycle = json!({ "shutdown_timeout_ms": shutdown_timeout_ms });
        running_vm(serde_json::from_value(json!({ "lifecycle": lifecycle })).unwrap())
    }

    /// Serves this VM until it has received a request for which `ends` is true, and returns the
    /// requests. The first response takes some time.
    fn serve(listener: &UnixListener, mut vm: Vm, ends: impl Fn(&[String]) -> bool) -> Vec<String> {
        let mut requests = Vec::new();
        while vm.state != VmState::Stopped {
            let (stream, _) = listener.accept().unwrap();
            let mut lines = BufReader::new(&stream).lines().map(Result::unwrap);
            let request = lines.next().unwrap();
            while lines.next().is_some_and(|line| !line.is_empty()) {}
            if requests.is_empty() {
                thread::sleep(Duration::from_millis(700));
            }
            requests.push(request);
            if ends(&requests) {
                vm.state = VmState::Stopped;
            }
            let document = serde_json::to_string(&vm).unwrap();
            let length = document.len();
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n");
            (&stream).write_all((head + &document).as_bytes()).unwrap();
        }
        requests
    }

    /// The process needs longer for its first response than the guest has for its shutdown.
    #[test]
    fn a_busy_process_does_not_shorten_the_shutdown() {
        let files = TestDirectory::new("busy-process");
        let path = files.join("api");
        let listener = UnixListener::bind(&path).unwrap();
        let server = thread::spawn(move || {
            let requests = |requests: &[String]| requests.len() == 4;
            serve(&listener, vm_with_timeout(600), requests)
        });
        let client = VmClient::new(Client::new(&path), "web".into(), "web".into());
        shut_down(&NamedVm::Remote(client), None).unwrap();
        let requests = server.join().unwrap();
        assert!(requests[1].contains("shutdown"), "{requests:?}");
        // The others only ask for the state.
        let mut others = requests[2..].iter();
        assert!(others.all(|line| line.starts_with("GET")), "{requests:?}");
    }

    #[test]
    fn the_process_of_a_vm_cannot_prolong_the_shutdown() {
        let files = TestDirectory::new("prolonged-shutdown");
        let directory = RuntimeDirectory::at(files.to_path_buf()).vm("web");
        let claim = directory.clone().claim().unwrap();
        directory.write_vm(&vm_with_timeout(1500)).unwrap();
        let listener = UnixListener::bind(directory.api_socket()).unwrap();
        let server = thread::spawn(move || {
            let is_killed = |requests: &[String]| requests.last().unwrap().contains("/stop");
            serve(&listener, vm_with_timeout(u32::MAX), is_killed)
        });
        let vm = NamedVm::Background(BackgroundVm::new(directory));
        shut_down(&vm, None).unwrap();
        let requests = server.join().unwrap();
        let requested = requests.iter().filter(|line| line.contains("/shutdown"));
        assert_eq!(requested.count(), 2, "{requests:?}");
        drop(claim);
    }
}
