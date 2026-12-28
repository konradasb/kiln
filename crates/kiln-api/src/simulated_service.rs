//! Simulated VM service for tests of the server and its clients.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::OwnedFd;
use std::thread;

use kiln_error_codes::ErrorCode;
use kiln_spec::{DeadlineSpec, VmSpec};
use kiln_units::ByteSize;

use crate::{
    Action, AddDisk, AddHostDevice, AddNetwork, AddPmem, AddShare, AddVhostUser, BalloonStatus,
    Change, CreateForks, CreateVm, Creation, DumpTarget, EventLog, ForkedChild, Forks,
    GuestMemoryUse, HostProcess, LayerCounts, MigrationTarget, PauseProgress, Problem, ReceiveVm,
    ReclaimedMemory, Saved, Snapshot, SnapshotTarget, Stop, StopReason, UpdateVm,
    UpgradedConnection, UseMergedLayer, Version, Vm, VmCpu, VmDeadline, VmDisk, VmOrigin,
    VmService, VmState, WorkingSet,
};

/// A service with at most one VM, whose state changes immediately on request.
#[derive(Debug, Default)]
pub struct SimulatedService {
    /// The VM, if there is one.
    pub vm: Option<Vm>,
    /// The events of the VM.
    pub events: EventLog,
    /// The progress of a snapshot. The snapshot is written once this is [`SavingState::Done`].
    pub saving: SavingState,
    /// The result of the operation in progress, if it is a merge of layers and not a snapshot.
    pub merged: Option<LayerCounts>,
    /// The number of further checks after which a pause of the guest no longer waits.
    pub checks_until_pause: u32,
    /// Whether a pause was begun, and its operation has not ended yet.
    pub is_pausing: bool,
}

/// The progress of a snapshot in a [`SimulatedService`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SavingState {
    /// No snapshot was requested.
    #[default]
    Idle,
    /// The snapshot is in progress.
    Writing,
    /// The snapshot is complete.
    Done,
}

impl VmService for SimulatedService {
    fn begin_pause(&mut self, _name: &str) -> PauseProgress {
        self.is_pausing = true;
        match self.checks_until_pause.checked_sub(1) {
            Some(rest) => {
                self.checks_until_pause = rest;
                PauseProgress::Waiting
            }
            None => PauseProgress::Complete,
        }
    }

    fn end_unused_pause(&mut self, _name: &str) {
        self.is_pausing = false;
    }

    fn create(
        &mut self,
        request: CreateVm,
        _files: Vec<(u32, OwnedFd)>,
    ) -> Result<Creation, Box<Problem>> {
        if let Some(vm) = &self.vm {
            return Ok(Creation::Existing(vm.clone()));
        }
        let spec = match request.origin {
            VmOrigin::Spec(spec) => *spec,
            VmOrigin::Snapshot(_) => VmSpec::default(),
        };
        let vm = Vm {
            name: spec.name.clone().unwrap_or_default(),
            state: if request.start {
                VmState::Running
            } else {
                VmState::Created
            },
            stop: None,
            panicked: false,
            memory: None,
            cpu: Some(VmCpu {
                count: spec.cpu.count,
            }),
            deadline: spec.lifecycle.deadline.and_then(new_deadline),
            process: HostProcess { id: 1 },
            addresses: BTreeMap::new(),
            disks: BTreeMap::new(),
            spec,
        };
        self.vm = Some(vm.clone());
        self.events.record(Change::Created);
        Ok(Creation::New(vm))
    }

    fn vms(&self) -> Vec<Vm> {
        self.vm.iter().cloned().collect()
    }

    fn act(&mut self, name: &str, action: Action) -> Result<Vm, Box<Problem>> {
        let vm = self.vm.as_mut().filter(|vm| vm.name == name);
        let vm = vm.ok_or_else(|| Problem::no_vm(name))?;
        let stop = Stop {
            reason: StopReason::Killed,
            problem: None,
            exit_code: None,
        };
        let (state, change) = match action {
            Action::Start => (VmState::Running, Change::Started),
            Action::Resume => (VmState::Running, Change::Resumed),
            Action::Pause => (VmState::Paused, Change::Paused),
            Action::Stop | Action::ShutDown => (VmState::Stopped, Change::Stopped { stop }),
        };
        vm.state = state;
        self.events.record(change);
        Ok(vm.clone())
    }

    /// The simulated guest reaches every requested size at once.
    fn update(&mut self, name: &str, update: UpdateVm) -> Result<Vm, Box<Problem>> {
        let vm = self.vm.as_mut().filter(|vm| vm.name == name);
        let vm = vm.ok_or_else(|| Problem::no_vm(name))?;
        if let Some(count) = update.cpu.and_then(|cpu| cpu.count) {
            vm.spec.cpu.count = count;
            vm.cpu = Some(VmCpu { count });
        }
        if let Some(size) = update.memory.and_then(|memory| memory.size) {
            vm.spec.memory.size = size;
        }
        if let Some(size) = update.balloon.and_then(|balloon| balloon.size) {
            let no_balloon = || Problem::new(ErrorCode::NoBalloon, "the VM has no balloon");
            vm.spec.balloon.as_mut().ok_or_else(no_balloon)?.size = size;
        }
        if let Some(deadline) = update.lifecycle.and_then(|lifecycle| lifecycle.deadline) {
            vm.deadline = new_deadline(deadline);
            vm.spec.lifecycle.deadline = vm.deadline.and(Some(deadline));
        }
        for (id, disk) in update.disks {
            vm.disks.extend(disk.size.map(|size| (id, VmDisk { size })));
        }
        Ok(vm.clone())
    }

    /// Writes the ID of the disk into the file that the guest writes to, if there is one.
    fn add_disk(&mut self, name: &str, new: AddDisk<OwnedFd>) -> Result<Creation, Box<Problem>> {
        let AddDisk {
            disk,
            image,
            server_directory: _,
            overlay,
        } = new;
        let vm = self.vm.as_mut().filter(|vm| vm.name == name);
        let vm = vm.ok_or_else(|| Problem::no_vm(name))?;
        if vm.spec.disks.contains(&disk) {
            return Ok(Creation::Existing(vm.clone()));
        }
        if vm.spec.disks.iter().any(|other| other.id == disk.id) {
            return Err(another_device());
        }
        let id = disk.id.clone().unwrap_or_default();
        let written = overlay.map_or(image, |overlay| overlay.writable);
        let _ = File::from(written).write_all(id.as_bytes());
        vm.spec.disks.push(disk);
        self.events.record(Change::DiskAdded { disk: id });
        Ok(Creation::New(vm.clone()))
    }

    /// Writes the ID of the disk into the file, as if it were a layer above those in the spec.
    fn merge_unlisted_layers(
        &mut self,
        name: &str,
        id: &str,
        mut merged: File,
    ) -> Result<(), Box<Problem>> {
        let vm = self.vm.as_ref().filter(|vm| vm.name == name);
        let vm = vm.ok_or_else(|| Problem::no_vm(name))?;
        let mut disks = vm.spec.disks.iter();
        let disk = disks.find(|disk| disk.id.as_deref() == Some(id));
        self.merged = Some(LayerCounts {
            listed: disk.ok_or_else(no_device)?.layers.len(),
            unlisted: 1,
        });
        let _ = merged.write_all(id.as_bytes());
        self.saving = SavingState::Writing;
        Ok(())
    }

    /// Replaces the layers in the spec without a check of the file.
    fn use_merged_layer(
        &mut self,
        name: &str,
        id: &str,
        merged: UseMergedLayer<OwnedFd>,
    ) -> Result<Vm, Box<Problem>> {
        let vm = self.vm.as_mut().filter(|vm| vm.name == name);
        let vm = vm.ok_or_else(|| Problem::no_vm(name))?;
        let mut disks = vm.spec.disks.iter_mut();
        let disk = disks.find(|disk| disk.id.as_deref() == Some(id));
        let layers = &mut disk.ok_or_else(no_device)?.layers;
        if layers.first() != Some(&merged.path) {
            layers.splice(..merged.count.min(layers.len()), [merged.path]);
        }
        Ok(vm.clone())
    }

    /// Writes the ID of the card into the device.
    fn add_network(
        &mut self,
        name: &str,
        new: AddNetwork<OwnedFd>,
    ) -> Result<Creation, Box<Problem>> {
        let vm = self.vm.as_mut().filter(|vm| vm.name == name);
        let vm = vm.ok_or_else(|| Problem::no_vm(name))?;
        if vm.spec.networks.contains(&new.network) {
            return Ok(Creation::Existing(vm.clone()));
        }
        let mut cards = vm.spec.networks.iter();
        if cards.any(|other| other.id == new.network.id) {
            return Err(another_device());
        }
        let id = new.network.id.clone().unwrap_or_default();
        let _ = File::from(new.device).write_all(id.as_bytes());
        vm.spec.networks.push(new.network);
        self.events.record(Change::NetworkAdded { network: id });
        Ok(Creation::New(vm.clone()))
    }

    /// Ignores the directory.
    fn add_share(&mut self, name: &str, new: AddShare<OwnedFd>) -> Result<Creation, Box<Problem>> {
        let vm = self.vm.as_mut().filter(|vm| vm.name == name);
        let vm = vm.ok_or_else(|| Problem::no_vm(name))?;
        if vm.spec.shares.contains(&new.share) {
            return Ok(Creation::Existing(vm.clone()));
        }
        let mut shares = vm.spec.shares.iter();
        if shares.any(|other| other.tag == new.share.tag) {
            return Err(another_device());
        }
        let share = new.share.tag.clone().unwrap_or_default();
        vm.spec.shares.push(new.share);
        self.events.record(Change::ShareAdded { share });
        Ok(Creation::New(vm.clone()))
    }

    /// Ignores the files.
    fn add_vhost_user(
        &mut self,
        name: &str,
        new: AddVhostUser<OwnedFd>,
    ) -> Result<Creation, Box<Problem>> {
        let vm = self.vm.as_mut().filter(|vm| vm.name == name);
        let vm = vm.ok_or_else(|| Problem::no_vm(name))?;
        if vm.spec.vhost_user.contains(&new.vhost_user) {
            return Ok(Creation::Existing(vm.clone()));
        }
        let mut devices = vm.spec.vhost_user.iter();
        if devices.any(|other| other.id == new.vhost_user.id) {
            return Err(another_device());
        }
        let vhost_user = new.vhost_user.id.clone().unwrap_or_default();
        vm.spec.vhost_user.push(new.vhost_user);
        self.events.record(Change::VhostUserAdded { vhost_user });
        Ok(Creation::New(vm.clone()))
    }

    /// Ignores the image.
    fn add_pmem(&mut self, name: &str, new: AddPmem<OwnedFd>) -> Result<Creation, Box<Problem>> {
        let vm = self.vm.as_mut().filter(|vm| vm.name == name);
        let vm = vm.ok_or_else(|| Problem::no_vm(name))?;
        if vm.spec.pmem.contains(&new.pmem) {
            return Ok(Creation::Existing(vm.clone()));
        }
        let mut devices = vm.spec.pmem.iter();
        if devices.any(|other| other.id == new.pmem.id) {
            return Err(another_device());
        }
        let pmem = new.pmem.id.clone().unwrap_or_default();
        vm.spec.pmem.push(new.pmem);
        self.events.record(Change::PmemAdded { pmem });
        Ok(Creation::New(vm.clone()))
    }

    /// Writes the ID of the device into its file.
    fn add_host_device(
        &mut self,
        name: &str,
        new: AddHostDevice<OwnedFd>,
    ) -> Result<Creation, Box<Problem>> {
        let vm = self.vm.as_mut().filter(|vm| vm.name == name);
        let vm = vm.ok_or_else(|| Problem::no_vm(name))?;
        if vm.spec.host_devices.contains(&new.host_device) {
            return Ok(Creation::Existing(vm.clone()));
        }
        let mut devices = vm.spec.host_devices.iter();
        if devices.any(|other| other.id == new.host_device.id) {
            return Err(another_device());
        }
        let host_device = new.host_device.id.clone().unwrap_or_default();
        let _ = File::from(new.device).write_all(host_device.as_bytes());
        vm.spec.host_devices.push(new.host_device);
        self.events.record(Change::HostDeviceAdded { host_device });
        Ok(Creation::New(vm.clone()))
    }

    /// The simulated guest releases the disk at once.
    fn remove_disk(&mut self, name: &str, id: &str) -> Result<Vm, Box<Problem>> {
        let vm = self.vm.as_mut().filter(|vm| vm.name == name);
        let vm = vm.ok_or_else(|| Problem::no_vm(name))?;
        let before = vm.clone();
        vm.spec.disks.retain(|disk| disk.id.as_deref() != Some(id));
        if vm.spec.disks.len() == before.spec.disks.len() {
            return Err(no_device());
        }
        let disk = id.to_owned();
        self.events.record(Change::DiskRemoved { disk });
        Ok(before)
    }

    /// The simulated guest releases the card at once.
    fn remove_network(&mut self, name: &str, id: &str) -> Result<Vm, Box<Problem>> {
        let vm = self.vm.as_mut().filter(|vm| vm.name == name);
        let vm = vm.ok_or_else(|| Problem::no_vm(name))?;
        let before = vm.clone();
        vm.spec
            .networks
            .retain(|card| card.id.as_deref() != Some(id));
        if vm.spec.networks.len() == before.spec.networks.len() {
            return Err(no_device());
        }
        let network = id.to_owned();
        self.events.record(Change::NetworkRemoved { network });
        Ok(before)
    }

    /// The simulated guest releases the directory at once.
    fn remove_share(&mut self, name: &str, tag: &str) -> Result<Vm, Box<Problem>> {
        let vm = self.vm.as_mut().filter(|vm| vm.name == name);
        let vm = vm.ok_or_else(|| Problem::no_vm(name))?;
        let before = vm.clone();
        let shares = &mut vm.spec.shares;
        shares.retain(|share| share.tag.as_deref() != Some(tag));
        if shares.len() == before.spec.shares.len() {
            return Err(no_device());
        }
        let share = tag.to_owned();
        self.events.record(Change::ShareRemoved { share });
        Ok(before)
    }

    /// The simulated guest releases the device at once.
    fn remove_vhost_user(&mut self, name: &str, id: &str) -> Result<Vm, Box<Problem>> {
        let vm = self.vm.as_mut().filter(|vm| vm.name == name);
        let vm = vm.ok_or_else(|| Problem::no_vm(name))?;
        let before = vm.clone();
        let devices = &mut vm.spec.vhost_user;
        devices.retain(|device| device.id.as_deref() != Some(id));
        if devices.len() == before.spec.vhost_user.len() {
            return Err(no_device());
        }
        let vhost_user = id.to_owned();
        self.events.record(Change::VhostUserRemoved { vhost_user });
        Ok(before)
    }

    /// The simulated guest releases the device at once.
    fn remove_pmem(&mut self, name: &str, id: &str) -> Result<Vm, Box<Problem>> {
        let vm = self.vm.as_mut().filter(|vm| vm.name == name);
        let vm = vm.ok_or_else(|| Problem::no_vm(name))?;
        let before = vm.clone();
        let devices = &mut vm.spec.pmem;
        devices.retain(|device| device.id.as_deref() != Some(id));
        if devices.len() == before.spec.pmem.len() {
            return Err(no_device());
        }
        let pmem = id.to_owned();
        self.events.record(Change::PmemRemoved { pmem });
        Ok(before)
    }

    /// The simulated guest releases the device at once.
    fn remove_host_device(&mut self, name: &str, id: &str) -> Result<Vm, Box<Problem>> {
        let vm = self.vm.as_mut().filter(|vm| vm.name == name);
        let vm = vm.ok_or_else(|| Problem::no_vm(name))?;
        let before = vm.clone();
        let devices = &mut vm.spec.host_devices;
        devices.retain(|device| device.id.as_deref() != Some(id));
        if devices.len() == before.spec.host_devices.len() {
            return Err(no_device());
        }
        let host_device = id.to_owned();
        self.events
            .record(Change::HostDeviceRemoved { host_device });
        Ok(before)
    }

    fn metrics(&self) -> String {
        let count = self.vm.iter().count();
        format!("vms {count}\n")
    }

    fn balloon(&self, name: &str) -> Result<BalloonStatus, Box<Problem>> {
        let vm = self.vm.as_ref().filter(|vm| vm.name == name);
        let vm = vm.ok_or_else(|| Problem::no_vm(name))?;
        let no_balloon = || Problem::new(ErrorCode::NoBalloon, "the VM has no balloon");
        let balloon = vm.spec.balloon.ok_or_else(no_balloon)?;
        Ok(BalloonStatus {
            size: balloon.size,
            actual_size: balloon.size,
            guest: (vm.state == VmState::Running).then(|| GuestMemoryUse {
                total: Some(vm.spec.memory.size),
                ..GuestMemoryUse::default()
            }),
        })
    }

    /// A quarter of the guest memory is free.
    fn reclaim_memory(&mut self, name: &str) -> Result<ReclaimedMemory, Box<Problem>> {
        let size = self.balloon(name)?.guest.and_then(|guest| guest.total);
        let not_running = || Problem::new(ErrorCode::StateNotAllowed, "the VM is not running");
        let size = size.ok_or_else(not_running)?.as_u64() / 4;
        Ok(ReclaimedMemory {
            size: ByteSize::from_bytes(size),
        })
    }

    /// The console sends a greeting, echoes what the client has sent already, and closes.
    fn attach_console(
        &mut self,
        name: &str,
        mut client: UpgradedConnection,
    ) -> Result<(), Box<Problem>> {
        self.vm
            .as_ref()
            .filter(|vm| vm.name == name)
            .ok_or_else(|| Problem::no_vm(name))?;
        let output = [&client.greeting[..], b"hello ", &client.input].concat();
        // The client may have disconnected.
        let _ = client.stream.write_all(&output);
        Ok(())
    }

    /// The debugger is acknowledged, receives what it has sent already, and is detached.
    fn attach_debugger(
        &mut self,
        name: &str,
        mut client: UpgradedConnection,
    ) -> Result<(), Box<Problem>> {
        let vm = self.vm.as_ref().filter(|vm| vm.name == name);
        vm.ok_or_else(|| Problem::no_vm(name))?;
        let output = [&client.greeting[..], b"+", &client.input].concat();
        // The client may have disconnected.
        let _ = client.stream.write_all(&output);
        Ok(())
    }

    /// Port 1024 of the guest is open, and repeats what it receives. All other ports are closed.
    fn connect_to_guest(
        &mut self,
        name: &str,
        client: UpgradedConnection,
    ) -> Result<(), Box<Problem>> {
        let vm = self.vm.as_ref().filter(|vm| vm.name == name);
        let vm = vm.ok_or_else(|| Problem::no_vm(name))?;
        if vm.spec.vsock.is_none() {
            let problem = Problem::new(ErrorCode::NoVsock, "the VM has no vsock device");
            return Err(Box::new(problem));
        }
        thread::spawn(move || serve_guest_port(&client));
        Ok(())
    }

    /// Writes the name of each file into the file, and the names of the disks into a stream.
    fn save(&mut self, name: &str, target: SnapshotTarget) -> Result<(), Box<Problem>> {
        if self.saving == SavingState::Writing {
            let detail = "a snapshot of the VM is in progress";
            return Err(Box::new(Problem::new(
                ErrorCode::SnapshotInProgress,
                detail,
            )));
        }
        self.act(name, Action::Pause)?;
        let mut files = match target {
            SnapshotTarget::Files(files) => files,
            SnapshotTarget::Stream(mut stream) => {
                let _ = stream.output.write_all(&stream.preamble);
                let _ = write!(stream.output, "stream of {:?}", stream.disks);
                self.saving = SavingState::Writing;
                return Ok(());
            }
        };
        // The test sees the missing contents if the client sent unsuitable files.
        let _ = files.state.write_all(b"state");
        let _ = files.memory.write_all(b"memory");
        if let Some((parent, mut changed_pages)) = files.incremental {
            let _ = changed_pages.write_all(parent.as_bytes());
        }
        for (id, mut file) in files.disks {
            let _ = file.write_all(id.as_bytes());
        }
        self.saving = SavingState::Writing;
        Ok(())
    }

    fn dump(&mut self, name: &str, target: DumpTarget) -> Result<(), Box<Problem>> {
        self.act(name, Action::Pause)?;
        let (mut output, preamble) = match target {
            DumpTarget::File(file) => (file, Vec::new()),
            DumpTarget::Stream { output, preamble } => (output, preamble),
        };
        let _ = output.write_all(&preamble);
        let _ = output.write_all(b"dump");
        self.saving = SavingState::Writing;
        Ok(())
    }

    fn take_snapshot(&mut self, _name: &str) -> Option<Result<Saved, Box<Problem>>> {
        if self.saving != SavingState::Done {
            return None;
        }
        self.saving = SavingState::Idle;
        if let Some(counts) = self.merged.take() {
            return Some(Ok(Saved::Layers(counts)));
        }
        Some(Ok(Saved::Snapshot(Snapshot {
            id: "0".repeat(32),
            parent: None,
            kiln: "1.2.3".to_owned(),
            architecture: "x86_64".to_owned(),
            created: "2026-12-22T09:00:00.000Z".to_owned(),
            memory_size: ByteSize::from_mib(512),
            disks: Vec::new(),
        })))
    }

    /// Writes the maximum pause and the IDs of the copied overlays to the connection.
    fn migrate(&mut self, name: &str, mut target: MigrationTarget) -> Result<(), Box<Problem>> {
        self.act(name, Action::Stop)?;
        let _ = write!(target.connection, "{:?}", target.max_pause);
        for disk in target.copy_overlays {
            let _ = write!(target.connection, " {disk}");
        }
        self.saving = SavingState::Done;
        Ok(())
    }

    /// Creates a VM with the name in the overrides.
    fn receive(
        &mut self,
        request: ReceiveVm,
        mut source: UpgradedConnection,
    ) -> Result<(), Box<Problem>> {
        if self.vm.is_some() {
            let detail = "this process already has another VM";
            return Err(Box::new(Problem::new(ErrorCode::VmExists, detail)));
        }
        let spec = VmSpec {
            name: request.overrides.name,
            ..VmSpec::default()
        };
        let request = CreateVm {
            origin: VmOrigin::Spec(Box::new(spec)),
            networks: BTreeMap::new(),
            start: true,
        };
        self.create(request, Vec::new())?;
        let _ = source.stream.write_all(&source.greeting);
        Ok(())
    }

    fn cancel_snapshot(&mut self, _name: &str) {
        self.saving = SavingState::Idle;
    }

    /// Writes the ID of the snapshot into the file.
    fn record_working_set(
        &mut self,
        name: &str,
        snapshot: &str,
        mut file: File,
    ) -> Result<WorkingSet, Box<Problem>> {
        self.vm
            .as_ref()
            .filter(|vm| vm.name == name)
            .ok_or_else(|| Problem::no_vm(name))?;
        let _ = file.write_all(snapshot.as_bytes());
        Ok(WorkingSet {
            snapshot: snapshot.to_owned(),
            read_size: ByteSize::from_mib(2),
            written_size: ByteSize::from_mib(1),
        })
    }

    /// Does not serve the sockets of the children, and reports an error for the second child.
    fn fork(
        &mut self,
        name: &str,
        request: CreateForks<OwnedFd>,
        _version: &Version,
    ) -> Result<Forks, Box<Problem>> {
        let vm = self.vm.clone().filter(|vm| vm.name == name);
        let vm = vm.ok_or_else(|| Problem::no_vm(name))?;
        let children = request.children.into_iter().enumerate();
        let children = children.map(|(index, child)| ForkedChild {
            name: child.name,
            process: (index != 1).then_some(HostProcess { id: 2 }),
            problem: (index == 1).then(|| Problem::new(ErrorCode::HostExhausted, "refused")),
        });
        Ok(Forks {
            vm,
            children: children.collect(),
        })
    }

    fn delete(&mut self, name: &str) -> Result<(), Box<Problem>> {
        self.act(name, Action::Stop)?;
        self.vm = None;
        self.events.close();
        Ok(())
    }

    fn events(&self, name: &str) -> Result<&EventLog, Box<Problem>> {
        let is_there = self.vm.as_ref().is_some_and(|vm| vm.name == name);
        if !is_there && !self.events.is_closed() {
            return Err(Problem::no_vm(name));
        }
        Ok(&self.events)
    }
}

/// Returns the error for a device whose ID is in use.
fn another_device() -> Box<Problem> {
    let detail = "the VM has another device with this ID";
    Box::new(Problem::new(ErrorCode::DeviceExists, detail))
}

/// Returns the error for a device that does not exist.
fn no_device() -> Box<Problem> {
    let detail = "the VM has no such device";
    Box::new(Problem::new(ErrorCode::DeviceNotFound, detail))
}

/// Serves the guest port that a client requests, until the client closes the connection.
fn serve_guest_port(client: &UpgradedConnection) -> io::Result<()> {
    let mut stream = &client.stream;
    stream.set_nonblocking(false)?;
    stream.write_all(&client.greeting)?;
    let mut input = BufReader::new(stream);
    let mut request = String::new();
    input.read_line(&mut request)?;
    if request != "connect 1024\n" {
        return stream.write_all(b"refused port-closed\n");
    }
    stream.write_all(b"connected\n")?;
    io::copy(&mut input, &mut stream).map(drop)
}

/// Returns the state of a new deadline, which never passes in the simulation.
fn new_deadline(deadline: DeadlineSpec) -> Option<VmDeadline> {
    let time_left_ms = deadline.after_ms?.get();
    Some(VmDeadline { time_left_ms })
}
