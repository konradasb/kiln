//! The operations of the API on the VM of this process.

use std::fs::File;
use std::mem;
use std::os::fd::OwnedFd;

use kiln_api::{
    AddDisk, AddHostDevice, AddNetwork, AddPmem, AddShare, AddVhostUser, BalloonStatus,
    CreateForks, CreateVm, Creation, EventLog, Forks, PauseProgress, Problem, ReceiveVm,
    ReclaimedMemory, Saved, UpdateVm, UpgradedConnection, UseMergedLayer, Version, VmOrigin,
    VmService, WorkingSet,
};
use kiln_error_codes::ErrorCode;
use kiln_spec::VmSpec;
use kiln_vmm::{Action, ConsoleClient, DebuggerClient, SnapshotError, Urgency, Vm, VmState};

use super::creation::{duplicate, new_vm, restored_vm};
use super::documents::{document, working_set_document};
use super::migration::migration_target;
use super::reserved_directory::{fit_spec, record};
use super::snapshot_requests::{dump_target, saved_document, snapshot_id, snapshot_target};
use super::{OneVm, live_changes, metrics};
use crate::failure::Failure;
use crate::parent_process::{Dependence, outlive_parent};
use crate::runtime_directory::{Claim, VmDirectory};

impl VmService for OneVm {
    fn finish_creation(&mut self) {
        // The response to the request of another client can still be waiting for this thread, but
        // that client also needs the devices.
        if let Err(error) = self.prepare_to_run() {
            log::warn!("cannot prepare the start of the guest: {error}");
        }
    }

    fn begin_pause(&mut self, name: &str) -> PauseProgress {
        match self {
            Self::Present { vm, .. } if vm.name() == name => match vm.begin_pause() {
                kiln_vmm::PauseProgress::Complete => PauseProgress::Complete,
                kiln_vmm::PauseProgress::Waiting => PauseProgress::Waiting,
            },
            // The operation returns the error.
            _ => PauseProgress::Complete,
        }
    }

    fn end_unused_pause(&mut self, name: &str) {
        if self.named(name).is_ok() {
            self.change(Vm::end_unused_pause);
        }
    }

    fn create(
        &mut self,
        request: CreateVm,
        files: Vec<(u32, OwnedFd)>,
    ) -> Result<Creation, Box<Problem>> {
        let CreateVm {
            origin,
            start,
            networks,
        } = request;
        if matches!(origin, VmOrigin::Spec(_)) {
            self.complete_preparations(Urgency::RequestWaits);
        }
        let is_new = matches!(self, Self::Awaited { .. });
        if let Self::Awaited {
            own_paths,
            preparations,
            reserved,
            dependence,
            cancellation,
        } = self
        {
            let files = files.into_iter().collect();
            let directory = reserved.as_ref();
            let vm = match &origin {
                VmOrigin::Spec(spec) => {
                    let mut spec = VmSpec::clone(spec);
                    fit_spec(directory, &mut spec)?;
                    new_vm(spec, preparations.take(), files, networks)?
                }
                VmOrigin::Snapshot(saved) => {
                    let cancellation = duplicate(cancellation)?;
                    let groundwork = preparations.take();
                    restored_vm(saved, directory, groundwork, files, networks, cancellation)?
                }
            };
            record(directory, &vm, VmDirectory::write_background_vm)?;
            if *dependence == Some(Dependence::UntilCreation) {
                outlive_parent()?;
            }
            reserved.take().map(Claim::keep);
            let unconfined = Some(mem::take(own_paths));
            *self = Self::present(vm, origin, unconfined);
        } else if !matches!(self, Self::Present { requested, .. } if *requested == origin) {
            let detail = "this process already has another VM, and supports only one";
            return Err(Box::new(Problem::new(ErrorCode::VmExists, detail)));
        }
        let state = match self {
            Self::Present { vm, .. } => Some(vm.state()),
            Self::Awaited { .. } | Self::Deleted { .. } => None,
        };
        match state {
            Some(VmState::Created) if start => self.have(Action::Start)?,
            // Later, a client may have paused the VM intentionally.
            Some(VmState::Paused) if start && is_new => self.have(Action::Resume)?,
            _ => {}
        }
        let vm = self.vms().into_iter().next();
        let vm = vm.ok_or_else(|| Problem::no_vm(""))?;
        Ok(if is_new {
            Creation::New(vm)
        } else {
            Creation::Existing(vm)
        })
    }

    fn vms(&self) -> Vec<kiln_api::Vm> {
        match self {
            Self::Present { vm, .. } => vec![document(vm)],
            Self::Awaited { .. } | Self::Deleted { .. } => Vec::new(),
        }
    }

    fn act(&mut self, name: &str, action: kiln_api::Action) -> Result<kiln_api::Vm, Box<Problem>> {
        self.named(name)?;
        match action {
            kiln_api::Action::Start => self.have(Action::Start)?,
            kiln_api::Action::Pause => self.have(Action::Pause)?,
            kiln_api::Action::Resume => self.have(Action::Resume)?,
            kiln_api::Action::ShutDown => self.ask_to_shut_down()?,
            kiln_api::Action::Stop => self.kill(),
        }
        self.named(name).map(document)
    }

    fn update(&mut self, name: &str, update: UpdateVm) -> Result<kiln_api::Vm, Box<Problem>> {
        self.named(name)?;
        self.change(|vm| live_changes::update(vm, update))
            .transpose()?;
        self.named(name).map(document)
    }

    fn balloon(&self, name: &str) -> Result<BalloonStatus, Box<Problem>> {
        live_changes::document(self.named(name)?)
    }

    fn reclaim_memory(&mut self, name: &str) -> Result<ReclaimedMemory, Box<Problem>> {
        self.named(name)?;
        match self {
            Self::Present { vm, .. } => live_changes::reclaim_memory(vm),
            _ => Err(Problem::no_vm(name)),
        }
    }

    fn add_disk(&mut self, name: &str, disk: AddDisk<OwnedFd>) -> Result<Creation, Box<Problem>> {
        self.add_new_disk(name, disk)
    }

    fn merge_unlisted_layers(
        &mut self,
        name: &str,
        id: &str,
        merged: File,
    ) -> Result<(), Box<Problem>> {
        self.begin_layer_merge(name, id, merged)
    }

    fn use_merged_layer(
        &mut self,
        name: &str,
        id: &str,
        merged: UseMergedLayer<OwnedFd>,
    ) -> Result<kiln_api::Vm, Box<Problem>> {
        self.replace_layers(name, id, merged)
    }

    fn add_network(
        &mut self,
        name: &str,
        network: AddNetwork<OwnedFd>,
    ) -> Result<Creation, Box<Problem>> {
        self.add_new_network(name, network)
    }

    fn remove_disk(&mut self, name: &str, id: &str) -> Result<kiln_api::Vm, Box<Problem>> {
        self.named(name)?;
        self.change_devices(|vm| vm.request_disk_removal(id))?;
        self.named(name).map(document)
    }

    fn remove_network(&mut self, name: &str, id: &str) -> Result<kiln_api::Vm, Box<Problem>> {
        self.named(name)?;
        self.change_devices(|vm| vm.request_network_removal(id))?;
        self.named(name).map(document)
    }

    fn add_share(
        &mut self,
        name: &str,
        share: AddShare<OwnedFd>,
    ) -> Result<Creation, Box<Problem>> {
        self.add_new_share(name, share)
    }

    fn remove_share(&mut self, name: &str, tag: &str) -> Result<kiln_api::Vm, Box<Problem>> {
        self.named(name)?;
        self.change_devices(|vm| vm.request_share_removal(tag))?;
        self.named(name).map(document)
    }

    fn add_vhost_user(
        &mut self,
        name: &str,
        device: AddVhostUser<OwnedFd>,
    ) -> Result<Creation, Box<Problem>> {
        self.add_new_vhost_user(name, device)
    }

    fn remove_vhost_user(&mut self, name: &str, id: &str) -> Result<kiln_api::Vm, Box<Problem>> {
        self.named(name)?;
        self.change_devices(|vm| vm.request_vhost_user_removal(id))?;
        self.named(name).map(document)
    }

    fn add_pmem(&mut self, name: &str, device: AddPmem<OwnedFd>) -> Result<Creation, Box<Problem>> {
        self.add_new_pmem(name, device)
    }

    fn remove_pmem(&mut self, name: &str, id: &str) -> Result<kiln_api::Vm, Box<Problem>> {
        self.named(name)?;
        self.change_devices(|vm| vm.request_pmem_removal(id))?;
        self.named(name).map(document)
    }

    fn add_host_device(
        &mut self,
        name: &str,
        device: AddHostDevice<OwnedFd>,
    ) -> Result<Creation, Box<Problem>> {
        self.add_new_host_device(name, device)
    }

    fn remove_host_device(&mut self, name: &str, id: &str) -> Result<kiln_api::Vm, Box<Problem>> {
        self.named(name)?;
        self.change_devices(|vm| vm.request_host_device_removal(id))?;
        self.named(name).map(document)
    }

    fn metrics(&self) -> String {
        match self {
            Self::Present { vm, .. } => metrics::document(vm),
            Self::Awaited { .. } | Self::Deleted { .. } => String::new(),
        }
    }

    fn attach_console(
        &mut self,
        name: &str,
        client: UpgradedConnection,
    ) -> Result<(), Box<Problem>> {
        let client = ConsoleClient {
            stream: client.stream,
            greeting: client.greeting,
            input: client.input,
        };
        let attached = self.named(name)?.attach_console(client);
        attached.map_err(|error| Box::new(Problem::new(error.code(), error.to_string())))
    }

    fn attach_debugger(
        &mut self,
        name: &str,
        client: UpgradedConnection,
    ) -> Result<(), Box<Problem>> {
        self.named(name)?;
        self.prepare_to_run()?;
        self.take_machine_events();
        let client = DebuggerClient {
            stream: client.stream,
            greeting: client.greeting,
            input: client.input,
        };
        let attached = self.change(|vm| vm.attach_debugger(client)).transpose();
        attached
            .map(drop)
            .map_err(|error| Box::new(Problem::new(error.code(), error.to_string())))
    }

    fn connect_to_guest(
        &mut self,
        name: &str,
        client: UpgradedConnection,
    ) -> Result<(), Box<Problem>> {
        let vm = self.named(name)?;
        let connected = vm.connect_to_guest(client.stream, &client.greeting);
        connected.map_err(|error| Box::new(Problem::new(error.code(), error.to_string())))
    }

    fn events(&self, name: &str) -> Result<&EventLog, Box<Problem>> {
        match self {
            Self::Present { vm, events, .. } if vm.name() == name => Ok(events),
            Self::Deleted {
                name: deleted,
                events,
                ..
            } if deleted == name => Ok(events),
            _ => Err(Problem::no_vm(name)),
        }
    }

    fn save(&mut self, name: &str, target: kiln_api::SnapshotTarget) -> Result<(), Box<Problem>> {
        self.named(name)?;
        self.take_machine_events();
        let target = snapshot_target(target)?;
        let result = self.change(|vm| vm.save(target)).transpose();
        result
            .map(drop)
            .map_err(|error| Failure::from(error).into())
    }

    fn migrate(
        &mut self,
        name: &str,
        target: kiln_api::MigrationTarget,
    ) -> Result<(), Box<Problem>> {
        self.named(name)?;
        self.take_machine_events();
        let target = migration_target(target)?;
        let result = self.change(|vm| vm.save(target)).transpose();
        result
            .map(drop)
            .map_err(|error| Failure::from(error).into())
    }

    fn receive(
        &mut self,
        request: ReceiveVm,
        source: UpgradedConnection,
    ) -> Result<(), Box<Problem>> {
        self.receive_vm(request, source)
    }

    fn dump(&mut self, name: &str, target: kiln_api::DumpTarget) -> Result<(), Box<Problem>> {
        self.named(name)?;
        self.take_machine_events();
        let result = self.change(|vm| vm.save(dump_target(target))).transpose();
        result
            .map(drop)
            .map_err(|error| Failure::from(error).into())
    }

    fn take_snapshot(&mut self, name: &str) -> Option<Result<Saved, Box<Problem>>> {
        let outcome = match self {
            Self::Present { vm, .. } if vm.name() == name => vm.take_snapshot_outcome()?,
            _ => Err(SnapshotError::Interrupted),
        };
        let saved = outcome.map(|saved| saved_document(&saved));
        Some(saved.map_err(|error| Failure::from(error).into()))
    }

    fn cancel_snapshot(&mut self, name: &str) {
        if self.named(name).is_ok() {
            self.change(Vm::cancel_snapshot);
        }
    }

    fn is_released(&self, name: &str) -> bool {
        self.named(name).is_ok_and(Vm::is_released)
    }

    fn record_working_set(
        &mut self,
        name: &str,
        snapshot: &str,
        file: File,
    ) -> Result<WorkingSet, Box<Problem>> {
        let snapshot = snapshot_id(snapshot, "/snapshot")?;
        let recorded = self.named(name)?.record_working_set(snapshot, file);
        let recorded =
            recorded.map_err(|error| Box::new(Problem::new(error.code(), error.to_string())))?;
        Ok(working_set_document(&recorded))
    }

    fn fork(
        &mut self,
        name: &str,
        request: CreateForks<OwnedFd>,
        version: &Version,
    ) -> Result<Forks, Box<Problem>> {
        self.fork_vm(name, request, version)
    }

    fn delete(&mut self, name: &str) -> Result<(), Box<Problem>> {
        self.named(name)?;
        self.kill();
        let end = self.conclude();
        if let Self::Present { events, .. } = self {
            events.close();
            let events = mem::take(events);
            let name = name.to_owned();
            *self = Self::Deleted { name, events, end };
        }
        Ok(())
    }
}
