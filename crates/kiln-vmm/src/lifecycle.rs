//! The lifecycle of a VM: its states and the transitions between them.
//!
//! Running and paused machines have different types, so invalid operations on them do not compile.
//! This module is for callers that receive their operations at run time: the API and the command
//! line.

mod actions;
mod activity;
mod begun_pause;
mod creation;
mod deadline;
mod debugging;
mod disk_sizes;
mod file_checks;
mod forking;
mod guest_connections;
mod guest_resources;
mod host_sleep;
mod hotplug;
mod limits;
mod machine_events;
mod merged_layers;
mod metadata;
mod migrating;
mod panic_reaction;
mod reach;
mod reclaim;
mod recording;
mod rest;
mod saving;
mod state;
mod waiting_devices;

use std::collections::BTreeMap;
use std::mem;
use std::net::Ipv4Addr;
use std::time::Instant;

use kiln_confinement::{Confinement, ConfinementError};
use kiln_memory::{GuestMemory, MemoryState};
use kiln_spec::VmSpec;
use kiln_trace::TraceContext;
use kiln_units::ByteSize;

use crate::machine::{Parts, confine_with_helper};
use crate::{
    AttachError, ConsoleClient, MachineError, MachineEvents, PausedMachine, PlannedMachine,
    RunningMachine, Saved, SnapshotError, SnapshotProgress, StoppedMachine,
};
pub use activity::VmActivity;
pub use creation::random_name;
use deadline::Deadline;
use debugging::Debugger;
pub use debugging::{DebuggerClient, DebuggerError};
pub use disk_sizes::ResizeDiskError;
pub use forking::{ForkError, Forked};
pub use guest_connections::GuestConnectionError;
pub use guest_resources::{BalloonState, GuestResourceError, NewSizes};
pub use hotplug::{DeviceChange, HotplugError, PlugChange};
pub use limits::{LimitError, Limited};
pub(crate) use merged_layers::replace_lowest_layers;
pub use merged_layers::{MergedLayer, MergedLayerError};
pub use metadata::MetadataError;
use panic_reaction::PanicReaction;
pub use panic_reaction::PanicSaves;
pub use reach::ReachError;
use saving::{Saving, UnfinishedSnapshot};
pub use state::{Action, ActionError, Stop, StopReason, VmState};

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
    /// The results of the crash dumps or snapshots at these panics.
    panic_saves: PanicSaves,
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
    /// The errors of the overlays that lack the last writes, by the ID of the removed disk.
    lost_writes: BTreeMap<String, MachineError>,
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
    /// The deadline, if there is one.
    deadline: Option<Deadline>,
    /// The number of deadlines that have passed.
    passed_deadline_count: u64,
    /// The attached debugger.
    debugger: Option<Box<Debugger>>,
    /// The time of the last check of the files with guest memory.
    files_checked: Instant,
    /// The time of the last attempt to start the devices that wait for a resource of the host.
    devices_started: Instant,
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

impl Vm {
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
        let confine = || match self.parts() {
            Some(parts) => parts.io_devices().rings.confine(confinement),
            None => confinement.apply(),
        };
        confine_with_helper(&self.spec, confinement, confine)
    }

    /// Replaces the spec after a change of a setting. The machine has its own copy for snapshots
    /// and children, so this method changes both.
    ///
    /// In the other direction, the machine itself changes its disks in a fork or a merge of layers,
    /// and its devices in hotplug. The callers of these operations copy the result to `self.spec`.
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

    /// Returns the number of panics that the guest kernel has reported to this VM. A panic before
    /// the snapshot of a restored VM is not included.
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
            _ => self.active_parts()?.memory(),
        };
        Some(memory.state())
    }

    /// Attaches a client to the console. The client receives all later output of the guest, until
    /// it closes its connection or the VM stops.
    ///
    /// # Errors
    ///
    /// Fails if there is no console, or if it has the maximum number of clients.
    pub fn attach_console(&self, client: ConsoleClient) -> Result<(), AttachError> {
        let parts = self.active_parts();
        let parts = parts.ok_or_else(|| AttachError::Ended(self.state()))?;
        parts.attach_console(client)
    }

    /// Returns the receiver of machine events, unless the VM has stopped. When the receiver is
    /// readable, the caller must call [`Vm::take_events`], and also after
    /// [`Vm::time_to_next_check`], and if [`Vm::wake_alarm`] is readable.
    #[must_use]
    pub fn events(&self) -> Option<&MachineEvents> {
        match &self.phase {
            Phase::Planned(machine) => Some(machine.events()),
            _ => self.active_parts().map(Parts::events),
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

/// Returns the existing IDs, for the error about an unknown ID.
fn list_of_ids<'id>(ids: impl Iterator<Item = &'id str>) -> String {
    let ids: Vec<_> = ids.map(|id| format!("`{id}`")).collect();
    if ids.is_empty() {
        return "none".to_owned();
    }
    ids.join(", ")
}
