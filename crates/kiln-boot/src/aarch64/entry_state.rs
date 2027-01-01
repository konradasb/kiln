//! The initial state of the first vCPU on aarch64.

use kiln_hypervisor::{HypervisorError, RegisterId, Vcpu};
use kiln_units::{ByteSize, GuestAddress};

/// The initial state of the first vCPU: the registers that differ from those after a reset. After a
/// reset, the vCPU is in kernel mode (EL1) without address translation, and all interrupts are
/// masked, as the boot protocol of Linux requires.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EntryState {
    /// The address of the first instruction.
    pub(super) address: GuestAddress,
    /// The address of the device tree.
    pub(super) device_tree: GuestAddress,
    /// The size of the pages that the kernel uses, if its header contains it.
    pub(super) page_size: Option<ByteSize>,
}

impl EntryState {
    /// Returns the size of the pages that the kernel uses, if it is known. Not every processor
    /// supports every size.
    #[must_use]
    pub fn page_size(&self) -> Option<ByteSize> {
        self.page_size
    }

    /// Applies the state to a new vCPU, which must be initialised.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the registers.
    pub fn apply(&self, vcpu: &dyn Vcpu) -> Result<(), HypervisorError> {
        vcpu.set_register(RegisterId::PROGRAM_COUNTER, self.address.as_u64())?;
        vcpu.set_register(RegisterId::X0, self.device_tree.as_u64())
    }
}
