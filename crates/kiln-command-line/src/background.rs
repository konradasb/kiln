//! Background VMs, each in a process of its own.

mod devices;
mod forking;
mod merged_layers;
mod open_file_limit;
mod open_networks;
pub(crate) mod own_resources;
mod waiting;

use std::collections::BTreeMap;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::Duration;
use std::{env, fs, io, process};

use kiln_api::{CreateVm, Problem, Stop, StopReason, Vm, VmOrigin, VmState};
use kiln_error_codes::ErrorCode;
use kiln_sdk::{Client, LaunchError};
use kiln_spec::{SavedClock, SavedMemory, SpecOverrides, VmSpec, descriptor_in};

use crate::command_trace;
use crate::deferred_signals::DeferredSignals;
use crate::diagnostics::{self, message_of_line, tell};
use crate::failure::{Failure, host_failure};
use crate::image_vm::{RestoredFiles, VmData};
use crate::inherited_files::check_inherited;
use crate::remote_vm;
use crate::runtime_directory::{Lock, RuntimeDirectory, VmDirectory};
use crate::snapshot::{Contents, SnapshotSource};
use crate::state_metrics::document_without_process;
use crate::vm_client::{VmClient, is_gone};
pub(crate) use forking::{ChildNames, ChildNetworks, ForkOptions};
pub(crate) use open_networks::{create_network, user_network};
use own_resources::{complete_overrides, complete_spec};
pub(crate) use waiting::WaitingProcess;

/// The time limit for a status request to the process of a VM.
const PATIENCE: Duration = Duration::from_secs(30);

/// The time limit for the response of a VM. An unresponsive VM does not block the list.
const LIST_PATIENCE: Duration = Duration::from_secs(1);

/// The environment variable with the ID of the process whose end also ends the new process.
pub(crate) const PARENT_VARIABLE: &str = "KILN_PARENT";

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
        if remote_vm::address_in(name).is_some() {
            return Err(remote_vm::not_possible(name));
        }
        RuntimeDirectory::of_user().find(name).map(Self::new)
    }

    /// Returns all VMs of the current user.
    pub(crate) fn all() -> Result<Vec<Self>, Failure> {
        let directories = RuntimeDirectory::of_user().vms()?;
        Ok(directories.into_iter().map(Self::new).collect())
    }

    /// Returns all VMs of the current user with their states. A VM without a response in time is
    /// skipped with a warning.
    pub(crate) fn all_with_states() -> Result<Vec<(Self, Vm)>, Failure> {
        let mut vms = Vec::new();
        for vm in Self::all()? {
            match vm.vm_within(LIST_PATIENCE) {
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

    /// Removes the files of a VM from a container image that no longer exists, and returns whether there
    /// were any. They remain if the host restarts, because the runtime directory is in memory.
    pub(crate) fn remove_data_left_behind(name: &str) -> Result<bool, Failure> {
        let Some(data) = VmData::left_behind(name) else {
            return Ok(false);
        };
        if RuntimeDirectory::of_user().vm(name).has_vm() {
            return Ok(false);
        }
        let user = Self::user_of(&data)?;
        let user = user.map(|user| format!("the VM `{user}`"));
        let user = user.or_else(|| {
            let other = "a VM in another runtime directory";
            data.is_locked().then(|| other.to_owned())
        });
        if let Some(user) = user {
            return Err(Failure {
                code: ErrorCode::DiskInUse,
                detail: format!("{user} uses the data of the removed VM `{name}`"),
                fix: None,
            });
        }
        data.remove().map(|()| true)
    }

    /// Returns the name of a VM that needs these files.
    fn user_of(data: &VmData) -> Result<Option<String>, Failure> {
        let directories = RuntimeDirectory::of_user().vms()?;
        let user = directories.into_iter().find(|directory| {
            let vm = directory.read_vm();
            vm.is_ok_and(|vm| VmData::needed_by(&vm.spec).contains(data))
        });
        Ok(user.map(|directory| directory.name().to_owned()))
    }

    /// Returns whether no process has removed the VM.
    pub(crate) fn exists(&self) -> bool {
        self.directory.has_vm()
    }

    /// Creates the VM for a spec with a name, without starting it.
    pub(crate) fn create(spec: VmSpec) -> Result<Self, Failure> {
        Self::create_with(spec, Lifetime::OfVm, || Ok(()))
    }

    /// Creates the VM like [`BackgroundVm::create`], for a process with this lifetime. `prepare` is
    /// called after the name of the VM has been reserved, and before the process starts.
    pub(crate) fn create_with(
        mut spec: VmSpec,
        lifetime: Lifetime,
        prepare: impl FnOnce() -> Result<(), Failure>,
    ) -> Result<Self, Failure> {
        let name = spec.name.as_deref().unwrap_or_default();
        let directory = RuntimeDirectory::of_user().vm(name);
        complete_spec(&mut spec, &directory)?;
        check_inherited(&spec.descriptors())?;
        let claim = directory.claim()?;
        if let Some(lock) = claim.lock() {
            prepare()?;
            let vm = Self {
                lifetime,
                ..Self::new(claim.directory().clone())
            };
            vm.launch(lock, &CreateVm::new(spec))?;
        }
        Ok(Self::new(claim.keep()))
    }

    /// Creates a paused VM from a snapshot. All paths are absolute.
    pub(crate) fn restore(
        mut snapshot: SnapshotSource,
        parents: Vec<PathBuf>,
        mut overrides: SpecOverrides,
        memory: SavedMemory,
        clock: SavedClock,
    ) -> Result<Self, Failure> {
        // The VM process repeats this step. Here it determines the name, and reports errors before
        // a process exists.
        let Contents { spec: old, disks } = snapshot.contents()?;
        let mut new = old.clone();
        overrides.apply_to(&mut new)?;
        new.validate()?;
        let name = new.name.as_deref().unwrap_or_default();
        let directory = RuntimeDirectory::of_user().vm(name);
        let place = snapshot.directory().map(|path| &**path);
        let files = RestoredFiles::plan(&old, &disks, place, name, &mut overrides)?;
        complete_overrides(&old, &mut overrides, &directory)?;
        let mut descriptors = overrides.descriptors();
        let paths = snapshot.directory().into_iter();
        let paths = paths.chain(&parents).chain(&memory.socket);
        descriptors.extend(paths.filter_map(descriptor_in));
        check_inherited(&descriptors)?;
        let claim = directory.claim()?;
        if let Some(lock) = claim.lock() {
            let source = snapshot.into_path()?;
            let request = CreateVm::from_snapshot(&source.path, overrides)
                .with_parents(parents)
                .with_memory(memory)
                .with_clock(clock);
            if let Some(files) = &files {
                files.write()?;
            }
            let created = Self::new(claim.directory().clone()).launch(lock, &request);
            if let (Err(_), Some(files)) = (&created, &files) {
                files.remove()?;
            }
            created?;
        }
        Ok(Self::new(claim.keep()))
    }

    /// Starts a process, and creates the VM in it.
    fn launch(&self, lock: &Lock, request: &CreateVm) -> Result<(), Failure> {
        let mut started = self.launch_process(lock)?;
        let client = match request.origin {
            VmOrigin::Spec(_) => &self.client.quick(),
            VmOrigin::Snapshot(_) => self.client.patient(),
        };
        let created = client.create(request).map_err(Failure::from);
        let recorded = created.and_then(|vm| self.directory.write_vm(&vm));
        if recorded.is_err() {
            // Without a VM, the process would wait for a request forever.
            let _ = started.kill();
            let _ = started.wait();
        }
        recorded
    }

    /// Starts a process that serves the API of one VM and holds the lock.
    fn launch_process(&self, lock: &Lock) -> Result<Child, Failure> {
        let output = VmDirectory::open_log(&self.directory.console_log())?;
        let messages = VmDirectory::open_log(&self.directory.kiln_log())?;
        let needed = || Ok((env::current_exe()?, lock.to_stdio()?));
        let (program, lock) =
            needed().map_err(|error: io::Error| host_failure("to start a process", &error))?;
        let mut command = Command::new(program);
        command
            .env("KILN_LOG", log::max_level().as_str())
            .env("KILN_LOG_FORMAT", diagnostics::format().as_str())
            // The process must not keep a file system of the user busy.
            .current_dir("/")
            // Ctrl-C applies to this process, not to the VM.
            .process_group(0)
            // The lock is held while any process has the file open. The process does not read its
            // standard input, which therefore carries the lock.
            .stdin(lock)
            .stdout(output)
            .stderr(messages);
        if self.lifetime == Lifetime::OfParent {
            command.env(PARENT_VARIABLE, process::id().to_string());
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
            Err(error) => {
                self.check_that_it_has_arrived()?;
                Err(error.into())
            }
            Ok(vm) => Ok(vm),
        }
    }

    /// Returns the metrics of the VM in the Prometheus text format. If its process was killed, these
    /// are only its state and the reason, because the counters were in the memory of the process.
    pub(crate) fn metrics(&self) -> Result<String, Failure> {
        match self.client.metrics() {
            Err(failure) if failure.code == ErrorCode::ProcessGone => {
                self.vm().map(|vm| document_without_process(&vm))
            }
            result => result,
        }
    }

    /// Returns the state of a VM whose process ended without removing the directory.
    fn vm_without_process(&self) -> Result<Vm, Failure> {
        self.check_that_it_has_arrived()?;
        let recorded = self.directory.read_vm()?;
        let detail = format!("process {} no longer exists", recorded.process.id);
        Ok(Vm {
            state: VmState::Stopped,
            stop: Some(Stop {
                reason: StopReason::Failed,
                problem: Some(Problem::new(ErrorCode::ProcessGone, detail)),
                exit_code: None,
            }),
            // The recorded values are those at the start.
            panicked: false,
            memory: None,
            disks: BTreeMap::new(),
            ..recorded
        })
    }

    /// Starts the VM. A stopped VM starts again in a new process.
    pub(crate) fn start(&self) -> Result<(), Failure> {
        let name = self.directory.name();
        match self.vm()?.state {
            VmState::Stopped => self.make_again()?,
            VmState::Paused => {
                return Err(Failure {
                    code: ErrorCode::StateNotAllowed,
                    detail: format!("`{name}` is paused"),
                    fix: Some(format!("resume it with `kiln resume {name}`")),
                });
            }
            VmState::Created | VmState::Running => {}
        }
        self.client.start()
    }

    /// Creates a stopped VM again, from the same spec.
    fn make_again(&self) -> Result<(), Failure> {
        // The spec is from the runtime directory, not from the process, because the guest could
        // have compromised the process.
        let spec = self.recorded()?.spec;
        check_inherited(&spec.descriptors())?;
        self.client.delete()?;
        let lock = self.directory.lock_after_end()?;
        let lock = lock.ok_or_else(|| self.removed_meanwhile())?;
        self.launch(&lock, &CreateVm::new(spec))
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
        match self.vm() {
            Ok(vm) => vm.state == VmState::Stopped,
            Err(failure) => failure.code == ErrorCode::RuntimeDirectoryNotUsable,
        }
    }

    /// Kills the VM and removes its directory. A signal such as Ctrl-C ends this process only
    /// afterwards. Otherwise, the directory could remain without a process, like that of a failed
    /// VM.
    pub(crate) fn remove(&self) -> Result<(), Failure> {
        let _signals = DeferredSignals::block()?;
        let vm = self.directory.read_vm();
        let data = vm.map_or_else(|_| Vec::new(), |vm| VmData::needed_by(&vm.spec));
        if self.is_waiting() {
            self.end_waiting_process()?;
        } else {
            self.client.delete()?;
        }
        // Without a lock, the process of a terminal VM has removed the directory.
        if let Some(lock) = self.directory.lock_after_end()? {
            self.directory.remove(lock)?;
        }
        // The last VM that needs the files removes them.
        for data in data {
            if Self::user_of(&data)?.is_none() {
                data.remove()?;
            }
        }
        Ok(())
    }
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
