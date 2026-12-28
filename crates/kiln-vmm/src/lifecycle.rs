//! The lifecycle of a VM: its states and the transitions between them.
//!
//! Running and paused machines have different types, so invalid operations on them do not compile.
//! This module is for callers that receive their operations at run time: the API and the command
//! line.

mod activity;
mod debugging;
mod disk_sizes;
mod file_checks;
mod forking;
mod guest_connections;
mod guest_resources;
mod hotplug;
mod limits;
mod machine_events;
mod merged_layers;
mod metadata;
mod migrating;
mod panic_dump;
mod reach;
mod reclaim;
mod recording;
mod saving;

use std::collections::BTreeMap;
use std::fmt::{self, Display, Formatter};
use std::mem;
use std::net::Ipv4Addr;
use std::time::Instant;

use kiln_confinement::{Confinement, ConfinementError};
use kiln_error_codes::ErrorCode;
use kiln_memory::{GuestMemory, MemoryState};
use kiln_spec::{OnStop, SavedClock, VmSpec};
use kiln_trace::{TraceContext, enter, try_in_span};
use kiln_units::ByteSize;
use rustix::rand::{GetRandomFlags, getrandom};
use thiserror::Error;

use crate::{
    AttachError, ConsoleClient, MachineError, MachineEvents, MachineState, PausedMachine,
    PlannedMachine, Provisions, RestingMachine, RestoredDisks, RestoredMemory, RunningMachine,
    Saved, SnapshotError, SnapshotProgress, StoppedMachine,
};
pub use activity::VmActivity;
use debugging::Debugger;
pub use debugging::{DebuggerClient, DebuggerError};
pub use disk_sizes::ResizeDiskError;
pub use forking::{ForkError, Forked};
pub use guest_connections::GuestConnectionError;
pub use guest_resources::{BalloonState, GuestResourceError, NewSizes};
pub use hotplug::{DeviceChange, DeviceKind, HotplugError, PlugChange};
pub use limits::{LimitError, Limited};
pub(crate) use merged_layers::replace_lowest_layers;
pub use merged_layers::{MergedLayer, MergedLayerError};
pub use metadata::MetadataError;
use panic_dump::PanicReaction;
pub use reach::ReachError;
use saving::{Saving, UnfinishedSnapshot};

/// A VM, from its creation to its removal.
#[derive(Debug)]
pub struct Vm {
    /// The spec, including all generated values.
    spec: VmSpec,
    /// The addresses at which the host reaches the guest, by the ID of the network card.
    addresses: BTreeMap<String, Ipv4Addr>,
    /// The current phase, with its machine.
    phase: Phase,
    /// The number of guest reboots that did not stop the VM.
    reboot_count: u64,
    /// The number of panics of the guest kernel.
    panic_count: u64,
    /// Whether the VM was restored with missing memory, and all of it has been loaded since then.
    is_memory_restored: bool,
    /// Whether the guest kernel has panicked, and this was not reported yet.
    is_panic_unreported: bool,
    /// The progress of the reaction to a panic.
    panic_reaction: PanicReaction,
    /// The memory size of the guest when it reached the requested size, until this is reported.
    resized_memory: Option<ByteSize>,
    /// Whether a requested number of vCPUs was not reported as reached yet.
    is_changing_vcpus: bool,
    /// The devices that were added and removed, until this is reported.
    device_changes: Vec<DeviceChange>,
    /// The latest progress of a snapshot, until this is reported.
    snapshot_progress: Option<SnapshotProgress>,
    /// The snapshot in progress during which the guest can run.
    unfinished_snapshot: Option<UnfinishedSnapshot>,
    /// The result of the last snapshot, until this is reported.
    snapshot_outcome: Option<Result<Saved, SnapshotError>>,
    /// The trace of the request that has created the VM. The rest of the creation belongs to it.
    creation_trace: Option<TraceContext>,
    /// The trace of the request for the last snapshot.
    snapshot_trace: Option<TraceContext>,
    /// The attached debugger.
    debugger: Option<Box<Debugger>>,
    /// The time of the last check of the files with guest memory.
    files_checked: Instant,
}

/// The phases of a VM, with the machine in each phase.
#[derive(Debug)]
enum Phase {
    /// The VM has never run, and has no devices and vCPUs yet.
    Planned(Box<PlannedMachine>),
    /// The VM has never run.
    Created(Box<PausedMachine>),
    /// The VM is running.
    Running(Box<RunningMachine>),
    /// The VM is paused.
    Paused(Box<PausedMachine>),
    /// The VM is paused until the snapshot contains its memory.
    Saving(Box<Saving>),
    /// The VM has stopped. The machine exists if the VM can be started again.
    Stopped(Stop, Option<Box<StoppedMachine>>),
}

/// The states of a VM.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VmState {
    /// The VM has never run.
    Created,
    /// The VM is running.
    Running,
    /// The VM is paused.
    Paused,
    /// The VM has stopped.
    Stopped,
}

/// The end of a VM.
#[derive(Debug)]
pub struct Stop {
    /// The reason.
    pub reason: StopReason,
    /// The error, if there was one.
    pub error: Option<MachineError>,
    /// The exit code that the guest has reported before it powered off, if any. Only a guest whose
    /// init process is `kiln-agent` does this.
    pub exit_code: Option<u8>,
}

/// The reasons for the end of a VM.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StopReason {
    /// The guest powered off the machine.
    PoweredOff,
    /// The guest rebooted.
    Rebooted,
    /// The guest kernel panicked, or a vCPU shut down after a triple fault.
    Crashed,
    /// The user killed the VM.
    Killed,
    /// Kiln or the host failed.
    Failed,
    /// The VM runs on the destination of its migration.
    Migrated,
}

/// The actions on a VM.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    /// Boots the guest, for the first time or after a stop.
    Start,
    /// Pauses the VM.
    Pause,
    /// Resumes the VM after a pause.
    Resume,
    /// Requests a shutdown of the guest through the ACPI power button. The guest may take its time
    /// or ignore the request.
    ShutDown,
}

/// The reason why an action failed.
#[derive(Debug, Error)]
pub enum ActionError {
    /// The state of the VM does not allow the action.
    #[error("the VM is {state} and cannot {action}")]
    NotAllowed {
        /// The action.
        action: Action,
        /// The state of the VM.
        state: VmState,
    },
    /// The VM has stopped, and cannot be started again.
    #[error("the VM has stopped, and its process cannot start it again")]
    MachineGone,
    /// A snapshot of the VM is in progress.
    #[error("a snapshot of the VM is in progress")]
    SnapshotInProgress,
    /// A debugger controls when the guest runs.
    #[error("a debugger is attached to the VM, and controls when the guest runs")]
    DebuggerAttached,
    /// The VM was released to the destination of a migration, and another VM uses its disks now.
    #[error("the VM may run on the destination of its migration: {0}")]
    DisksInUse(MachineError),
    /// The action failed, and the VM has stopped.
    #[error("the VM has stopped: {message}")]
    Failed {
        /// The code of the error.
        code: ErrorCode,
        /// The text of the error. The error itself is in the [`Stop`] of the VM.
        message: String,
    },
}

impl Action {
    /// Returns the name of the span of the action.
    fn span_name(self) -> &'static str {
        match self {
            Self::Start => "vm.start",
            Self::Pause => "vm.pause",
            Self::Resume => "vm.resume",
            Self::ShutDown => "vm.shut_down",
        }
    }
}

impl ActionError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NotAllowed { .. } | Self::MachineGone => ErrorCode::StateNotAllowed,
            Self::SnapshotInProgress => ErrorCode::SnapshotInProgress,
            Self::DebuggerAttached => ErrorCode::DebuggerAttached,
            Self::DisksInUse(_) => ErrorCode::MigrationOutcomeUnknown,
            Self::Failed { code, .. } => *code,
        }
    }
}

impl Vm {
    /// Creates a VM from a spec.
    ///
    /// # Errors
    ///
    /// Fails if the spec is invalid, or if the host cannot provide the required resources.
    pub fn new(spec: VmSpec, provisions: impl Into<Provisions>) -> Result<Self, MachineError> {
        try_in_span("vm.create", || {
            let machine = PausedMachine::new(with_names(spec)?, provisions)?;
            let (spec, addresses) = (machine.spec().clone(), machine.addresses().clone());
            let phase = Phase::Created(Box::new(machine));
            Ok(Self::in_phase(phase, spec, addresses))
        })
    }

    /// Creates a VM from a spec, and postpones the creation of its devices and vCPUs until
    /// [`Self::prepare_to_run`]. The caller can thereby answer a client sooner. It must call that
    /// method before any operation on the VM except [`Action::Start`], and may read its spec, state,
    /// addresses and sizes before.
    ///
    /// # Errors
    ///
    /// Fails if the spec is invalid, or if the host cannot provide the required resources.
    pub fn plan(spec: VmSpec, provisions: impl Into<Provisions>) -> Result<Self, MachineError> {
        try_in_span("vm.create", || {
            let mut spec = with_names(spec)?;
            let machine = PausedMachine::plan(&mut spec, provisions)?;
            let addresses = machine.addresses().clone();
            let phase = if PlannedMachine::has_unchecked_features(&spec) {
                Phase::Created(Box::new(machine.assemble(spec.clone())?))
            } else {
                Phase::Planned(Box::new(machine))
            };
            Ok(Self::in_phase(phase, spec, addresses))
        })
    }

    /// Returns a new VM in this phase.
    fn in_phase(phase: Phase, spec: VmSpec, addresses: BTreeMap<String, Ipv4Addr>) -> Self {
        Self {
            spec,
            addresses,
            phase,
            reboot_count: 0,
            panic_count: 0,
            is_memory_restored: false,
            is_panic_unreported: false,
            files_checked: Instant::now(),
            panic_reaction: PanicReaction::default(),
            resized_memory: None,
            is_changing_vcpus: false,
            device_changes: Vec::new(),
            snapshot_progress: None,
            unfinished_snapshot: None,
            snapshot_outcome: None,
            creation_trace: kiln_trace::current(),
            snapshot_trace: None,
            debugger: None,
        }
    }

    /// Creates a paused VM from a saved state. See [`RestingMachine::restore`].
    ///
    /// # Errors
    ///
    /// Fails if the state is invalid, or if this host cannot provide the required resources.
    pub fn restore(
        state: MachineState,
        memory: impl Into<RestoredMemory>,
        disks: RestoredDisks,
        clock: SavedClock,
        provisions: impl Into<Provisions>,
    ) -> Result<Self, MachineError> {
        try_in_span("vm.restore", || {
            let machine = RestingMachine::restore(state, memory, disks, clock, provisions)?;
            Ok(Self::from_resting(machine))
        })
    }

    /// Returns a paused VM for a restored or forked machine.
    pub(crate) fn from_resting(machine: RestingMachine) -> Self {
        let machine = machine.wake();
        let (spec, addresses) = (machine.spec().clone(), machine.addresses().clone());
        Self::in_phase(Phase::Paused(Box::new(machine)), spec, addresses)
    }

    /// Returns the spec, including all generated values.
    #[must_use]
    pub fn spec(&self) -> &VmSpec {
        &self.spec
    }

    /// Confines the calling thread, which controls the VM. A confined thread cannot create an
    /// `io_uring`. If the VM is forkable or has hotplug, another process creates those of new
    /// disks, so the thread must be confined with this method.
    ///
    /// # Errors
    ///
    /// Fails if the kernel rejects the confinement.
    pub fn confine(&self, confinement: &Confinement) -> Result<(), ConfinementError> {
        match self.parts() {
            Some(parts) => parts.io_devices().rings.confine(confinement),
            None => confinement.apply(),
        }
    }

    /// Replaces the spec. The machine has its own copy for snapshots and children, so both copies
    /// must be changed together, and only by this method.
    fn set_spec(&mut self, spec: VmSpec) {
        if let Some(parts) = self.parts_mut() {
            parts.set_spec(spec.clone());
        }
        self.spec = spec;
    }

    /// Returns the addresses at which the host reaches the guest, by the ID of the network card.
    /// Only networks that Kiln manages have one. The guest itself has different addresses.
    #[must_use]
    pub fn addresses(&self) -> &BTreeMap<String, Ipv4Addr> {
        &self.addresses
    }

    /// Returns the name.
    #[must_use]
    pub fn name(&self) -> &str {
        // The constructors ensure that every VM has a name.
        self.spec.name.as_deref().unwrap_or_default()
    }

    /// Returns the current state.
    #[must_use]
    pub fn state(&self) -> VmState {
        match self.phase {
            Phase::Planned(_) | Phase::Created(_) => VmState::Created,
            Phase::Running(_) => VmState::Running,
            Phase::Paused(_) | Phase::Saving(_) => VmState::Paused,
            Phase::Stopped(..) => VmState::Stopped,
        }
    }

    /// Returns the reason and the error of the stop, if the VM has stopped.
    #[must_use]
    pub fn stop_cause(&self) -> Option<&Stop> {
        match &self.phase {
            Phase::Stopped(stop, _) => Some(stop),
            _ => None,
        }
    }

    /// Returns the number of guest reboots that did not stop the VM.
    #[must_use]
    pub fn reboot_count(&self) -> u64 {
        self.reboot_count
    }

    /// Returns the number of panics that the guest kernel has reported to this VM. A panic before the
    /// snapshot of a restored VM is not included.
    #[must_use]
    pub fn panic_count(&self) -> u64 {
        self.panic_count
    }

    /// Returns whether the VM was restored with missing memory, and all of it has been loaded since
    /// then.
    #[must_use]
    pub fn is_memory_restored(&self) -> bool {
        self.is_memory_restored
    }

    /// Returns the location of the guest memory's contents, unless the VM has stopped.
    #[must_use]
    pub fn memory_state(&self) -> Option<MemoryState> {
        let memory = match &self.phase {
            Phase::Planned(machine) => machine.memory(),
            Phase::Created(machine) | Phase::Paused(machine) => machine.memory(),
            Phase::Running(machine) => machine.memory(),
            Phase::Saving(saving) => saving.machine.memory(),
            Phase::Stopped(..) => return None,
        };
        Some(memory.state())
    }

    /// Creates the devices and vCPUs of a planned VM, and starts the remaining work of a boot in the
    /// background, if the VM is new. [`Action::Start`] does the same, so an earlier call only makes
    /// the start faster. This work delays the caller, so the caller should do urgent work first,
    /// such as the response to a client.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses an operation. The VM has stopped in this case.
    pub fn prepare_to_run(&mut self) -> Result<(), ActionError> {
        let _entered = enter(self.creation_trace);
        self.assemble()?;
        let result = match &mut self.phase {
            Phase::Created(machine) => machine.prepare_to_run(),
            _ => Ok(()),
        };
        result.map_err(|error| self.fail(error))
    }

    /// Creates the devices and vCPUs of a planned VM.
    fn assemble(&mut self) -> Result<(), ActionError> {
        match self.take_phase() {
            Phase::Planned(machine) => {
                let spec = self.spec.clone();
                match try_in_span("vm.assemble", || machine.assemble(spec)) {
                    Ok(machine) => {
                        self.phase = Phase::Created(Box::new(machine));
                        Ok(())
                    }
                    Err(error) => Err(self.fail(error)),
                }
            }
            phase => {
                self.phase = phase;
                Ok(())
            }
        }
    }

    /// Ends a paused VM that has lost a part of its memory. In contrast to a failed
    /// [`PausedMachine::resume`], the machine remains, so the VM can be started again.
    fn check_memory(&mut self) -> Result<(), ActionError> {
        let result = match &self.phase {
            Phase::Paused(machine) => machine.memory().check_content(),
            _ => Ok(()),
        };
        result.map_err(|error| self.fail(error.into()))
    }

    /// Ends the VM after an error, and returns the error of the action.
    fn fail(&mut self, error: MachineError) -> ActionError {
        let (code, message) = (error.code(), error.to_string());
        self.end(StopReason::Failed, Some(error));
        ActionError::Failed { code, message }
    }

    /// Makes the next [`Action::Resume`] of a restored VM or a paused clone faster, by placing the
    /// doorbells of its devices in advance. KVM needs about 0.1 ms for each. Does nothing in any
    /// other state, or if the doorbells are placed.
    pub fn prepare_to_resume(&self) {
        if let Phase::Paused(machine) = &self.phase {
            machine.place_doorbells();
        }
    }

    /// Performs an action. An action that has already taken effect succeeds, so a client can repeat
    /// a request after a lost response.
    ///
    /// # Errors
    ///
    /// Fails if the state does not allow the action, or if the action fails. The VM has stopped in
    /// the second case.
    pub fn act(&mut self, action: Action) -> Result<(), ActionError> {
        try_in_span(action.span_name(), || self.act_within_span(action))
    }

    /// Performs an action, unless a snapshot or a debugger controls the VM.
    fn act_within_span(&mut self, action: Action) -> Result<(), ActionError> {
        if action == Action::Resume {
            self.take_back().map_err(ActionError::DisksInUse)?;
        }
        if self.must_stand_still() {
            return self.act_while_saving(action);
        }
        if self.has_debugger() {
            return self.act_while_debugged(action);
        }
        self.perform(action)
    }

    /// Performs an action, also for a debugger.
    fn perform(&mut self, action: Action) -> Result<(), ActionError> {
        self.assemble()?;
        if action == Action::Resume {
            self.check_memory()?;
        }
        let result = match (action, self.take_phase()) {
            (Action::Start, Phase::Created(machine)) | (Action::Resume, Phase::Paused(machine)) => {
                machine
                    .resume()
                    .map(|machine| Phase::Running(Box::new(machine)))
            }
            (Action::Start, Phase::Stopped(_, Some(machine))) => machine
                .turn_on()
                .and_then(PausedMachine::resume)
                .map(|machine| Phase::Running(Box::new(machine))),
            (Action::Start, phase @ Phase::Stopped(_, None)) => {
                self.phase = phase;
                return Err(ActionError::MachineGone);
            }
            (Action::Pause, Phase::Running(machine)) => machine
                .pause()
                .map(|machine| Phase::Paused(Box::new(machine))),
            (Action::ShutDown, Phase::Running(machine)) => {
                machine.press_power_button();
                Ok(Phase::Running(machine))
            }
            (Action::Start | Action::Resume, phase @ Phase::Running(_))
            | (Action::Pause, phase @ Phase::Paused(_))
            | (Action::ShutDown, phase @ Phase::Stopped(..)) => Ok(phase),
            (action, phase) => {
                self.phase = phase;
                let state = self.state();
                return Err(ActionError::NotAllowed { action, state });
            }
        };
        match result {
            Ok(phase) => {
                self.phase = phase;
                Ok(())
            }
            Err(error) => Err(self.fail(error)),
        }
    }

    /// Attaches a client to the console. The client receives all later output of the guest, until
    /// it closes its connection or the VM stops.
    ///
    /// # Errors
    ///
    /// Fails if there is no console, or if it has the maximum number of clients.
    pub fn attach_console(&self, client: ConsoleClient) -> Result<(), AttachError> {
        match &self.phase {
            Phase::Created(machine) | Phase::Paused(machine) => machine.attach_console(client),
            Phase::Running(machine) => machine.attach_console(client),
            Phase::Saving(saving) => saving.machine.attach_console(client),
            Phase::Planned(_) | Phase::Stopped(..) => Err(AttachError::Ended(self.state())),
        }
    }

    /// Kills the VM. When this method returns, all output of the guest has been written.
    pub fn kill(&mut self) {
        if self.state() != VmState::Stopped {
            self.end(StopReason::Killed, None);
        }
    }

    /// Returns the receiver of machine events, unless the VM has stopped. When the receiver is
    /// readable, the caller must call [`Vm::take_events`], and also after
    /// [`Vm::time_to_next_check`].
    #[must_use]
    pub fn events(&self) -> Option<&MachineEvents> {
        match &self.phase {
            Phase::Planned(machine) => Some(machine.events()),
            Phase::Created(machine) | Phase::Paused(machine) => Some(machine.events()),
            Phase::Running(machine) => Some(machine.events()),
            Phase::Saving(saving) => Some(saving.machine.events()),
            Phase::Stopped(..) => None,
        }
    }

    /// Returns the guest memory, unless the VM has stopped or is paused for a snapshot. A snapshot
    /// checks the memory itself, and fails if some of it is lost.
    fn memory(&self) -> Option<&GuestMemory> {
        match &self.phase {
            Phase::Planned(machine) => Some(machine.memory()),
            Phase::Created(machine) | Phase::Paused(machine) => Some(machine.memory()),
            Phase::Running(machine) => Some(machine.memory()),
            Phase::Saving(_) | Phase::Stopped(..) => None,
        }
    }

    /// Stops the VM. The machine is powered off, or dropped if it is no longer necessary.
    fn end(&mut self, reason: StopReason, error: Option<MachineError>) {
        let has_powered_off = reason == StopReason::PoweredOff;
        let stop = Stop {
            reason,
            error,
            exit_code: self.reported_exit_code().filter(|_| has_powered_off),
        };
        if self.is_released() {
            // The disks may belong to the destination of the migration, so nothing is written to
            // them any more. The drop of the machine closes the connection.
            self.phase = Phase::Stopped(stop, None);
            self.adopt_devices();
            return;
        }
        let _ = self.interrupt_snapshot();
        self.panic_reaction = PanicReaction::Complete;
        let debugger = self.debugger.take();
        let was_debugged = debugger.is_some();
        if let Some(debugger) = debugger {
            debugger.exit(reason);
        }
        let machine = match self.take_phase() {
            Phase::Created(machine) | Phase::Paused(machine) => Some(Ok(*machine)),
            Phase::Running(machine) => Some(machine.pause()),
            Phase::Planned(_) | Phase::Saving(_) | Phase::Stopped(..) => None,
        };
        // With `on_stop = exit`, the process ends too, so the machine is not necessary. An overlay,
        // however, must still receive the last writes of the guest.
        let has_overlay = self.spec.disks.iter().any(|disk| disk.overlay.is_some());
        let is_needed = self.spec.lifecycle.on_stop != Some(OnStop::Exit) || has_overlay;
        let machine = machine.filter(|_| is_needed);
        let machine = machine.and_then(|machine| {
            let machine = machine.and_then(|mut machine| {
                if was_debugged {
                    machine.end_debugging()?;
                }
                Ok(machine)
            });
            let stopped = machine.and_then(PausedMachine::turn_off);
            stopped
                .inspect_err(|error| log::warn!("the VM cannot be started again: {error}"))
                .ok()
        });
        self.phase = Phase::Stopped(stop, machine.map(Box::new));
        self.adopt_devices();
    }

    /// Returns the exit code that the guest has reported since its boot, if any.
    fn reported_exit_code(&self) -> Option<u8> {
        let vsock = self.parts()?.io_devices().vsock.as_ref()?;
        vsock.reported_exit_code()
    }

    /// Returns the current phase, which the caller must replace.
    fn take_phase(&mut self) -> Phase {
        // This phase is visible only if the caller does not replace it.
        let stop = Stop {
            reason: StopReason::Failed,
            error: None,
            exit_code: None,
        };
        mem::replace(&mut self.phase, Phase::Stopped(stop, None))
    }
}

/// Returns the spec with an ID for each device, and with a name.
fn with_names(mut spec: VmSpec) -> Result<VmSpec, MachineError> {
    spec.name_devices();
    if spec.name.is_none() {
        spec.name = Some(random_name()?);
    }
    Ok(spec)
}

/// Returns a random name for a VM, which is very likely unique.
///
/// # Errors
///
/// Fails if the host cannot provide random numbers.
pub fn random_name() -> Result<String, MachineError> {
    let mut random = [0; 4];
    getrandom(&mut random, GetRandomFlags::empty())
        .map_err(|error| MachineError::exhausted("to provide random numbers")(error.into()))?;
    Ok(format!("vm-{:08x}", u32::from_ne_bytes(random)))
}

/// Returns the existing IDs, for the error about an unknown ID.
fn list_of_ids<'id>(ids: impl Iterator<Item = &'id str>) -> String {
    let ids: Vec<_> = ids.map(|id| format!("`{id}`")).collect();
    if ids.is_empty() {
        return "none".to_owned();
    }
    ids.join(", ")
}

impl Display for VmState {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Created => "created",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Stopped => "stopped",
        })
    }
}

impl Display for Action {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Start => "be started",
            Self::Pause => "be paused",
            Self::Resume => "be resumed",
            Self::ShutDown => "shut down",
        })
    }
}
