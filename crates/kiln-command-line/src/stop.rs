//! `kiln stop`: shuts VMs down gracefully, and kills them after a time limit.

use std::thread;
use std::time::{Duration, Instant};

use clap::Args;
use kiln_api::VmState;
use kiln_error_codes::ErrorCode;

use crate::Error;
use crate::change_state::Names;
use crate::concurrent_operations::for_all;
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
        let own_timeout = self.timeout.map(u64::from).map(Duration::from_secs);
        let (vms, mut failures) = self.names.try_each(|vm| ask_to_stop(vm, own_timeout));
        failures.extend(wait_until_stopped(vms));
        Error::unless_empty(failures)
    }
}

/// The time that a guest has for its shutdown.
#[derive(Clone, Copy, Debug)]
struct TimeLimit {
    /// The time at which the VM accepted the request. A busy process accepts it late, and its guest
    /// must not lose this time.
    requested: Instant,
    /// The duration.
    duration: Duration,
}

/// Waits until all VMs have stopped, and kills those whose time limit has passed. Returns the
/// failures.
fn wait_until_stopped(mut vms: Vec<(NamedVm, TimeLimit)>) -> Vec<Failure> {
    let mut failures = Vec::new();
    let mut requested = Instant::now();
    loop {
        vms.retain(|(vm, _)| !vm.has_stopped());
        let (overdue, others) = vms
            .into_iter()
            .partition::<Vec<_>, _>(|(_, limit)| limit.requested.elapsed() >= limit.duration);
        vms = others;
        failures.extend(
            for_all(&overdue, |(vm, limit)| kill(vm, limit.duration))
                .into_iter()
                .flatten(),
        );
        if vms.is_empty() {
            return failures;
        }
        if requested.elapsed() >= REPEAT_INTERVAL {
            requested = Instant::now();
            for_all(&vms, |(vm, _)| {
                if let Err(failure) = vm.client().shut_down() {
                    log::debug!("cannot repeat the request: {}", failure.detail);
                }
            });
        }
        thread::sleep(INTERVAL);
    }
}

/// Kills a VM whose guest did not shut down in time. Returns the failure.
fn kill(vm: &NamedVm, timeout: Duration) -> Option<Failure> {
    let name = vm.label();
    let seconds = timeout.as_secs_f64();
    tell(format_args!(
        "`{name}` did not shut down within {seconds} s, and was killed"
    ));
    let failure = vm.client().stop().err()?;
    Some(failure.about(name))
}

/// Requests the shutdown of a guest, if it is running. Without a `timeout`, the time limit is that
/// in the spec of the VM.
fn ask_to_stop(vm: &NamedVm, timeout: Option<Duration>) -> Result<TimeLimit, Failure> {
    let description = vm.vm()?;
    let result = match description.state {
        // The guest has not started, so no data can be lost.
        VmState::Created => vm.client().stop(),
        VmState::Paused => {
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
    };
    result.map(|()| TimeLimit {
        requested: Instant::now(),
        duration: timeout.unwrap_or_else(|| description.spec.lifecycle.shutdown_timeout()),
    })
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::{env, fs, process};

    use kiln_sdk::Client;

    use super::*;
    use crate::vm_client::VmClient;

    /// Serves a VM whose process needs longer for its first response than the guest has for its
    /// shutdown. The guest shuts down shortly after the request. Returns the requests.
    fn serve_busy_vm(listener: &UnixListener) -> Vec<String> {
        let mut requests = Vec::new();
        loop {
            let (stream, _) = listener.accept().unwrap();
            let mut lines = BufReader::new(&stream).lines().map(Result::unwrap);
            let request = lines.next().unwrap();
            while lines.next().is_some_and(|line| !line.is_empty()) {}
            if requests.is_empty() {
                thread::sleep(Duration::from_millis(700));
            }
            requests.push(request);
            let state = if requests.len() < 4 {
                "running"
            } else {
                "stopped"
            };
            let document = format!(
                r#"{{"name":"web","state":"{state}","process":{{"id":1}},
                    "spec":{{"lifecycle":{{"shutdown_timeout_ms":600}}}}}}"#
            );
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                document.len()
            );
            (&stream).write_all((head + &document).as_bytes()).unwrap();
            if state == "stopped" {
                return requests;
            }
        }
    }

    #[test]
    fn a_busy_process_does_not_shorten_the_shutdown() {
        let path = env::temp_dir().join(format!("kiln-stop-{}", process::id()));
        let listener = UnixListener::bind(&path).unwrap();
        let server = thread::spawn(move || serve_busy_vm(&listener));
        let client = VmClient::new(Client::new(&path), "web".into(), "web".into());
        let vm = NamedVm::Remote(client);
        let limit = ask_to_stop(&vm, None).unwrap();
        assert!(wait_until_stopped(vec![(vm, limit)]).is_empty());
        fs::remove_file(path).unwrap();
        let requests = server.join().unwrap();
        assert!(requests[1].contains("shutdown"), "{requests:?}");
        // The others only ask for the state.
        assert!(
            requests[2..].iter().all(|line| line.starts_with("GET")),
            "{requests:?}"
        );
    }
}
