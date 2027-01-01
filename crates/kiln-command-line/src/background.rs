//! Background VMs, each in a process of its own.

mod change;
mod created;
mod data_users;
mod devices;
mod forking;
#[cfg(test)]
mod interruptions;
mod kill_points;
mod launching;
mod live_changes;
mod merged_layers;
mod migration;
mod open_networks;
pub(crate) mod own_resources;
mod removal;
mod waiting;

use std::collections::BTreeMap;
use std::time::Duration;

use kiln_api::{CreateVm, Problem, Stop, StopReason, Vm, VmState};
use kiln_error_codes::ErrorCode;
use kiln_sdk::{Client, Error as ClientError};

use crate::command_trace;
use crate::concurrent_operations::for_all;
use crate::diagnostics::tell;
use crate::failure::Failure;
use crate::inherited_files::check_inherited;
use crate::remote_vm;
use crate::runtime_directory::{LostVm, RuntimeDirectory, VmDirectory};
use crate::state_metrics::{document_without_process, with_response};
use crate::vm_client::{VmClient, is_gone};
use change::Change;
pub(crate) use created::CreatedVm;
pub(crate) use data_users::check_unneeded;
pub(crate) use forking::{ChildNames, ChildNetworks, ForkOptions};
pub(crate) use open_networks::{create_network, user_network};
pub(crate) use waiting::WaitingProcess;

/// The time limit for a status request to the process of a VM.
const PATIENCE: Duration = Duration::from_secs(30);

/// The time limit for the response of a VM whose state the command can do without. An unresponsive
/// VM does not block the list, or the reaction to a signal.
const SHORT_PATIENCE: Duration = Duration::from_secs(1);

/// A VM in the runtime directory.
#[derive(Debug)]
pub(crate) struct BackgroundVm {
    /// The directory of the VM.
    directory: VmDirectory,
    /// The client of the VM's process, whether or not the process exists.
    client: VmClient,
    /// The lifetime of the processes that this value starts.
    lifetime: Lifetime,
}

/// The lifetime of the process of a VM.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Lifetime {
    /// The process ends when the VM is removed.
    OfVm,
    /// The process also shuts the VM down when the process that started it has ended.
    OfParent,
}

impl BackgroundVm {
    /// Returns the VM of a directory.
    pub(crate) fn new(directory: VmDirectory) -> Self {
        let client = command_trace::continued_by(Client::new(directory.api_socket()));
        let name = directory.name().to_owned();
        Self {
            client: VmClient::new(client, name.clone(), name).recorded_in(directory.clone()),
            directory,
            lifetime: Lifetime::OfVm,
        }
    }

    /// Returns the VM with this name, or with a unique prefix of its name.
    pub(crate) fn named(name: &str) -> Result<Self, Failure> {
        if remote_vm::is_url(name) {
            return Err(remote_vm::not_possible(name));
        }
        RuntimeDirectory::of_user().find(name).map(Self::new)
    }

    /// Returns all VMs of the current user. A VM from before a restart of the host whose record
    /// Kiln cannot use is skipped with a warning.
    pub(crate) fn all() -> Result<Vec<Self>, Failure> {
        let directories = restored_directory().vms()?;
        Ok(directories.into_iter().map(Self::new).collect())
    }

    /// Returns all VMs of the current user, like [`Self::all`], and the processes that wait for a
    /// VM. Reads the directories once, so that a VM that arrives meanwhile is in one of the lists.
    pub(crate) fn all_and_waiting() -> Result<(Vec<Self>, Vec<WaitingProcess>), Failure> {
        let directories = restored_directory().existing_and_expected()?;
        let all = directories.into_iter().map(Self::new);
        let (waiting, vms): (Vec<_>, Vec<_>) = all.partition(Self::is_waiting);
        let waiting = waiting.iter().filter_map(Self::waiting_process);
        Ok((vms, waiting.collect()))
    }

    /// Fails if the spec of any VM of the current user is unknown, because Kiln cannot use its
    /// record.
    pub(crate) fn check_that_none_is_lost() -> Result<(), Failure> {
        let lost = RuntimeDirectory::of_user().restore_all()?;
        let first = lost.into_iter().next();
        first.map_or(Ok(()), |lost| Err(lost.failure.about(&lost.name)))
    }

    /// Returns all VMs of the current user with their states. A VM without a response in time is
    /// skipped with a warning.
    pub(crate) fn all_with_states() -> Result<Vec<(Self, Vm)>, Failure> {
        Ok(Self::with_states(Self::all()?))
    }

    /// Returns these VMs with their states. A VM without a response in time is skipped with a
    /// warning.
    pub(crate) fn with_states(vms: Vec<Self>) -> Vec<(Self, Vm)> {
        Self::with_answers(vms, |vm| vm.vm_within(SHORT_PATIENCE))
    }

    /// Sends a request to each VM, all at the same time, and returns the VMs with the answers. A VM
    /// whose request fails is skipped with a warning.
    pub(crate) fn with_answers<T: Send>(
        vms: Vec<Self>,
        request: impl Fn(&Self) -> Result<T, Failure> + Sync,
    ) -> Vec<(Self, T)> {
        let answers = for_all(&vms, request);
        let answered = vms.into_iter().zip(answers).filter_map(|(vm, answer)| {
            match answer {
                Ok(answer) => return Some((vm, answer)),
                // Another process may have removed the VM.
                Err(_) if !vm.exists() => {}
                Err(failure) => {
                    let label = vm.client.label();
                    tell(format_args!("warning: `{label}`: {}", failure.detail));
                }
            }
            None
        });
        answered.collect()
    }

    /// Removes the directories without a VM, which `kiln ps` does not list.
    pub(crate) fn remove_abandoned() -> Result<(), Failure> {
        RuntimeDirectory::of_user().remove_abandoned()
    }

    /// Returns whether no process has removed the VM.
    pub(crate) fn exists(&self) -> bool {
        self.directory.has_vm()
    }

    /// Returns the client of the VM's process.
    pub(crate) fn client(&self) -> &VmClient {
        &self.client
    }

    /// Returns the directory.
    pub(crate) fn directory(&self) -> &VmDirectory {
        &self.directory
    }

    /// Returns the current state of the VM.
    pub(crate) fn vm(&self) -> Result<Vm, Failure> {
        self.vm_within(PATIENCE)
    }

    /// Returns the current state of the VM, if its process responds in time.
    pub(crate) fn vm_within(&self, timeout: Duration) -> Result<Vm, Failure> {
        match self.client.vm(timeout) {
            Err(error) if is_gone(&error) => self.vm_without_process(),
            // The process is about to end, or `kiln start` was killed before the process had
            // received the VM.
            Err(error) if error.code() == Some(ErrorCode::VmNotFound) && self.exists() => {
                self.vm_without_process()
            }
            Err(error) => {
                self.check_that_it_has_arrived()?;
                Err(error.into())
            }
            Ok(vm) => Ok(vm),
        }
    }

    /// Returns the state that the process reports, or `None` if the process has ended or no longer
    /// has the VM.
    fn reported_within(&self, timeout: Duration) -> Result<Option<Vm>, ClientError> {
        match self.client.vm(timeout) {
            Ok(vm) => Ok(Some(vm)),
            Err(error) if is_gone(&error) || error.code() == Some(ErrorCode::VmNotFound) => {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    /// Returns the metrics of the VM in the Prometheus text format. If its process was killed,
    /// these are only its state and the reason, because the counters were in the memory of the
    /// process.
    pub(crate) fn metrics(&self) -> Result<String, Failure> {
        let name = self.directory.name();
        match self.client.metrics() {
            Err(failure) if failure.code == ErrorCode::ProcessGone => {
                let vm = self.vm()?;
                let stop_reason = vm.stop.map(|stop| stop.reason);
                Ok(document_without_process(name, vm.state, stop_reason))
            }
            result => result.map(|text| with_response(name, &text)),
        }
    }

    /// Returns the state of a VM whose process ended without removing the directory.
    fn vm_without_process(&self) -> Result<Vm, Failure> {
        self.check_that_it_has_arrived()?;
        let recorded = self.directory.read_vm()?;
        let detail = match recorded.process.id {
            // A command was killed before it learned the ID.
            0 => "the process of the VM no longer exists".to_owned(),
            id => format!("process {id} no longer exists"),
        };
        let migrated = recorded.stop.as_ref();
        let migrated = migrated.filter(|stop| stop.reason == StopReason::Migrated);
        let stop = migrated.cloned().unwrap_or_else(|| Stop {
            reason: StopReason::Failed,
            problem: Some(Problem::new(ErrorCode::ProcessGone, detail)),
            exit_code: None,
        });
        Ok(Vm {
            state: VmState::Stopped,
            stop: Some(stop),
            // The recorded values are those at the start.
            panicked: false,
            memory: None,
            deadline: None,
            disks: BTreeMap::new(),
            ..recorded
        })
    }

    /// Starts the VM. A stopped VM starts again in a new process, unless it runs in the foreground
    /// of a terminal. After a signal such as Ctrl-C, this process ends only once the VM is either
    /// stopped as before or exists again.
    pub(crate) fn start(&self) -> Result<(), Failure> {
        let change = self.begin_change()?;
        let name = self.directory.name();
        let vm = Self {
            client: self.client.cancelled_by(change.signals.file()?),
            directory: self.directory.clone(),
            lifetime: self.lifetime,
        };
        let current = vm.vm()?;
        match current.state {
            VmState::Stopped => {
                self.directory.check_migration_finished(&current)?;
                // The end of a process in the foreground removes the VM.
                if !vm.is_in_foreground()? {
                    vm.make_again(&change)?;
                }
            }
            VmState::Paused => {
                self.directory.check_migration_finished(&current)?;
                return Err(Failure {
                    code: ErrorCode::StateNotAllowed,
                    detail: format!("`{name}` is paused"),
                    fix: Some(format!("resume it with `kiln resume {name}`")),
                });
            }
            VmState::Created | VmState::Running => {}
        }
        vm.client.start()
    }

    /// Returns whether the VM belongs to a running `kiln run` in the foreground.
    fn is_in_foreground(&self) -> Result<bool, Failure> {
        let process = self.process()?;
        Ok(process.is_some_and(|id| self.directory.is_in_foreground(id)))
    }

    /// Creates a stopped VM again, from the same spec.
    fn make_again(&self, change: &Change) -> Result<(), Failure> {
        // The spec is from the runtime directory, not from the process, because the guest could
        // have compromised the process.
        let mut recorded = self.recorded()?;
        check_inherited(&recorded.spec.descriptors())?;
        self.end_process()?;
        let lock = self.directory.lock_after_end()?;
        let lock = lock.ok_or_else(|| self.removed_meanwhile())?;
        if self.directory.unfinished_fork()?.is_some()
            || self.directory.unfinished_merge()?.is_some()
        {
            // The process can have completed the request of a killed command just before its end.
            self.directory.write_vm(&recorded)?;
            self.complete_interrupted_fork()?;
            self.complete_interrupted_merge()?;
            recorded = self.directory.read_vm()?;
        }
        self.launch(&lock, &CreateVm::new(recorded.spec), &change.signals)
    }

    /// Returns the failure for a VM that another process has removed.
    fn removed_meanwhile(&self) -> Failure {
        Failure {
            code: ErrorCode::VmNotFound,
            detail: format!(
                "another process has removed the VM `{}`",
                self.directory.name()
            ),
            fix: None,
        }
    }

    /// Returns whether the VM has stopped or no longer exists. A VM that does not respond may still
    /// be running.
    pub(crate) fn has_stopped(&self) -> bool {
        self.current_state() == Some(VmState::Stopped)
    }

    /// Returns the state, which is that of a stopped VM if the VM no longer exists. Returns `None`
    /// if the VM does not respond.
    pub(crate) fn current_state(&self) -> Option<VmState> {
        match self.vm_within(SHORT_PATIENCE) {
            Ok(vm) => Some(vm.state),
            Err(failure) => {
                let is_gone = failure.code == ErrorCode::RuntimeDirectoryNotUsable;
                is_gone.then_some(VmState::Stopped)
            }
        }
    }
}

/// Returns the runtime directory of the current user, with the VMs from before a restart of the
/// host. Warns about each VM whose record Kiln cannot use.
fn restored_directory() -> RuntimeDirectory {
    let directory = RuntimeDirectory::of_user();
    for LostVm { name, failure } in directory.restore_all().unwrap_or_default() {
        tell(format_args!("warning: `{name}`: {}", failure.detail));
    }
    directory
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::os::unix::net::UnixListener;
    use std::sync::Barrier;
    use std::time::Instant;

    use kiln_api::HostProcess;
    use kiln_spec::VmSpec;
    use kiln_test_files::TestDirectory;
    use serde_json::json;

    use super::*;

    /// Returns a running VM with the name `web`.
    pub(crate) fn running_vm(spec: VmSpec) -> Vm {
        Vm {
            name: "web".to_owned(),
            state: VmState::Running,
            stop: None,
            panicked: false,
            memory: None,
            cpu: None,
            deadline: None,
            // No system has a process with this ID.
            process: HostProcess {
                id: i32::MAX.unsigned_abs(),
            },
            addresses: BTreeMap::new(),
            disks: BTreeMap::new(),
            lost_writes: BTreeMap::new(),
            spec,
        }
    }

    #[test]
    fn a_migrated_vm_does_not_start_after_the_end_of_its_process() {
        let files = TestDirectory::new("migrated");
        let directory = RuntimeDirectory::at(files.join("runtime")).vm("web");
        fs::create_dir_all(directory.api_socket().parent().unwrap()).unwrap();
        let recorded = json!({
            "name": "web",
            "state": "running",
            "process": { "id": 1, "uptime_ms": 0 },
            "spec": { "boot": { "kernel": "/vmlinux" } },
        });
        let recorded: Vm = serde_json::from_value(recorded).unwrap();
        directory.write_vm(&recorded).unwrap();
        let vm = BackgroundVm::new(directory);
        let reason = || vm.vm().unwrap().stop.unwrap().reason;
        assert_eq!(reason(), StopReason::Failed);
        vm.record_migration().unwrap();
        assert_eq!(reason(), StopReason::Migrated);
        let failure = vm.start().unwrap_err();
        assert!(failure.detail.contains("has migrated"), "{failure:?}");
    }

    #[test]
    fn requests_to_several_vms_do_not_wait_for_each_other() {
        let files = TestDirectory::new("answers");
        let runtime = RuntimeDirectory::at(files.join("runtime"));
        let vms = ["one", "two", "three"].map(|name| BackgroundVm::new(runtime.vm(name)));
        // Each request waits until all of them have started.
        let barrier = Barrier::new(vms.len());
        let answers = BackgroundVm::with_answers(vms.into(), |vm| {
            barrier.wait();
            let label = vm.client().label();
            if label == "two" {
                return Err(Failure {
                    code: ErrorCode::ProcessGone,
                    detail: "no answer".to_owned(),
                    fix: None,
                });
            }
            Ok(label.to_owned())
        });
        let answers: Vec<_> = answers.into_iter().map(|(_, answer)| answer).collect();
        assert_eq!(answers, ["one", "three"]);
    }

    #[test]
    fn a_process_that_does_not_respond_does_not_delay_a_command() {
        let files = TestDirectory::new("unresponsive");
        let directory = RuntimeDirectory::at(files.join("runtime")).vm("web");
        fs::create_dir_all(directory.api_socket().parent().unwrap()).unwrap();
        // The kernel accepts the connection, and nothing reads the request.
        let _process = UnixListener::bind(directory.api_socket()).unwrap();
        let started = Instant::now();
        assert!(!BackgroundVm::new(directory).has_stopped());
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
