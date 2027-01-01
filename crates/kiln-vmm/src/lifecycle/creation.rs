//! The creation of a VM from a spec, or from the machine of a snapshot or fork.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use kiln_random::random_bytes;
use kiln_spec::{SavedClock, VmSpec};
use kiln_trace::try_in_span;

use super::deadline::Deadline;
use super::panic_reaction::{PanicReaction, PanicSaves};
use super::{Phase, Vm};
use crate::{
    MachineError, MachineState, PausedMachine, PlannedMachine, Provisions, RestingMachine,
    RestoredDisks, RestoredMemory,
};

impl Vm {
    /// Creates a VM from a spec.
    ///
    /// Shared directories, hotplug and live forks need server processes, which are forks of this
    /// one. A program with several threads must therefore call
    /// [`allow_forks_with_threads`](crate::allow_forks_with_threads) before it creates or restores
    /// a VM with one of these features.
    ///
    /// # Errors
    ///
    /// Fails if the spec is invalid, or if the host cannot provide the required resources.
    pub fn new(spec: VmSpec, provisions: impl Into<Provisions>) -> Result<Self, MachineError> {
        try_in_span("vm.create", || {
            let machine = PausedMachine::new(with_names(spec)?, provisions)?;
            let (spec, addresses) = (machine.spec().clone(), machine.addresses().clone());
            let phase = Phase::Created(Box::new(machine));
            Self::in_phase(phase, spec, addresses, None)
        })
    }

    /// Creates a VM from a spec, and postpones the creation of its devices and vCPUs until
    /// [`Self::prepare_to_run`]. The caller can thereby answer a client sooner. It must call that
    /// method before any operation on the VM except [`Action::Start`](super::Action::Start), and
    /// may read its spec, state, addresses and sizes before.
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
            Self::in_phase(phase, spec, addresses, None)
        })
    }

    /// Returns a new VM in this phase. `time_to_deadline` is the remaining time of a VM that has
    /// migrated. The deadline of any other VM counts from now.
    fn in_phase(
        phase: Phase,
        spec: VmSpec,
        addresses: BTreeMap<String, Ipv4Addr>,
        time_to_deadline: Option<Duration>,
    ) -> Result<Self, MachineError> {
        let rule = spec.lifecycle.deadline.unwrap_or_default().rule()?;
        let deadline = rule.map(|(after, action)| {
            let time_left = time_to_deadline.map_or(after, |left| left.min(after));
            Deadline::new(time_left, action)
        });
        Ok(Self {
            spec,
            addresses,
            phase,
            reboot_count: 0,
            panic_count: 0,
            panic_saves: PanicSaves::default(),
            is_memory_restored: false,
            is_panic_unreported: false,
            files_checked: Instant::now(),
            devices_started: Instant::now(),
            panic_reaction: PanicReaction::default(),
            resized_memory: None,
            is_changing_vcpus: false,
            device_changes: Vec::new(),
            lost_writes: BTreeMap::new(),
            snapshot_progress: None,
            unfinished_snapshot: None,
            snapshot_outcome: None,
            creation_trace: kiln_trace::current(),
            snapshot_trace: None,
            deadline: deadline.transpose()?,
            passed_deadline_count: 0,
            debugger: None,
        })
    }

    /// Creates a paused VM from a saved state. See [`RestingMachine::restore`].
    ///
    /// # Errors
    ///
    /// Fails if the state is invalid, or if this host cannot provide the required resources.
    pub fn restore(
        mut state: MachineState,
        memory: impl Into<RestoredMemory>,
        disks: RestoredDisks,
        clock: SavedClock,
        provisions: impl Into<Provisions>,
    ) -> Result<Self, MachineError> {
        try_in_span("vm.restore", || {
            let time_to_deadline = state.time_to_deadline_ms.take();
            let machine = RestingMachine::restore(state, memory, disks, clock, provisions)?;
            Self::from_resting(machine, time_to_deadline.map(Duration::from_millis))
        })
    }

    /// Returns a paused VM for a restored or forked machine. `time_to_deadline` is the remaining
    /// time of a VM that has migrated.
    pub(crate) fn from_resting(
        machine: RestingMachine,
        time_to_deadline: Option<Duration>,
    ) -> Result<Self, MachineError> {
        let machine = machine.wake();
        let (spec, addresses) = (machine.spec().clone(), machine.addresses().clone());
        let phase = Phase::Paused(Box::new(machine));
        Self::in_phase(phase, spec, addresses, time_to_deadline)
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
    let random = random_bytes().map_err(MachineError::exhausted("to provide random numbers"))?;
    Ok(format!("vm-{:08x}", u32::from_ne_bytes(random)))
}
