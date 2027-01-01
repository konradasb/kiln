//! The client of a VM process.
//!
//! It is identical for background VMs and for VMs on another host. Operations beyond the API, such
//! as the start of a new process, are in `background`.

use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use kiln_api::{
    AddDisk, AddHostDevice, AddNetwork, AddPmem, AddShare, AddVhostUser, LayerCounts, WorkingSet,
};
use kiln_api::{BalloonStatus, Dump, Snapshot, UpdateVm, Vm, VmState};
use kiln_error_codes::ErrorCode;
use kiln_sdk::MigrationOptions;
use kiln_sdk::{Client, Error as ClientError, Events, GuestAgent, SnapshotOptions};
use kiln_spec::VmSpec;
use kiln_units::ByteSize;
use kiln_vmm::DeviceKind;

use crate::failure::Failure;
use crate::runtime_directory::VmDirectory;
use crate::{remote_vm, vm_at_socket};

/// The time limit for a request without disk I/O.
const TIMEOUT: Duration = Duration::from_secs(30);

/// The time limit for a request of the metrics. `kiln metrics` waits once for the background VMs
/// and once for the sockets, and Prometheus gives up after 10 s by default.
const METRICS_TIMEOUT: Duration = Duration::from_secs(4);

/// The client of one VM.
#[derive(Clone, Debug)]
pub(crate) struct VmClient {
    /// The client, without a time limit.
    client: Client,
    /// The name of the VM in requests.
    name: String,
    /// The name, the URL or the socket of the VM for messages.
    label: String,
    /// The directory with the record of a background VM.
    directory: Option<VmDirectory>,
}

impl VmClient {
    /// Returns a client of the VM with this name.
    pub(crate) fn new(client: Client, name: String, label: String) -> Self {
        Self {
            client,
            name,
            label,
            directory: None,
        }
    }

    /// Adds the directory with the record of the VM, which knows of its migrations.
    pub(crate) fn recorded_in(self, directory: VmDirectory) -> Self {
        Self {
            directory: Some(directory),
            ..self
        }
    }

    /// Returns the name of the VM.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// Returns the name, the URL or the socket of the VM for messages.
    pub(crate) fn label(&self) -> &str {
        &self.label
    }

    /// Returns a client whose requests end once `cancellation` is readable.
    pub(crate) fn cancelled_by(&self, cancellation: OwnedFd) -> Self {
        Self {
            client: self.client.clone().with_cancellation(cancellation),
            ..self.clone()
        }
    }

    /// Returns the client for requests that complete quickly.
    pub(crate) fn quick(&self) -> Client {
        self.client.clone().with_timeout(TIMEOUT)
    }

    /// Returns the current state of the VM. The error is that of the client, which shows whether
    /// the process has ended.
    pub(crate) fn vm(&self, timeout: Duration) -> Result<Vm, ClientError> {
        // Commands read the state repeatedly while they wait, which is not worth a span.
        let client = self.client.clone().with_trace_context("");
        let client = client.with_timeout(timeout);
        ask(|| client.vm(&self.name))
    }

    /// Returns the current state of the VM.
    pub(crate) fn describe(&self) -> Result<Vm, Failure> {
        self.vm(TIMEOUT).map_err(|error| self.failure(error))
    }

    /// Starts the VM.
    pub(crate) fn start(&self) -> Result<(), Failure> {
        self.request(Client::start).map(drop)
    }

    /// Requests a shutdown of the guest. Succeeds if the VM process has ended.
    pub(crate) fn shut_down(&self) -> Result<(), Failure> {
        unless_gone(ask(|| self.quick().shut_down(&self.name)))
    }

    /// Kills the VM. Succeeds if the VM process has ended.
    pub(crate) fn stop(&self) -> Result<(), Failure> {
        unless_gone(ask(|| self.quick().stop(&self.name)))
    }

    /// Kills the VM and ends its process. Succeeds if the process has ended.
    pub(crate) fn delete(&self) -> Result<(), Failure> {
        unless_gone(ask(|| self.quick().delete(&self.name)))
    }

    /// Pauses the VM.
    pub(crate) fn pause(&self) -> Result<(), Failure> {
        self.request(Client::pause).map(drop)
    }

    /// Resumes the VM.
    pub(crate) fn resume(&self) -> Result<(), Failure> {
        self.request(Client::resume).map(drop)
    }

    /// Changes the VM.
    pub(crate) fn update(&self, update: &UpdateVm) -> Result<(), Failure> {
        self.request(|client, name| client.update(name, update))
            .map(drop)
    }

    /// Requests the guest to release a device in the spec of the VM. An unknown ID is reported by
    /// the VM. An ID takes precedence over the same tag of a shared directory.
    pub(crate) fn request_removal(&self, id: &str, spec: &VmSpec) -> Result<(), Failure> {
        let removed = self.request(|client, name| match kind_of(id, spec) {
            Some(DeviceKind::Network) => client.remove_network(name, id),
            Some(DeviceKind::Host) => client.remove_host_device(name, id),
            Some(DeviceKind::VhostUser) => client.remove_vhost_user(name, id),
            Some(DeviceKind::Pmem) => client.remove_pmem(name, id),
            Some(DeviceKind::Share) => client.remove_share(name, id),
            Some(DeviceKind::Disk) | None => client.remove_disk(name, id),
        });
        removed.map(drop)
    }

    /// Waits until the guest has released a device. `spec` is the one before the request.
    pub(crate) fn wait_for_removal(
        &self,
        id: &str,
        spec: &VmSpec,
        timeout: Duration,
    ) -> Result<(), ClientError> {
        let client = self.quick();
        if kind_of(id, spec) == Some(DeviceKind::Share) {
            client.wait_for_share_removal(&self.name, id, timeout)
        } else {
            client.wait_for_removal(&self.name, id, timeout)
        }
    }

    /// Reclaims the free memory of the guest, and returns its size.
    pub(crate) fn reclaim_memory(&self) -> Result<ByteSize, Failure> {
        self.request(Client::reclaim_memory)
    }

    /// Returns the state of the balloon.
    pub(crate) fn balloon(&self) -> Result<BalloonStatus, Failure> {
        self.request(Client::balloon)
    }

    /// Returns the metrics of the VM in the Prometheus text format.
    pub(crate) fn metrics(&self) -> Result<String, Failure> {
        let client = self.client.clone().with_timeout(METRICS_TIMEOUT);
        ask(|| client.metrics()).map_err(|error| self.failure(error))
    }

    /// Returns all past events of the VM after the one with this number, followed by new ones.
    pub(crate) fn events(&self, after: Option<u64>) -> Result<Events, Failure> {
        self.request(|client, name| client.events(name, after))
    }

    /// Connects to the console of the VM.
    pub(crate) fn console(&self) -> Result<UnixStream, Failure> {
        self.request(Client::console)
    }

    /// Attaches a debugger to the VM.
    pub(crate) fn debugger(&self) -> Result<UnixStream, Failure> {
        self.request(Client::debugger)
    }

    /// Returns the client of the guest agent, which uses the API.
    pub(crate) fn agent(&self) -> GuestAgent {
        self.client.guest_agent(&self.name)
    }

    /// Saves the VM to a new directory.
    pub(crate) fn save(
        &self,
        directory: &Path,
        options: &SnapshotOptions,
    ) -> Result<Snapshot, Failure> {
        // A failed first attempt leaves no files, so a retry is safe.
        let result = ask(|| self.client.create_snapshot(&self.name, directory, options));
        result.map_err(|error| self.failure(error))
    }

    /// Writes a snapshot of the VM to an open file, as a stream.
    pub(crate) fn save_to_stream(
        &self,
        output: impl AsFd,
        options: &SnapshotOptions,
    ) -> Result<Snapshot, Failure> {
        // A retry is not possible, because the output may already contain a part of the stream.
        let result = self.client.stream_snapshot(&self.name, output, options);
        result.map_err(|error| self.failure(error))
    }

    /// Writes a crash dump of the VM to a new file.
    pub(crate) fn dump(&self, path: &Path) -> Result<Dump, Failure> {
        // A failed first attempt leaves no file, so a retry is safe.
        let result = ask(|| self.client.create_dump(&self.name, path));
        result.map_err(|error| self.failure(error))
    }

    /// Writes a crash dump of the VM to an open file, as a stream.
    pub(crate) fn dump_to_stream(&self, output: impl AsFd) -> Result<Dump, Failure> {
        // A retry is not possible, because the output may already contain a part of the dump.
        let result = self.client.stream_dump(&self.name, output);
        result.map_err(|error| self.failure(error))
    }

    /// Sends a request that completes quickly.
    fn request<T>(
        &self,
        request: impl Fn(&Client, &str) -> Result<T, ClientError>,
    ) -> Result<T, Failure> {
        let client = self.quick();
        ask(|| request(&client, &self.name)).map_err(|error| self.failure(error))
    }

    /// Returns the failure of a request that requires the VM process.
    pub(crate) fn failure(&self, error: ClientError) -> Failure {
        if !is_gone(&error) {
            return self.with_start(error.into());
        }
        if let Some(failure) = self.guest_elsewhere() {
            return Failure {
                code: ErrorCode::ProcessGone,
                ..failure
            };
        }
        let label = &self.label;
        let (detail, fix) = if vm_at_socket::is_path(label) {
            (
                // There may never have been a process, for example with a wrong path.
                format!("no process listens on the socket `{label}`"),
                "check the path, or start the process again, for example with its service"
                    .to_owned(),
            )
        } else {
            (
                format!("the process of `{label}` has ended"),
                format!("start the VM again with `kiln start {label}`"),
            )
        };
        Failure {
            code: ErrorCode::ProcessGone,
            detail,
            fix: Some(fix),
        }
    }

    /// Returns the failure for a stopped VM whose guest runs at the destination of a migration, or
    /// may run there. `kiln start` refuses such a VM.
    fn guest_elsewhere(&self) -> Option<Failure> {
        let directory = self.directory.as_ref()?;
        if let Err(failure) = directory.check_not_migrated(&directory.read_vm().ok()?) {
            return Some(failure);
        }
        // `kiln migrate` itself knows the outcome of its own migration.
        let unfinished = directory.unfinished_migration().ok()??;
        Some(unfinished.failure(&self.name, VmState::Stopped))
    }

    /// Adds the name of the VM and the fix to the failure of a request that requires a guest, if
    /// the VM has stopped. The process of a VM does not know that a command can start it again.
    fn with_start(&self, failure: Failure) -> Failure {
        let label = &self.label;
        // `kiln start` does not accept every URL or socket of a stopped VM.
        let can_start = !remote_vm::is_url(label) && !vm_at_socket::is_path(label);
        let problem = failure.detail.strip_prefix("the VM ");
        let problem = problem
            .filter(|text| text.starts_with("has stopped") || text.starts_with("is stopped"));
        match problem {
            Some(problem)
                if can_start
                    && failure.code == ErrorCode::StateNotAllowed
                    && failure.fix.is_none() =>
            {
                self.guest_elsewhere().unwrap_or_else(|| Failure {
                    detail: format!("`{label}` {problem}"),
                    fix: Some(format!("start the VM again with `kiln start {label}`")),
                    ..failure
                })
            }
            _ => failure,
        }
    }
}

/// Returns the kind of the device with this ID, if there is one. The ID of any other device takes
/// precedence over the same tag of a shared directory.
fn kind_of(id: &str, spec: &VmSpec) -> Option<DeviceKind> {
    let mut kinds = DeviceKind::WITH_DISTINCT_IDS
        .into_iter()
        .chain([DeviceKind::Share]);
    kinds.find(|kind| kind.ids(spec).contains(&Some(id)))
}

/// Requests with files of this host, for its own VMs.
impl VmClient {
    /// Returns the client without a time limit, for requests whose duration depends on the size of
    /// the guest memory.
    pub(crate) fn patient(&self) -> &Client {
        &self.client
    }

    // The additions have no time limit. A guest that still loads its memory delays them, and the VM
    // process adds the device even if the client has left. The device would then not be recorded.

    /// Adds a disk with open files. The error is that of the client, which shows whether the VM can
    /// have the disk.
    pub(crate) fn add_disk(&self, disk: AddDisk<OwnedFd>) -> Result<Vm, ClientError> {
        self.client.add_disk_with_files(&self.name, disk)
    }

    /// Merges the layers of a disk that its spec does not contain into a new file.
    pub(crate) fn merge_unlisted_layers(
        &self,
        id: &str,
        path: &Path,
    ) -> Result<LayerCounts, Failure> {
        // A failed first attempt leaves no file, so a retry is safe.
        let result = ask(|| self.client.merge_unlisted_layers(&self.name, id, path));
        result.map_err(|error| self.failure(error))
    }

    /// Replaces the lowest layers of a disk with a merged layer. The error is that of the client,
    /// which shows whether the VM can use the file. There is no time limit, as for
    /// [`VmClient::add_disk`].
    pub(crate) fn use_merged_layer(
        &self,
        id: &str,
        count: usize,
        path: &Path,
    ) -> Result<Vm, ClientError> {
        ask(|| self.client.use_merged_layer(&self.name, id, count, path))
    }

    /// Adds a network card with open files.
    pub(crate) fn add_network(&self, network: AddNetwork<OwnedFd>) -> Result<Vm, ClientError> {
        self.client.add_network_with_files(&self.name, network)
    }

    /// Adds an open shared directory.
    pub(crate) fn add_share(&self, share: AddShare<OwnedFd>) -> Result<Vm, ClientError> {
        self.client.add_share_with_files(&self.name, share)
    }

    /// Adds a vhost-user device with a connection to its back end, whose replies can take 5 s.
    pub(crate) fn add_vhost_user(&self, device: AddVhostUser<OwnedFd>) -> Result<Vm, ClientError> {
        self.client.add_vhost_user_with_files(&self.name, device)
    }

    /// Adds a pmem device with an open image.
    pub(crate) fn add_pmem(&self, device: AddPmem<OwnedFd>) -> Result<Vm, ClientError> {
        self.client.add_pmem_with_files(&self.name, device)
    }

    /// Adds a PCI device of the host with open files. The kernel pins the whole memory of the guest
    /// first.
    pub(crate) fn add_host_device(
        &self,
        device: AddHostDevice<OwnedFd>,
    ) -> Result<Vm, ClientError> {
        self.client.add_host_device_with_files(&self.name, device)
    }

    /// Migrates the VM to the process of another client.
    pub(crate) fn migrate(
        &self,
        destination: &Client,
        options: &MigrationOptions,
    ) -> Result<Vm, Failure> {
        // A second attempt could not know whether the first one has moved the VM.
        let result = self.client.migrate(&self.name, destination, options);
        result.map_err(|error| match &error {
            // The process at the destination is absent, not that of the VM.
            ClientError::NotConnected { socket, .. }
                if Some(socket.as_path()) == destination.socket() =>
            {
                error.into()
            }
            ClientError::Interrupted(_) if self.vm(TIMEOUT).is_err_and(|error| is_gone(&error)) => {
                self.ended_during_migration()
            }
            _ => self.failure(error),
        })
    }

    /// Returns the failure for a migration during which the process of the VM has ended. The
    /// process can have released the VM before.
    fn ended_during_migration(&self) -> Failure {
        let label = &self.label;
        let fix = if vm_at_socket::is_path(label) {
            "check the destination. If the VM does not run there, end the process there first, and \
             then start the VM here again"
                .to_owned()
        } else {
            format!(
                "check the destination. If the VM runs there, remove it here with `kiln rm \
                 {label}`. Otherwise, end the process there first, and then start the VM here with \
                 `kiln start {label}`"
            )
        };
        Failure {
            code: ErrorCode::MigrationOutcomeUnknown,
            detail: format!(
                "the process of `{label}` ended during the migration, so the VM may run at the \
                 destination"
            ),
            fix: Some(fix),
        }
    }

    /// Records the working set of the VM in the snapshot from which it was restored.
    pub(crate) fn record_working_set(&self, directory: &Path) -> Result<WorkingSet, Failure> {
        self.request(|client, name| client.record_working_set(name, directory))
    }
}

/// Sends a request, and repeats it once if the connection breaks. This occurs if the process is
/// just ending, and the second attempt then reports its absence. All requests are idempotent.
///
/// The error of a second attempt that sent nothing says nothing about the first one, so the result
/// is then the error of the first one.
fn ask<T>(request: impl Fn() -> Result<T, ClientError>) -> Result<T, ClientError> {
    match request() {
        Err(ClientError::Interrupted(first)) => request().map_err(|second| {
            if is_unsent(&second) {
                ClientError::Interrupted(first)
            } else {
                second
            }
        }),
        result => result,
    }
}

/// Returns whether the client could not prepare the request, so the VM has not received it.
fn is_unsent(error: &ClientError) -> bool {
    matches!(
        error,
        ClientError::Overlay { .. } | ClientError::InvalidRequest(_)
    )
}

/// Converts the absence of the process to success, for a request with nothing left to do.
fn unless_gone<T>(result: Result<T, ClientError>) -> Result<(), Failure> {
    match result {
        Err(error) if is_gone(&error) => Ok(()),
        result => Ok(result.map(drop)?),
    }
}

/// Returns whether no process serves the socket of a VM on this host.
pub(crate) fn is_gone(error: &ClientError) -> bool {
    let ClientError::NotConnected { source, .. } = error else {
        return false;
    };
    matches!(
        source.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

/// Returns whether the VM certainly has no use for the new files in a failed request: it has not
/// received or has refused the request, or it has no process. After any other error, the VM may use
/// the files.
pub(crate) fn leaves_files_unused(error: &ClientError) -> bool {
    matches!(error, ClientError::Problem(_)) || is_unsent(error) || is_gone(error)
}

#[cfg(test)]
mod tests;
