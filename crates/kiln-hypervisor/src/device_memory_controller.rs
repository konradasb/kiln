//! The trait for registers of host devices that the guest accesses directly.

use std::fmt::Debug;
use std::sync::Arc;

use kiln_memory::DeviceMemory;
use kiln_units::GuestAddress;

use crate::HypervisorError;

/// Maps registers of host devices into the guest. This trait is separate from [`Vm`](crate::Vm), so
/// that a device can be tested without a hypervisor.
pub trait DeviceMemoryController: Debug + Send + Sync {
    /// Maps registers at a guest address. Accesses of the guest no longer cause an exit. The VM
    /// keeps the registers mapped until they are removed.
    ///
    /// # Errors
    ///
    /// Fails if the range overlaps existing memory, if the address is beyond the physical address
    /// space of the processor, or if the number of ranges exceeds the limit of the hypervisor.
    fn add_device_memory(
        &self,
        start: GuestAddress,
        memory: &Arc<DeviceMemory>,
    ) -> Result<(), HypervisorError>;

    /// Removes the registers at this address. No vCPU can access them after the call. Later
    /// accesses are forwarded to the device at the address.
    ///
    /// # Errors
    ///
    /// Fails if no range starts at this address, or if the hypervisor refuses the removal. The
    /// registers then remain mapped.
    fn remove_device_memory(&self, start: GuestAddress) -> Result<(), HypervisorError>;
}
