//! `kiln start`, `pause`, `resume` and `rm`: state changes that complete quickly.

use std::io::Write;

use clap::Args;
use kiln_api::VmState;

use crate::Error;
use crate::background::BackgroundVm;
use crate::concurrent_operations::{for_all, for_all_at_once};
use crate::deferred_signals::DeferredSignals;
use crate::failure::Failure;
use crate::named_vm::NamedVm;
use crate::open_file_limit::raise_open_file_limit;
use crate::printed_names::PrintedNames;
use crate::removable::Removable;
use crate::terminal_text::escape_line;

/// The VMs to change.
#[derive(Debug, Args)]
pub(crate) struct Names {
    /// Names of the VMs, unique prefixes of them, their URLs, or the paths of their API sockets. A
    /// failure for one VM does not affect the others.
    #[arg(required = true, value_name = "VM")]
    names: Vec<String>,
}

impl Names {
    /// Applies `action` to each VM. A failure does not affect the other VMs. A process that waits
    /// for its VM is a failure.
    pub(crate) fn for_each(
        &self,
        action: impl Fn(&NamedVm) -> Result<(), Failure> + Sync,
    ) -> Result<(), Error> {
        let (_, failures) = self.try_each(|vm| {
            vm.check_that_it_has_arrived()?;
            action(vm)
        });
        Error::unless_empty(failures)
    }

    /// Applies `action` to all VMs like [`Self::for_each`], but at the same time, so that none has
    /// to wait for another one. The action should mostly sleep.
    pub(crate) fn for_each_at_once(
        &self,
        action: impl Fn(&NamedVm) -> Result<(), Failure> + Sync,
    ) -> Result<(), Error> {
        let vms = self.find();
        // Each VM needs a connection.
        raise_open_file_limit();
        let results = for_all_at_once(&vms, |vm| {
            let vm = vm.as_ref().ok()?;
            Some(vm.check_that_it_has_arrived().and_then(|()| action(vm)))
        });
        let (_, failures) = self.outcomes(vms, results);
        Error::unless_empty(failures)
    }

    /// Starts each VM. A failure does not affect the other VMs.
    pub(crate) fn start(&self) -> Result<(), Error> {
        // The threads inherit the blocked signals. Ctrl-C must not end the process while a VM has
        // no process, or one that has not received the VM yet.
        let _signals = DeferredSignals::block()?;
        self.for_each(NamedVm::start)
    }

    /// Applies `action` to each VM or process that waits for one, to several at the same time.
    /// Returns the successful VMs with their results, and the failures of the others.
    ///
    /// All names are resolved first. Otherwise, the removal of `web-1` could turn the prefix `web`
    /// into a unique one, and the command would remove `web-2`.
    pub(crate) fn try_each<T: Send>(
        &self,
        action: impl Fn(&NamedVm) -> Result<T, Failure> + Sync,
    ) -> (Vec<(NamedVm, T)>, Vec<Failure>) {
        let vms = self.find();
        let results = for_all(&vms, |vm| vm.as_ref().ok().map(&action));
        self.outcomes(vms, results)
    }

    /// Returns the VM for each name, or the process that waits for it.
    fn find(&self) -> Vec<Result<NamedVm, Failure>> {
        let names = self.names.iter();
        names.map(|name| NamedVm::find_or_expected(name)).collect()
    }

    /// Separates the successful VMs with their results from the failures of the others. The items
    /// of both lists have the order of the names. A VM that does not exist has no result.
    fn outcomes<T>(
        &self,
        vms: Vec<Result<NamedVm, Failure>>,
        results: Vec<Option<Result<T, Failure>>>,
    ) -> (Vec<(NamedVm, T)>, Vec<Failure>) {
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
    /// Names of the VMs, unique prefixes of them, their URLs, or the paths of their API sockets. A
    /// failure for one VM does not affect the others.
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
        let removable = if self.force {
            Removable::Any
        } else {
            Removable::AtRest
        };
        let mut names = Vec::new();
        let mut failures = Vec::new();
        for name in self.names {
            match BackgroundVm::remove_data_left_behind(&name) {
                Ok(true) => {}
                Ok(false) => names.push(name),
                Err(failure) => failures.push(failure),
            }
        }
        let (_, others) = Names { names }.try_each(|vm| vm.remove(removable));
        failures.extend(others);
        Error::unless_empty(failures)
    }
}

/// Removes all stopped VMs of the current user, and prints their names. Also removes directories
/// without a VM, which `kiln ps` does not list.
fn remove_stopped(output: &mut dyn Write) -> Result<(), Error> {
    let mut vms = BackgroundVm::all_with_states()?;
    vms.retain(|(_, vm)| vm.state == VmState::Stopped);
    let results = for_all(&vms, |(vm, _)| vm.remove(Removable::AtRest));
    let mut names = PrintedNames::new(output);
    let mut failures = Vec::new();
    for ((vm, _), result) in vms.iter().zip(results) {
        let name = vm.client().label();
        match result {
            Ok(()) => names.print(&escape_line(name)),
            Err(failure) => failures.push(failure.about(name)),
        }
    }
    failures.extend(BackgroundVm::remove_abandoned().err());
    Error::unless_empty(failures)?;
    Ok(names.finish()?)
}
