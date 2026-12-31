//! Background VMs, each in a process of its own.

mod change;
mod created;
mod data_users;
mod devices;
mod forking;
mod live_changes;
mod merged_layers;
mod open_networks;
pub(crate) mod own_resources;
mod removal;
mod waiting;

use std::collections::BTreeMap;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::Duration;
use std::{env, fs, io};

use kiln_api::{CreateVm, Problem, Stop, StopReason, Vm, VmOrigin, VmState};
use kiln_error_codes::ErrorCode;
use kiln_image_store::ImageStore;
use kiln_sdk::{Client, Error as ClientError, LaunchError};
use kiln_spec::{LayerServerSpec, PassedPath, SavedClock, SavedMemory, SpecOverrides, VmSpec};

use crate::command_trace;
use crate::deferred_signals::DeferredSignals;
use crate::diagnostics::{self, message_of_line, tell};
use crate::failure::{Failure, host_failure};
use crate::image_vm::RestoredFiles;
use crate::inherited_files::check_inherited;
use crate::parent_process::Dependence;
use crate::remote_vm;
use crate::runtime_directory::{Lock, LostVm, RuntimeDirectory, VmDirectory};
use crate::snapshot::{Contents, SnapshotSource};
use crate::state_metrics::document_without_process;
use crate::vm_client::{VmClient, is_gone};
use change::Change;
pub(crate) use created::CreatedVm;
pub(crate) use data_users::check_unneeded;
pub(crate) use forking::{ChildNames, ChildNetworks, ForkOptions};
pub(crate) use open_networks::{create_network, user_network};
use own_resources::{complete_overrides, complete_spec};
pub(crate) use waiting::WaitingProcess;

/// The time limit for a status request to the process of a VM.
const PATIENCE: Duration = Duration::from_secs(30);

/// The time limit for the response of a VM whose state the command can do without. An unresponsive
/// VM does not block the list, or the reaction to a signal.
const SHORT_PATIENCE: Duration = Duration::from_secs(1);

/// The maximum size of the log excerpt in an error, in bytes.
const MAX_LAST_WORDS: usize = 2048;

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
            client: VmClient::new(client, name.clone(), name),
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
        let runtime_directory = RuntimeDirectory::of_user();
        for LostVm { name, failure } in runtime_directory.restore_all().unwrap_or_default() {
            tell(format_args!("warning: `{name}`: {}", failure.detail));
        }
        let directories = runtime_directory.vms()?;
        Ok(directories.into_iter().map(Self::new).collect())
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
        let mut vms = Vec::new();
        for vm in Self::all()? {
            match vm.vm_within(SHORT_PATIENCE) {
                Ok(state) => vms.push((vm, state)),
                // Another process may have removed the VM.
                Err(_) if !vm.exists() => {}
                Err(failure) => {
                    tell(format_args!(
                        "warning: `{}`: {}",
                        vm.client.label(),
                        failure.detail
                    ));
                }
            }
        }
        Ok(vms)
    }

    /// Removes the directories without a VM, which `kiln ps` does not list.
    pub(crate) fn remove_abandoned() -> Result<(), Failure> {
        RuntimeDirectory::of_user().remove_abandoned()
    }

    /// Returns whether no process has removed the VM.
    pub(crate) fn exists(&self) -> bool {
        self.directory.has_vm()
    }

    /// Creates the VM for a spec with a name, without starting it.
    pub(crate) fn create(spec: VmSpec) -> Result<CreatedVm, Failure> {
        Self::create_with(spec, Lifetime::OfVm, || Ok(()))
    }

    /// Creates the VM like [`BackgroundVm::create`], for a process with this lifetime. `prepare` is
    /// called after the name of the VM has been reserved, and before the process starts. After a
    /// signal such as Ctrl-C, neither its process nor its directory remains.
    pub(crate) fn create_with(
        mut spec: VmSpec,
        lifetime: Lifetime,
        prepare: impl FnOnce() -> Result<(), Failure>,
    ) -> Result<CreatedVm, Failure> {
        let name = spec.name.as_deref().unwrap_or_default();
        let directory = RuntimeDirectory::of_user().vm(name);
        complete_spec(&mut spec, &directory)?;
        check_inherited(&spec.descriptors())?;
        let signals = DeferredSignals::block()?;
        let claim = directory.claim()?;
        if let Some(lock) = claim.lock() {
            prepare()?;
            let vm = Self {
                lifetime,
                ..Self::new(claim.directory().clone())
            };
            vm.launch(lock, &CreateVm::new(spec), &signals)?;
        }
        Ok(CreatedVm {
            vm: Self::new(claim.keep()),
            signals,
        })
    }

    /// Creates a paused VM from a snapshot. All paths are absolute. After a signal such as Ctrl-C,
    /// neither its process nor its directory remains.
    pub(crate) fn restore(
        mut snapshot: SnapshotSource,
        parents: Vec<PathBuf>,
        mut overrides: SpecOverrides,
        memory: SavedMemory,
        disk_server: Option<LayerServerSpec>,
        clock: SavedClock,
    ) -> Result<CreatedVm, Failure> {
        // The VM process repeats this step. Here it determines the name, and reports errors before
        // a process exists.
        let Contents { spec: old, disks } = snapshot.contents()?;
        let mut new = old.clone();
        overrides.apply_to(&mut new)?;
        new.validate()?;
        let name = new.name.as_deref().unwrap_or_default();
        let directory = RuntimeDirectory::of_user().vm(name);
        let place = snapshot.directory().map(|directory| &*directory.path);
        let files = RestoredFiles::plan(&old, &disks, place, name, &mut overrides)?;
        complete_overrides(&old, &mut overrides, &directory)?;
        let mut descriptors = overrides.descriptors();
        let paths = parents.iter().chain(&memory.socket);
        descriptors.extend(paths.filter_map(PassedPath::descriptor_of));
        let mut replaced = BTreeMap::new();
        if let Some(directory) = snapshot.directory() {
            descriptors.extend(directory.descriptors());
            replaced.clone_from(&directory.files);
        }
        check_inherited(&descriptors)?;
        let signals = DeferredSignals::block()?;
        let claim = directory.claim()?;
        if let Some(lock) = claim.lock() {
            let source = snapshot.into_path()?;
            let mut request = CreateVm::from_snapshot(&source.path, overrides)
                .with_parents(parents)
                .with_snapshot_files(replaced)
                .with_memory(memory)
                .with_clock(clock);
            if let Some(server) = disk_server {
                request = request.with_disk_server(server);
            }
            if let Some(files) = &files {
                files.write()?;
            }
            let vm = Self::new(claim.directory().clone());
            vm.launch(lock, &request, &signals).inspect_err(|_| {
                if let Some(files) = &files {
                    files.remove_after_failure();
                }
            })?;
        }
        Ok(CreatedVm {
            vm: Self::new(claim.keep()),
            signals,
        })
    }

    /// Starts a process, and creates the VM in it. A signal ends the process again, unless the
    /// command also ends the VM.
    fn launch(
        &self,
        lock: &Lock,
        request: &CreateVm,
        signals: &DeferredSignals,
    ) -> Result<(), Failure> {
        let (client, dependence) = match self.lifetime {
            Lifetime::OfVm => {
                let client = self.client.cancelled_by(signals.file()?);
                (client, Dependence::UntilCreation)
            }
            Lifetime::OfParent => (self.client.clone(), Dependence::Permanent),
        };
        let mut started = self.launch_process(lock, Some(dependence))?;
        let client = match request.origin {
            VmOrigin::Spec(_) => &client.quick(),
            VmOrigin::Snapshot(_) => client.patient(),
        };
        let created = client.create(request).map_err(Failure::from);
        let recorded = created.and_then(|vm| match self.lifetime {
            Lifetime::OfVm if !signals.are_absent() => Err(ClientError::Cancelled.into()),
            Lifetime::OfVm => self.directory.write_background_vm(&vm).map(drop),
            // The VM ends with the command, and does not exist after a restart of the host.
            Lifetime::OfParent => self.directory.write_vm(&vm),
        });
        if recorded.is_err() {
            // Without a VM, the process would wait for a request forever.
            let _ = started.kill();
            let _ = started.wait();
        }
        recorded
    }

    /// Starts a process that serves the API of one VM and holds the lock. Without a dependence, it
    /// waits for its VM after the end of this process too.
    fn launch_process(
        &self,
        lock: &Lock,
        dependence: Option<Dependence>,
    ) -> Result<Child, Failure> {
        let output = VmDirectory::open_log(&self.directory.console_log())?;
        let messages = VmDirectory::open_log(&self.directory.kiln_log())?;
        let needed = || Ok((env::current_exe()?, lock.to_stdio()?));
        let (program, lock) =
            needed().map_err(|error: io::Error| host_failure("to start a process", &error))?;
        let store = self.directory.store()?;
        let mut command = Command::new(program);
        command
            .env("KILN_LOG", log::max_level().as_str())
            .env("KILN_LOG_FORMAT", diagnostics::format().as_str())
            // The process must not keep a file system of the user busy.
            .current_dir("/")
            // A process of `kiln serve --detach` records its VM itself. The path can be relative.
            .envs(store.as_ref().map(ImageStore::environment))
            // Ctrl-C applies to this process, not to the VM.
            .process_group(0)
            // The lock is held while any process has the file open. The process does not read its
            // standard input, which therefore carries the lock.
            .stdin(lock)
            .stdout(output)
            .stderr(messages);
        if let Some(dependence) = dependence {
            dependence.select_for(&mut command);
        }
        let launched = Client::launch(&mut command, &self.directory.api_socket());
        launched
            .map(|(_, process)| process)
            .map_err(|error| Failure {
                code: ErrorCode::ProcessNotStarted,
                detail: match error {
                    LaunchError::Ended { .. } => last_words(&self.directory.kiln_log()),
                    other => other.to_string(),
                },
                fix: None,
            })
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

    /// Returns the metrics of the VM in the Prometheus text format. If its process was killed,
    /// these are only its state and the reason, because the counters were in the memory of the
    /// process.
    pub(crate) fn metrics(&self) -> Result<String, Failure> {
        match self.client.metrics() {
            Err(failure) if failure.code == ErrorCode::ProcessGone => {
                self.vm().map(|vm| document_without_process(&vm))
            }
            result => result,
        }
    }

    /// Records that the VM has migrated, so that it does not start again after the end of its
    /// process.
    pub(crate) fn record_migration(&self) -> Result<(), Failure> {
        let _change = self.begin_change()?;
        let mut recorded = self.directory.read_vm()?;
        recorded.stop = Some(Stop {
            reason: StopReason::Migrated,
            problem: None,
            exit_code: None,
        });
        self.directory.write_vm(&recorded)
    }

    /// Returns the state of a VM whose process ended without removing the directory.
    fn vm_without_process(&self) -> Result<Vm, Failure> {
        self.check_that_it_has_arrived()?;
        let recorded = self.directory.read_vm()?;
        let detail = format!("process {} no longer exists", recorded.process.id);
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

    /// Starts the VM. A stopped VM starts again in a new process. After a signal such as Ctrl-C,
    /// this process ends only once the VM is either stopped as before or exists again.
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
                check_not_migrated(name, current.stop.as_ref())?;
                vm.make_again(&change)?;
            }
            VmState::Paused => {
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

    /// Creates a stopped VM again, from the same spec.
    fn make_again(&self, change: &Change) -> Result<(), Failure> {
        // The spec is from the runtime directory, not from the process, because the guest could
        // have compromised the process.
        let spec = self.recorded()?.spec;
        check_inherited(&spec.descriptors())?;
        self.end_process()?;
        let lock = self.directory.lock_after_end()?;
        let lock = lock.ok_or_else(|| self.removed_meanwhile())?;
        self.launch(&lock, &CreateVm::new(spec), &change.signals)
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

    /// Returns whether the VM has stopped or no longer exists.
    pub(crate) fn has_stopped(&self) -> bool {
        // A VM that does not respond may still be running.
        match self.vm_within(SHORT_PATIENCE) {
            Ok(vm) => vm.state == VmState::Stopped,
            Err(failure) => failure.code == ErrorCode::RuntimeDirectoryNotUsable,
        }
    }
}

/// Checks that a stopped VM may start again. After a migration, a second copy of the guest would
/// change the same disks, or continue with outdated ones.
fn check_not_migrated(name: &str, stop: Option<&Stop>) -> Result<(), Failure> {
    if stop.is_none_or(|stop| stop.reason != StopReason::Migrated) {
        return Ok(());
    }
    Err(Failure {
        code: ErrorCode::StateNotAllowed,
        detail: format!("`{name}` has migrated, and its guest runs at the destination"),
        fix: Some(format!("remove the remainder with `kiln rm {name}`")),
    })
}

/// Returns the end of a process's log as an error text.
fn last_words(log: &Path) -> String {
    let text = fs::read(log).unwrap_or_default();
    let start = text.len().saturating_sub(MAX_LAST_WORDS);
    let words = String::from_utf8_lossy(text.get(start..).unwrap_or_default());
    let words: Vec<_> = words.trim().lines().map(message_of_line).collect();
    let words = words.join("\n");
    if words.is_empty() {
        "the VM process ended immediately".to_owned()
    } else {
        format!("the VM process ended immediately: {words}")
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;
    use std::time::Instant;

    use kiln_test_files::TestDirectory;
    use serde_json::json;

    use super::*;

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
