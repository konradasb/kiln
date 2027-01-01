//! The single VM of a process, and its API.

mod creation;
mod device_changes;
mod documents;
mod forking;
mod live_changes;
mod metrics;
mod migration;
mod operation_counts;
mod passed_networks;
mod preparations;
mod reserved_directory;
mod service;
mod snapshot_requests;

use std::os::fd::{BorrowedFd, OwnedFd};
use std::time::Duration;

use kiln_api::{Change, EventLog, Problem, StopReason, VmOrigin};
use kiln_spec::OnStop;
use kiln_vmm::{Action, ActionError, MachineEvents, Stop, Urgency, Vm, VmState};
use rustix::event::PollFlags;

pub(crate) use documents::document;
pub(crate) use preparations::Preparations;

use crate::control_thread::{OwnPaths, confine_control_thread};
use crate::diagnostics;
use crate::failure::Failure;
use crate::parent_process::Dependence;
use crate::runtime_directory::{Claim, VmDirectory};
use documents::{change_between, failure_to_log, reason_document};
pub(crate) use forking::prepare_children;
use operation_counts::OperationCounts;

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
        /// The runtime directory of the future VM, if the command that has started this process has
        /// reserved it. The command removes it if it gets no VM.
        reserved_by_creator: Option<VmDirectory>,
        /// The dependence of this process on its parent.
        dependence: Option<Dependence>,
        /// A file that is readable once a signal requests the end of the process. The creation of a
        /// VM can wait for its source forever, and this thread meanwhile observes no signals.
        cancellation: OwnedFd,
    },
    /// The VM exists.
    Present {
        /// The VM.
        vm: Box<Vm>,
        /// The origin in the client's request, to recognise a repeated request.
        requested: VmOrigin,
        /// The events of the VM.
        events: EventLog,
        /// The results of the snapshots, forks and migrations of the VM.
        operations: OperationCounts,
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
        /// The result of [`Self::conclude`] before the deletion.
        end: Result<Option<StopReason>, Failure>,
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
            operations: OperationCounts::default(),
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
        let passed_deadline_count = vm.passed_deadline_count();
        let result = change(vm);
        // A VM whose deadline passes during a brief pause does not resume. The deadline is the
        // cause of the pause, so its event comes first. For a running VM, the event of a start or
        // a resume comes first, and the caller soon checks the deadline.
        if vm.state() == VmState::Paused {
            vm.meet_deadline();
        }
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
        for _ in passed_deadline_count..vm.passed_deadline_count() {
            events.record(Change::DeadlinePassed);
        }
        if let Some(change) = change_between(before, had_debugger, vm) {
            if let Change::Stopped { .. } = change
                && let Some(stop) = vm.stop_cause()
                && let Some(failure) = failure_to_log(stop, vm.spec().lifecycle.on_stop)
            {
                diagnostics::report(&failure);
            }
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

    /// Returns the reason for the stop, if the VM has stopped, also after its deletion. If the VM
    /// failed, returns its error as the failure of this process.
    pub(crate) fn conclude(&self) -> Result<Option<StopReason>, Failure> {
        if let Self::Deleted { end, .. } = self {
            return end.clone();
        }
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

    /// Returns the file that is readable when the deadline of the VM passes, if any.
    /// [`Self::take_machine_events`] then halts the VM.
    pub(crate) fn deadline_alarm(&self) -> Option<BorrowedFd<'_>> {
        match self {
            Self::Present { vm, .. } => vm.deadline_alarm(),
            Self::Awaited { .. } | Self::Deleted { .. } => None,
        }
    }

    /// Returns the file that is readable after the host has slept, if any.
    /// [`Self::take_machine_events`] then corrects the clocks of the guest.
    pub(crate) fn wake_alarm(&self) -> Option<BorrowedFd<'_>> {
        match self {
            Self::Present { vm, .. } => vm.wake_alarm(),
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

    /// Applies an operation of a client to the VM with this name, after the events that are already
    /// waiting.
    fn operate<T, E>(
        &mut self,
        name: &str,
        operation: impl FnOnce(&mut Vm) -> Result<T, E>,
    ) -> Result<T, Box<Problem>>
    where
        Failure: From<E>,
    {
        self.named(name)?;
        self.prepare_to_run()?;
        self.take_machine_events();
        let result = self.change(operation).transpose().map_err(Failure::from)?;
        result.ok_or_else(|| Problem::no_vm(name))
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
