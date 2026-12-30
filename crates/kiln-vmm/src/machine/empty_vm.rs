//! A VM without memory and devices, and its parts that do not depend on a spec.
//!
//! The creation of these parts requires several system calls of 0.1 to 0.5 ms each. The first one
//! often waits for another 2 ms, until udev has processed the event of the new VM. A server creates
//! the parts before a request arrives. `kiln run` creates them after the devices, so that the wait
//! overlaps with other work.

use std::sync::Arc;

use kiln_hypervisor::{Hypervisor, Vcpu, Vm};
use kiln_identity::{Identity, IdentitySeed};
use kiln_memory::GuestMemory;
use kiln_pci::{PciBus, Slot};
use rustix::rand::{GetRandomFlags, getrandom};

use super::MachineError;

/// The number of PCI slots to prepare in advance. This is enough for an entropy device, a disk, a
/// network card and vsock.
const PREPARED_SLOTS: usize = 4;

/// A VM without memory and devices.
#[derive(Debug)]
pub(super) struct EmptyVm {
    /// The VM.
    pub(super) vm: Arc<dyn Vm>,
    /// The PCI bus, with only the host bridge.
    pub(super) pci: Arc<PciBus>,
    /// The parts, if they were created in advance.
    pub(super) parts: Option<VmParts>,
    /// Whether the VM has its RAM.
    memory: Memory,
}

/// Whether a VM has its RAM.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Memory {
    /// The VM has no RAM yet.
    Missing,
    /// The RAM was added in advance.
    Added,
}

/// The parts of every VM whose creation changes its memory slots. KVM can wait for up to 3 ms for
/// the first change (decision 0150).
#[derive(Debug)]
pub(super) struct VmParts {
    /// The identity of the machine.
    pub(super) identity: Identity,
    /// The first vCPU, which every guest has.
    pub(super) first_vcpu: Box<dyn Vcpu>,
}

impl EmptyVm {
    /// Creates the VM without its parts.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses an operation.
    pub(super) fn new(hypervisor: &dyn Hypervisor) -> Result<Self, MachineError> {
        let vm: Arc<dyn Vm> = Arc::from(hypervisor.create_vm()?);
        Ok(Self {
            pci: Arc::new(PciBus::new(Some(vm.clone()))),
            vm,
            parts: None,
            memory: Memory::Missing,
        })
    }

    /// Adds the RAM of the guest, unless this has been done in advance. A VM always gets the same
    /// memory. Attached files are not included, because they are opened later.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses the memory.
    pub(super) fn add_memory(&mut self, memory: &GuestMemory) -> Result<(), MachineError> {
        if self.memory == Memory::Missing {
            self.vm.add_memory(memory)?;
            self.memory = Memory::Added;
        }
        Ok(())
    }

    /// Creates the parts in advance.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses an operation.
    pub(super) fn with_parts(self) -> Result<Self, MachineError> {
        let parts = Some(VmParts::new(&self.vm)?);
        Ok(Self { parts, ..self })
    }

    /// Returns the first vCPU. Creates the parts of the VM if they do not exist yet.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses an operation.
    pub(super) fn first_vcpu(&mut self) -> Result<&dyn Vcpu, MachineError> {
        let parts = match self.parts.take() {
            Some(parts) => parts,
            None => VmParts::new(&self.vm)?,
        };
        Ok(&*self.parts.insert(parts).first_vcpu)
    }

    /// Allocates the resources of the first PCI devices in advance. Only a boot needs them.
    pub(super) fn prepare_slots(&self) {
        self.pci.prepare_slots(Slot::all().take(PREPARED_SLOTS));
    }
}

impl VmParts {
    /// Creates the parts of a VM.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses an operation.
    pub(super) fn new(vm: &Arc<dyn Vm>) -> Result<Self, MachineError> {
        Ok(Self {
            identity: Identity::new(vm.clone(), identity_seed()?)?,
            first_vcpu: vm.create_vcpu(0)?,
        })
    }
}

/// Returns a new random seed.
fn identity_seed() -> Result<IdentitySeed, MachineError> {
    let mut random = [0; IdentitySeed::SIZE];
    // The kernel never returns fewer bytes for a request this small.
    getrandom(&mut random, GetRandomFlags::empty())
        .map_err(|error| MachineError::exhausted("to provide random numbers")(error.into()))?;
    Ok(IdentitySeed::from_random(random))
}
