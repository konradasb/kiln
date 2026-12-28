//! The creation of a VM from a spec, or from the machine of a snapshot or fork.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::time::Instant;

use kiln_spec::{SavedClock, VmSpec};
use kiln_trace::try_in_span;
use rustix::rand::{GetRandomFlags, getrandom};

use super::panic_dump::PanicReaction;
use super::{Phase, Vm};
use crate::{
    MachineError, MachineState, PausedMachine, PlannedMachine, Provisions, RestingMachine,
    RestoredDisks, RestoredMemory,
};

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
    /// method before any operation on the VM except [`Action::Start`](super::Action::Start), and may
    /// read its spec, state, addresses and sizes before.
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
