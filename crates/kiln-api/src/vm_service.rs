//! Interface between the server and the program with the VMs.

use std::fs::File;
use std::os::fd::OwnedFd;

use crate::{
    AddDisk, AddHostDevice, AddNetwork, AddPmem, AddShare, AddVhostUser, BalloonStatus,
    CreateForks, CreateVm, DumpTarget, EventLog, Forks, MigrationTarget, Problem, ReceiveVm,
    ReclaimedMemory, Saved, SnapshotTarget, UpdateVm, UpgradedConnection, UseMergedLayer, Version,
    Vm, WorkingSet,
};

/// The operations of the API on VMs.
///
/// Each method returns after the operation is complete, unless documented otherwise.
pub trait VmService {
    /// Completes the work that [`Self::create`] postponed until after its response. The server
    /// calls this method before every request, because another client can send one immediately.
    fn finish_creation(&mut self) {}

    /// Begins a pause of the guest, for an operation that requires one. If the pause has to wait,
    /// the server answers other requests, and repeats the call after
    /// [`Server::time_to_repetition`].
    ///
    /// The server performs the operation as soon as the pause is complete, and then calls
    /// [`Self::end_unused_pause`]. If the VM does not exist or needs no pause, the pause is
    /// complete, and the operation returns the error.
    ///
    /// [`Server::time_to_repetition`]: crate::Server::time_to_repetition
    fn begin_pause(&mut self, _name: &str) -> PauseProgress {
        PauseProgress::Complete
    }

    /// Lets the guest continue if the operation after [`Self::begin_pause`] has not used the pause.
    fn end_unused_pause(&mut self, _name: &str) {}

    /// Creates a VM, and starts it if requested. `files` are the open files that the request refers
    /// to as `/dev/fd/N`, with these numbers.
    ///
    /// # Errors
    ///
    /// Fails if the VM cannot be created.
    fn create(
        &mut self,
        request: CreateVm,
        files: Vec<(u32, OwnedFd)>,
    ) -> Result<Creation, Box<Problem>>;

    /// Returns all VMs.
    fn vms(&self) -> Vec<Vm>;

    /// Changes the state of a VM, and returns the VM.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, or if its state does not permit the action.
    fn act(&mut self, name: &str, action: Action) -> Result<Vm, Box<Problem>>;

    /// Changes a running VM, and returns the VM.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support the changes. The changes before the one
    /// that failed remain.
    fn update(&mut self, name: &str, update: UpdateVm) -> Result<Vm, Box<Problem>>;

    /// Adds a disk to a running VM. The ID of the disk is in its spec.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support hotplug, or if the disk is invalid. The
    /// VM is unchanged then.
    fn add_disk(&mut self, name: &str, disk: AddDisk<OwnedFd>) -> Result<Creation, Box<Problem>>;

    /// Starts to merge the layers of a disk that its spec does not contain into an empty file.
    /// [`Self::take_snapshot`] returns the result, and [`Self::cancel_snapshot`] cancels the merge.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, is not forkable or is neither running nor paused, or if it
    /// has no such disk.
    fn merge_unlisted_layers(
        &mut self,
        name: &str,
        id: &str,
        merged: File,
    ) -> Result<(), Box<Problem>>;

    /// Replaces the lowest layers of a disk with a merged layer.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or is not forkable, if it has no such disk, or if the file
    /// does not contain exactly these layers. The VM is unchanged then.
    fn use_merged_layer(
        &mut self,
        name: &str,
        id: &str,
        merged: UseMergedLayer<OwnedFd>,
    ) -> Result<Vm, Box<Problem>>;

    /// Adds a network card to a running VM, like [`Self::add_disk`].
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support hotplug, or if the card is invalid. The
    /// VM is unchanged then.
    fn add_network(
        &mut self,
        name: &str,
        network: AddNetwork<OwnedFd>,
    ) -> Result<Creation, Box<Problem>>;

    /// Adds a shared directory to a running VM, like [`Self::add_disk`].
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support hotplug, or if the directory cannot be
    /// shared. The VM is unchanged then.
    fn add_share(&mut self, name: &str, share: AddShare<OwnedFd>)
    -> Result<Creation, Box<Problem>>;

    /// Adds a vhost-user device to a running VM, like [`Self::add_disk`].
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, does not support hotplug or has private memory, or if the
    /// back end cannot be used. The VM is unchanged then.
    fn add_vhost_user(
        &mut self,
        name: &str,
        device: AddVhostUser<OwnedFd>,
    ) -> Result<Creation, Box<Problem>>;

    /// Adds a pmem device to a running VM, like [`Self::add_disk`].
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support hotplug, or if the image cannot be used.
    /// The VM is unchanged then.
    fn add_pmem(&mut self, name: &str, device: AddPmem<OwnedFd>) -> Result<Creation, Box<Problem>>;

    /// Adds a PCI device of the host to a running VM, like [`Self::add_disk`].
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support hotplug, or if the device cannot be
    /// passed through. The VM is unchanged then.
    fn add_host_device(
        &mut self,
        name: &str,
        device: AddHostDevice<OwnedFd>,
    ) -> Result<Creation, Box<Problem>>;

    /// Requests the guest to release a disk, and does not wait for the guest.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support hotplug, or if it has no such disk.
    fn remove_disk(&mut self, name: &str, id: &str) -> Result<Vm, Box<Problem>>;

    /// Requests the guest to release a network card, and does not wait for the guest.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support hotplug, or if it has no such card.
    fn remove_network(&mut self, name: &str, id: &str) -> Result<Vm, Box<Problem>>;

    /// Requests the guest to release a shared directory, and does not wait for the guest.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support hotplug, or if it has no share with this
    /// tag.
    fn remove_share(&mut self, name: &str, tag: &str) -> Result<Vm, Box<Problem>>;

    /// Requests the guest to release a vhost-user device, and does not wait for the guest.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support hotplug, or if it has no such device.
    fn remove_vhost_user(&mut self, name: &str, id: &str) -> Result<Vm, Box<Problem>>;

    /// Requests the guest to release a pmem device, and does not wait for the guest.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support hotplug, or if it has no such device.
    fn remove_pmem(&mut self, name: &str, id: &str) -> Result<Vm, Box<Problem>>;

    /// Requests the guest to release a PCI device of the host, and does not wait for the guest.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support hotplug, or if it has no such device.
    fn remove_host_device(&mut self, name: &str, id: &str) -> Result<Vm, Box<Problem>>;

    /// Returns the balloon of a VM, and the memory statistics of its guest.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or has no balloon.
    fn balloon(&self, name: &str) -> Result<BalloonStatus, Box<Problem>>;

    /// Reclaims the free memory of a guest.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, has no balloon or is not running.
    fn reclaim_memory(&mut self, name: &str) -> Result<ReclaimedMemory, Box<Problem>>;

    /// Returns the metrics of all VMs in the Prometheus text format, or an empty string without
    /// VMs.
    fn metrics(&self) -> String;

    /// Attaches a client to the console of a VM. The service then owns the connection.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or has no console for clients. The client then receives the
    /// error in an HTTP response.
    fn attach_console(
        &mut self,
        name: &str,
        client: UpgradedConnection,
    ) -> Result<(), Box<Problem>>;

    /// Connects a client to the vsock of a VM. The service then owns the connection.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, has stopped or has no vsock device. The client then receives
    /// the error in an HTTP response.
    fn connect_to_guest(
        &mut self,
        name: &str,
        client: UpgradedConnection,
    ) -> Result<(), Box<Problem>>;

    /// Attaches a debugger to a VM. The service then owns the connection.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, has stopped, is being saved or has a debugger. The client
    /// then receives the error in an HTTP response.
    fn attach_debugger(
        &mut self,
        name: &str,
        client: UpgradedConnection,
    ) -> Result<(), Box<Problem>>;

    /// Returns the event log of a VM. After the VM is deleted, the log remains available and is
    /// closed.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist and never existed.
    fn events(&self, name: &str) -> Result<&EventLog, Box<Problem>>;

    /// Starts a snapshot of a VM. [`Self::take_snapshot`] returns the result.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or cannot be saved.
    fn save(&mut self, name: &str, target: SnapshotTarget) -> Result<(), Box<Problem>>;

    /// Starts a crash dump of a VM. [`Self::take_snapshot`] returns the result, and
    /// [`Self::cancel_snapshot`] cancels the dump.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, or if it is neither running nor paused.
    fn dump(&mut self, name: &str, target: DumpTarget) -> Result<(), Box<Problem>>;

    /// Returns the result of a snapshot once, or `None` while the snapshot is in progress. It must
    /// not be called if [`Self::save`] has failed. The implementation logs an error, because the
    /// client may no longer wait for it.
    fn take_snapshot(&mut self, name: &str) -> Option<Result<Saved, Box<Problem>>>;

    /// Cancels a snapshot in progress, and resumes the VM.
    fn cancel_snapshot(&mut self, name: &str);

    /// Returns whether a migration has released the VM to its destination.
    /// [`Self::cancel_snapshot`] then has no effect, and [`Self::take_snapshot`] will return the
    /// outcome of the migration.
    fn is_released(&self, name: &str) -> bool;

    /// Starts the migration of a VM to another process. [`Self::take_snapshot`] returns the result,
    /// and [`Self::cancel_snapshot`] cancels the migration.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or cannot be migrated.
    fn migrate(&mut self, name: &str, target: MigrationTarget) -> Result<(), Box<Problem>>;

    /// Receives a VM on this connection, and returns after its arrival. The service also sends the
    /// response. If the migration fails later, the process on the other side reports the error.
    ///
    /// # Errors
    ///
    /// Fails if this process already has a VM. The client then receives the error in an HTTP
    /// response.
    fn receive(
        &mut self,
        request: ReceiveVm,
        source: UpgradedConnection,
    ) -> Result<(), Box<Problem>>;

    /// Writes the working set of a VM that was restored from this snapshot.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or was not restored from this snapshot, or if its working set
    /// is unknown.
    fn record_working_set(
        &mut self,
        name: &str,
        snapshot: &str,
        file: File,
    ) -> Result<WorkingSet, Box<Problem>>;

    /// Forks a VM. The children serve the API themselves, with `version` as their version document.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or cannot be forked, or if a resource of a child is missing.
    /// No child exists then.
    fn fork(
        &mut self,
        name: &str,
        request: CreateForks<OwnedFd>,
        version: &Version,
    ) -> Result<Forks, Box<Problem>>;

    /// Kills and removes a VM.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist.
    fn delete(&mut self, name: &str) -> Result<(), Box<Problem>>;
}

/// The result of a request to create a VM or one of its devices.
#[derive(Clone, Debug)]
pub enum Creation {
    /// The VM or the device is new.
    New(Vm),
    /// An identical VM or device already existed.
    Existing(Vm),
}

/// The progress of a pause of the guest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PauseProgress {
    /// An operation that pauses the guest does not wait.
    Complete,
    /// The guest is still waiting for missing memory, and cannot be paused yet.
    Waiting,
}

/// The state changes of a VM.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    /// Start the VM.
    Start,
    /// Stop the VM immediately.
    Stop,
    /// Pause the VM.
    Pause,
    /// Resume the VM.
    Resume,
    /// Request a shutdown from the guest.
    ShutDown,
}
