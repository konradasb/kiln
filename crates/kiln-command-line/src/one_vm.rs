//! The single VM of a process, and its API.

mod creation;
mod device_changes;
mod documents;
mod forking;
mod live_changes;
mod metrics;
mod migration;
mod passed_networks;
mod preparations;
mod reserved_directory;
mod snapshot_requests;

use std::fs::File;
use std::mem;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::time::Duration;

use kiln_api::{
    AddDisk, AddHostDevice, AddNetwork, BalloonStatus, Change, CreateForks, CreateVm, Creation,
    EventLog, Forks, Problem, ReceiveVm, ReclaimedMemory, Saved, UpdateVm, UpgradedConnection,
    UseMergedLayer, Version, VmOrigin, VmService, WorkingSet,
};
use kiln_error_codes::ErrorCode;
use kiln_spec::{OnStop, VmSpec};
use kiln_vmm::{
    Action, ActionError, ConsoleClient, DebuggerClient, MachineEvents, SnapshotError, Stop,
    Urgency, Vm, VmState,
};
use rustix::event::PollFlags;

pub(crate) use documents::document;
pub(crate) use preparations::Preparations;

use crate::control_thread::{OwnPaths, confine_control_thread};
use crate::diagnostics;
use crate::failure::Failure;
use crate::runtime_directory::Claim;
use creation::{new_vm, restored_vm};
use documents::{change_between, reason_document, working_set_document};
use migration::migration_target;
use reserved_directory::{fit_spec, record};
use snapshot_requests::{dump_target, saved_document, snapshot_id, snapshot_target};

/// The single VM of a process.
#[derive(Debug)]
pub(crate) enum OneVm {
    /// The VM has not been created yet.
    Awaited {
        /// The paths that this process removes at its end.
        own_paths: OwnPaths,
        /// The resources that were created in advance.
        preparations: Preparations,
        /// The runtime directory of the future VM, if it is reserved. It is removed if the process
        /// ends without a VM.
        reserved: Option<Claim>,
    },
    /// The VM exists.
    Present {
        /// The VM.
        vm: Box<Vm>,
        /// The origin in the client's request, to recognise a repeated request.
        requested: VmOrigin,
        /// The events of the VM.
        events: EventLog,
        /// The paths that this process removes at its end. `None` after the confinement of this
        /// thread.
        unconfined: Option<OwnPaths>,
    },
    /// The VM was deleted. The process cannot have another one, because this thread stays confined
    /// and cannot open files.
    Deleted {
        /// The name of the VM.
        name: String,
        /// The events of the VM.
        events: EventLog,
    },
}

impl OneVm {
    /// Returns the state for an existing VM. This thread must already be confined.
    pub(crate) fn of(vm: Vm) -> Self {
        let requested = VmOrigin::Spec(Box::new(vm.spec().clone()));
        Self::present(vm, requested, None)
    }

    /// Returns the state for a new VM. `unconfined` contains the paths that this process removes at
    /// its end, if this thread is not confined yet.
    fn present(vm: Vm, requested: VmOrigin, unconfined: Option<OwnPaths>) -> Self {
        diagnostics::set_vm(vm.name());
        let mut events = EventLog::new();
        events.record(Change::Created);
        Self::Present {
            vm: Box::new(vm),
            requested,
            events,
            unconfined,
        }
    }

    /// Prepares a new VM to run, and confines this thread. Both must happen before the guest runs.
    ///
    /// No client should wait for these steps: the installation of the seccomp filter alone takes
    /// 0.5 ms. This method is therefore called after all responses have been sent, and before any
    /// action.
    pub(crate) fn prepare_to_run(&mut self) -> Result<(), Failure> {
        let Self::Present {
            unconfined: Some(_),
            ..
        } = self
        else {
            return Ok(());
        };
        // A confined thread can neither open files nor start other threads.
        self.change(Vm::prepare_to_run).transpose()?;
        if let Self::Present { vm, unconfined, .. } = self
            && let Some(own_paths) = unconfined
        {
            confine_control_thread(own_paths, vm)?;
            *unconfined = None;
        }
        Ok(())
    }

    /// Returns whether all resources for a future VM exist, or none are needed any more.
    pub(crate) fn is_prepared(&self) -> bool {
        match self {
            Self::Awaited { preparations, .. } => preparations.are_complete(),
            Self::Present { .. } | Self::Deleted { .. } => true,
        }
    }

    /// Creates the remaining resources for a future VM. After an error, the VM is created without
    /// them.
    pub(crate) fn complete_preparations(&mut self, urgency: Urgency) {
        if let Self::Awaited { preparations, .. } = self {
            preparations.complete(urgency);
        }
    }

    /// Performs the slow steps of a resume in advance, so that they do not delay the response.
    pub(crate) fn prepare_to_resume(&self) {
        if let Self::Present { vm, .. } = self {
            vm.prepare_to_resume();
        }
    }

    /// Applies a change to the VM, if it exists, and records the resulting events.
    fn change<T>(&mut self, change: impl FnOnce(&mut Vm) -> T) -> Option<T> {
        let Self::Present { vm, events, .. } = self else {
            return None;
        };
        let (before, reboot_count) = (vm.state(), vm.reboot_count());
        let had_debugger = vm.has_debugger();
        let was_memory_restored = vm.is_memory_restored();
        let result = change(vm);
        if vm.is_memory_restored() && !was_memory_restored {
            events.record(Change::MemoryRestored);
        }
        if let Some(size) = vm.take_resized_memory() {
            events.record(Change::MemoryResized { size });
        }
        if let Some(count) = vm.take_resized_vcpus() {
            events.record(Change::VcpusResized { count });
        }
        for change in vm.take_device_changes() {
            events.record(device_changes::event_of(change));
        }
        if let Some(progress) = vm.take_snapshot_progress() {
            events.record(Change::SnapshotProgress {
                snapshot: progress.id.to_string(),
                written: progress.written,
                size: progress.size,
            });
        }
        if vm.take_panic() {
            events.record(Change::Panicked);
        }
        for _ in reboot_count..vm.reboot_count() {
            events.record(Change::Rebooted);
        }
        if let Some(change) = change_between(before, had_debugger, vm) {
            events.record(change);
        }
        Some(result)
    }

    /// Starts the VM.
    pub(crate) fn start(&mut self) -> Result<(), Failure> {
        match self.change(|vm| vm.act(Action::Start)) {
            Some(result) => Ok(result?),
            None => Ok(()),
        }
    }

    /// Kills the VM.
    pub(crate) fn kill(&mut self) {
        self.change(Vm::kill);
    }

    /// Presses the power button of the guest, and returns the time limit for its shutdown. Returns
    /// `None` if no guest is running, or if the request fails.
    pub(crate) fn shut_down_guest(&mut self) -> Option<Duration> {
        let Self::Present { vm, .. } = self else {
            return None;
        };
        let timeout = vm.spec().lifecycle.shutdown_timeout();
        if vm.state() != VmState::Running {
            return None;
        }
        self.ask_to_shut_down().ok().map(|()| timeout)
    }

    /// Returns whether the VM has stopped or was deleted.
    pub(crate) fn is_over(&self) -> bool {
        matches!(self, Self::Deleted { .. }) || self.stop().is_some()
    }

    /// Returns whether this process can end: the VM was deleted, or it has stopped and `on_stop` in
    /// its spec is `exit`.
    pub(crate) fn is_finished(&self) -> bool {
        match self {
            Self::Awaited { .. } => false,
            Self::Present { vm, .. } => {
                vm.state() == VmState::Stopped && vm.spec().lifecycle.on_stop == Some(OnStop::Exit)
            }
            Self::Deleted { .. } => true,
        }
    }

    /// Returns the reason for the stop, if the VM has stopped and still exists. If the VM failed,
    /// returns its error as the failure of this process.
    pub(crate) fn conclude(&self) -> Result<Option<kiln_api::StopReason>, Failure> {
        match self.stop() {
            Some(Stop {
                error: Some(error), ..
            }) => Err(error.into()),
            Some(stop) => Ok(Some(reason_document(stop.reason))),
            None => Ok(None),
        }
    }

    /// Returns the cause of the stop, if the VM has stopped and still exists.
    fn stop(&self) -> Option<&Stop> {
        match self {
            Self::Present { vm, .. } => vm.stop_cause(),
            Self::Awaited { .. } | Self::Deleted { .. } => None,
        }
    }

    /// Returns the event source of the machine.
    pub(crate) fn machine_events(&self) -> Option<&MachineEvents> {
        match self {
            Self::Present { vm, .. } => vm.events(),
            Self::Awaited { .. } | Self::Deleted { .. } => None,
        }
    }

    /// Returns the time until the next call of [`Self::take_machine_events`] that is necessary
    /// without an event, if any.
    pub(crate) fn time_to_next_check(&self) -> Option<Duration> {
        match self {
            Self::Present { vm, .. } => vm.time_to_next_check(),
            Self::Awaited { .. } | Self::Deleted { .. } => None,
        }
    }

    /// Returns the connection of a debugger and the events to wait for, if any.
    pub(crate) fn debugger_interest(&self) -> Option<(BorrowedFd<'_>, PollFlags)> {
        match self {
            Self::Present { vm, .. } => vm.debugger_interest(),
            Self::Awaited { .. } | Self::Deleted { .. } => None,
        }
    }

    /// Serves the debugger, if there is one.
    pub(crate) fn serve_debugger(&mut self) {
        if let Self::Present { vm, .. } = self
            && vm.has_debugger()
        {
            self.change(Vm::serve_debugger);
        }
    }

    /// Processes the events of the machine.
    pub(crate) fn take_machine_events(&mut self) {
        self.change(Vm::take_events);
    }

    /// Returns the VM with this name.
    fn named(&self, name: &str) -> Result<&Vm, Box<Problem>> {
        match self {
            Self::Present { vm, .. } if vm.name() == name => Ok(vm),
            _ => Err(Problem::no_vm(name)),
        }
    }

    /// Requests a shutdown of the guest. The state of the VM does not change yet.
    fn ask_to_shut_down(&mut self) -> Result<(), Box<Problem>> {
        self.have(Action::ShutDown)?;
        if let Self::Present { vm, events, .. } = self
            && vm.state() == VmState::Running
        {
            events.record(Change::ShutdownRequested);
        }
        Ok(())
    }

    /// Applies an action to the VM.
    fn have(&mut self, action: Action) -> Result<(), Box<Problem>> {
        self.prepare_to_run()?;
        let was_over = self.is_over();
        self.take_machine_events();
        // A client that does not know of the failure yet receives its cause, instead of the
        // information that the VM has stopped.
        if !was_over
            && let Some(Stop {
                error: Some(error), ..
            }) = self.stop()
        {
            return Err(Failure::from(error).into());
        }
        match self.change(|vm| vm.act(action)).transpose() {
            Ok(_) => Ok(()),
            // The VM may have failed after the response to its creation. No client knows the cause.
            Err(ActionError::MachineGone)
                if let Some(Stop {
                    error: Some(error), ..
                }) = self.stop() =>
            {
                Err(Failure::from(error).into())
            }
            Err(error) => Err(Failure::from(error).into()),
        }
    }
}

impl VmService for OneVm {
    fn finish_creation(&mut self) {
        // The response to the request of another client can still be waiting for this thread, but
        // that client also needs the devices.
        if let Err(error) = self.prepare_to_run() {
            log::warn!("cannot prepare the start of the guest: {error}");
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
                    restored_vm(saved, directory, preparations.take(), files, networks)?
                }
            };
            record(directory, &vm)?;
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
        if let Self::Present { vm, .. } = self {
            live_changes::update(vm, update)?;
        }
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
        if let Self::Present { events, .. } = self {
            events.close();
            let events = mem::take(events);
            let name = name.to_owned();
            *self = Self::Deleted { name, events };
        }
        Ok(())
    }
}
