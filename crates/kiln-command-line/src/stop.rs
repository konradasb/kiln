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
button again each second, because a guest that is still booting ignores it.")]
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
        let mut command = vec!["stop"];
        if self.force {
            command.push("--force");
        }
        let timeout = self.timeout.map(|seconds| format!("--timeout={seconds}"));
        command.extend(timeout.as_deref());
        self.names
            .change_on_all_hosts(&command, |names| self.stop(names))
    }

    /// Stops VMs that this process can reach itself.
    fn stop(&self, names: &Names) -> Result<(), Error> {
        if self.force {
            return names.for_each(|vm| vm.client().stop());
        }
        let started = Instant::now();
        let (vms, mut failures) = names.try_each(ask_to_stop);
        let own_timeout = self.timeout.map(u64::from).map(Duration::from_secs);
        let vms = vms
            .into_iter()
            .map(|(vm, timeout_in_spec)| (vm, own_timeout.unwrap_or(timeout_in_spec)));
        failures.extend(wait_until_stopped(vms.collect(), started));
        Error::unless_empty(failures)
    }
}

/// Waits until all VMs have stopped. A VM is killed when its time limit has passed since `started`.
/// Returns the failures.
fn wait_until_stopped(mut vms: Vec<(NamedVm, Duration)>, started: Instant) -> Vec<Failure> {
    let mut failures = Vec::new();
    let mut requested = started;
    loop {
        vms.retain(|(vm, timeout)| {
            if vm.has_stopped() {
                return false;
            }
            if started.elapsed() < *timeout {
                return true;
            }
            let name = vm.label();
            let seconds = timeout.as_secs_f64();
            tell(format_args!(
                "`{name}` did not shut down within {seconds} s, and was killed"
            ));
            failures.extend(vm.client().stop().err());
            false
        });
        if vms.is_empty() {
            return failures;
        }
        if requested.elapsed() >= REPEAT_INTERVAL {
            requested = Instant::now();
            for (vm, _) in &vms {
                if let Err(failure) = vm.client().shut_down() {
                    log::debug!("cannot repeat the request: {}", failure.detail);
                }
            }
        }
        thread::sleep(INTERVAL);
    }
}

/// Requests the shutdown of a guest, if it is running. Returns the time limit in the spec of the
/// VM.
fn ask_to_stop(vm: &NamedVm) -> Result<Duration, Failure> {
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
    result.map(|()| description.spec.lifecycle.shutdown_timeout())
}
