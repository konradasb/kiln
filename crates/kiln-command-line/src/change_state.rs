//! `kiln start`, `pause`, `resume` and `rm`: state changes that complete quickly.

use std::io::Write;

use clap::Args;
use kiln_api::VmState;
use kiln_error_codes::ErrorCode;

use crate::Error;
use crate::background::BackgroundVm;
use crate::concurrent_operations::for_all;
use crate::deferred_signals::DeferredSignals;
use crate::failure::Failure;
use crate::named_vm::NamedVm;
use crate::terminal_text::escape;

/// The VMs to change.
#[derive(Debug, Args)]
pub(crate) struct Names {
    /// Names of the VMs, unique prefixes of them, or URLs of remote VMs. A failure for one VM does
    /// not affect the others.
    #[arg(required = true, value_name = "VM")]
    names: Vec<String>,
}

impl Names {
    /// Applies `action` to each VM. A failure does not affect the other VMs.
    pub(crate) fn for_each(
        &self,
        action: impl Fn(&NamedVm) -> Result<(), Failure> + Sync,
    ) -> Result<(), Error> {
        let (_, failures) = self.try_each(action);
        Error::unless_empty(failures)
    }

    /// Applies `action` to each VM, to several at the same time. Returns the successful VMs with
    /// their results, and the failures of the others.
    ///
    /// All names are resolved first. Otherwise, the removal of `web-1` could turn the prefix `web`
    /// into a unique one, and the command would remove `web-2`.
    pub(crate) fn try_each<T: Send>(
        &self,
        action: impl Fn(&NamedVm) -> Result<T, Failure> + Sync,
    ) -> (Vec<(NamedVm, T)>, Vec<Failure>) {
        let names = self.names.iter();
        let vms: Vec<_> = names.map(|name| NamedVm::find(name)).collect();
        let results = for_all(&vms, |vm| vm.as_ref().ok().map(&action));
        let mut done = Vec::new();
        let mut failures = Vec::new();
        // The exit code of the command is that of the first failure, in the order of the names.
        for ((name, vm), result) in self.names.iter().zip(vms).zip(results) {
            // An existing VM has a result.
            let outcome = vm.and_then(|vm| Ok(result.transpose()?.map(|result| (vm, result))));
            match outcome {
                Ok(success) => done.extend(success),
                // Not every failure names its VM.
                Err(failure) if self.names.len() == 1 => failures.push(failure),
                Err(failure) => failures.push(failure.about(name)),
            }
        }
        (done, failures)
    }
}

/// The arguments of `kiln rm`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln rm web
  kiln rm --force web database
  kiln rm --stopped

With --stopped, the command prints the names of the removed VMs. The command also deletes the root disk
of a VM from a container image, with all data in it. Other disks and overlays are never removed.")]
pub(crate) struct Remove {
    /// Names of the VMs, unique prefixes of them, or URLs of remote VMs. A failure for one VM does
    /// not affect the others.
    #[arg(value_name = "VM", required_unless_present = "stopped")]
    names: Vec<String>,
    /// Remove all stopped VMs of the current user, including VMs whose process was killed.
    #[arg(long, conflicts_with_all = ["names", "force"])]
    stopped: bool,
    /// Kill and remove VMs that are running or paused, without a graceful shutdown.
    #[arg(short, long)]
    force: bool,
}

impl Remove {
    /// Removes the VMs.
    pub(crate) fn run(self, output: &mut dyn Write) -> Result<(), Error> {
        // Ctrl-C must not end the process between the end of a VM and the removal of its directory.
        let _signals = DeferredSignals::block()?;
        if self.stopped {
            return remove_stopped(output);
        }
        let mut names = Vec::new();
        for name in self.names {
            if !BackgroundVm::remove_data_left_behind(&name)? {
                names.push(name);
            }
        }
        Names { names }.for_each(|vm| {
            if !self.force {
                check_that_it_rests(vm)?;
            }
            vm.remove()
        })
    }
}

/// Removes all stopped VMs of the current user, and prints their names. Also removes directories
/// without a VM, which `kiln ps` does not list.
fn remove_stopped(output: &mut dyn Write) -> Result<(), Error> {
    let mut vms = BackgroundVm::all_with_states()?;
    vms.retain(|(_, vm)| vm.state == VmState::Stopped);
    let results = for_all(&vms, |(vm, _)| vm.remove());
    let mut failures = Vec::new();
    for ((vm, _), result) in vms.iter().zip(results) {
        let name = vm.client().label();
        match result {
            Ok(()) => writeln!(output, "{}", escape(name))?,
            Err(failure) => failures.push(failure.about(name)),
        }
    }
    failures.extend(BackgroundVm::remove_abandoned().err());
    Error::unless_empty(failures)
}

/// Checks that the command does not kill a running guest by mistake.
fn check_that_it_rests(vm: &NamedVm) -> Result<(), Failure> {
    if vm.is_waiting() {
        return Ok(());
    }
    let state = vm.vm()?.state;
    if matches!(state, VmState::Created | VmState::Stopped) {
        return Ok(());
    }
    let name = vm.label();
    Err(Failure {
        code: ErrorCode::StateNotAllowed,
        detail: format!("`{name}` is {state}"),
        fix: Some(format!(
            "stop it first with `kiln stop {name}`, or use `--force`"
        )),
    })
}
