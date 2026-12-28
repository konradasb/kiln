//! `kiln start`, `pause`, `resume` and `rm`: state changes that complete quickly.

use std::io::Write;

use clap::Args;
use kiln_api::VmState;
use kiln_error_codes::ErrorCode;
use kiln_ssh_hosts::{Attendance, HostOutput};

use crate::background::BackgroundVm;
use crate::concurrent_operations::for_all;
use crate::deferred_signals::DeferredSignals;
use crate::diagnostics::tell;
use crate::failure::Failure;
use crate::named_vm::NamedVm;
use crate::terminal_text::{escape, escape_line};
use crate::{Error, host_vm};

/// The VMs to change.
#[derive(Clone, Debug, Args)]
pub(crate) struct Names {
    /// Names of the VMs, unique prefixes of them, HOST/VM, or URLs of remote VMs. A failure for one
    /// VM does not affect the others.
    #[arg(required = true, value_name = "VM")]
    names: Vec<String>,
}

/// The VMs of a command in one place.
#[derive(Debug, Eq, PartialEq)]
enum Group {
    /// VMs that this process changes itself: those of this host, and those with a URL.
    Here(Vec<String>),
    /// VMs on a host.
    OnHost {
        /// The name of the host.
        host: String,
        /// The names of the VMs there.
        names: Vec<String>,
    },
}

/// Returns the names of VMs in groups, in the order of the first name of each group.
fn groups_of(names: &[String]) -> Vec<Group> {
    let mut groups = Vec::new();
    for vm in names {
        let (new_host, name) = match host_vm::split(vm) {
            Some((host, name)) => (Some(host), name),
            None => (None, &**vm),
        };
        let existing = groups.iter_mut().find_map(|group| match (group, new_host) {
            (Group::Here(names), None) => Some(names),
            (Group::OnHost { host, names }, Some(new)) if host == new => Some(names),
            _ => None,
        });
        match (existing, new_host) {
            (Some(names), _) => names.push(name.to_owned()),
            (None, None) => groups.push(Group::Here(vec![name.to_owned()])),
            (None, Some(host)) => groups.push(Group::OnHost {
                host: host.to_owned(),
                names: vec![name.to_owned()],
            }),
        }
    }
    groups
}

impl Names {
    /// Changes all VMs at the same time: those on other hosts with `command`, which `kiln` executes
    /// there for all VMs of the host together, and the others with `change`.
    pub(crate) fn change_on_all_hosts(
        &self,
        command: &[&str],
        change: impl Fn(&Self) -> Result<(), Error> + Sync,
    ) -> Result<(), Error> {
        let groups = groups_of(&self.names);
        if let [] | [Group::Here(_)] = &*groups {
            return change(self);
        }
        // Several `ssh` processes cannot share the terminal for their questions.
        let attendance = match &*groups {
            [_] => Attendance::Attended,
            _ => Attendance::Unattended,
        };
        let results = for_all(&groups, |group| match group {
            Group::Here(names) => {
                let names = names.clone();
                change(&Self { names })
            }
            Group::OnHost { host, names } => {
                Error::unless_empty(change_on(host, attendance, command, names))
            }
        });
        let mut failures = Vec::new();
        for result in results {
            match result {
                Err(Error::Failure(failure)) => failures.push(failure),
                Err(Error::Failures(more)) => failures.extend(more),
                other => other?,
            }
        }
        Error::unless_empty(failures)
    }

    /// Runs the command `name` for all VMs, which applies `action` to each of them.
    pub(crate) fn change(
        &self,
        name: &str,
        action: impl Fn(&NamedVm) -> Result<(), Failure> + Sync,
    ) -> Result<(), Error> {
        self.change_on_all_hosts(&[name], |names| names.for_each(&action))
    }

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

/// Runs `command` for these VMs of a host, prints its messages, and returns its failures.
fn change_on(
    host_name: &str,
    attendance: Attendance,
    command: &[&str],
    names: &[String],
) -> Vec<Failure> {
    let host = match host_vm::host(host_name) {
        Ok(host) => host.with_attendance(attendance),
        Err(failure) => return vec![failure],
    };
    let mut arguments = [command, &["--"]].concat();
    arguments.extend(names.iter().map(String::as_str));
    // The time depends on the guests. A lost connection ends the command.
    match host.run(&arguments, None) {
        Ok(HostOutput { messages, .. }) => {
            for message in messages {
                tell(format_args!("{host_name}: {}", escape_line(&message)));
            }
            Vec::new()
        }
        Err(error) => host_vm::failures_of(error),
    }
}

/// The arguments of `kiln rm`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln rm web
  kiln rm --force web database
  kiln rm fra1/web                    # a VM of a host in `kiln host ls`
  kiln rm --stopped

With --stopped, the command prints the names of the removed VMs. The command also deletes the root disk
of a VM from a container image, with all data in it. Other disks and overlays are never removed.")]
pub(crate) struct Remove {
    /// Names of the VMs, unique prefixes of them, HOST/VM, or URLs of remote VMs. A failure for one
    /// VM does not affect the others.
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
        let command: &[&str] = if self.force {
            &["rm", "--force"]
        } else {
            &["rm"]
        };
        let names = Names { names: self.names };
        names.change_on_all_hosts(command, |names| remove(names, self.force))
    }
}

/// Removes these VMs, unless `is_forced` is not set and they are running.
fn remove(names: &Names, is_forced: bool) -> Result<(), Error> {
    let mut existing = Vec::new();
    for name in &names.names {
        if !BackgroundVm::remove_data_left_behind(name)? {
            existing.push(name.clone());
        }
    }
    Names { names: existing }.for_each(|vm| {
        if !is_forced {
            check_that_it_rests(vm)?;
        }
        vm.remove()
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_vms_of_a_host_are_changed_together() {
        let names = ["fra1/a", "b", "fra2/a", "https://10.0.0.2:7443", "fra1/c"];
        let names = names.map(str::to_owned);
        let owned = |names: &[&str]| names.iter().map(|&name| name.to_owned()).collect();
        let on_host = |host: &str, names| Group::OnHost {
            host: host.to_owned(),
            names: owned(names),
        };
        let expected = [
            on_host("fra1", &["a", "c"]),
            Group::Here(owned(&["b", "https://10.0.0.2:7443"])),
            on_host("fra2", &["a"]),
        ];
        assert_eq!(groups_of(&names), expected);
    }
}
