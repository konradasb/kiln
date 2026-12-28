//! The trait for memory hotplug.

use std::fmt::Debug;

use kiln_memory::{GuestMemory, RamRange};

use crate::HypervisorError;

/// Adds and removes blocks of guest memory at run time. This trait is separate from
/// [`Vm`](crate::Vm), so that the virtio-mem device can be tested without a hypervisor.
///
/// A failed method changes nothing, unless the error is [`HypervisorError::MemoryNotRestored`].
pub trait PluggableMemoryController: Debug + Send + Sync {
    /// Makes blocks available to the guest that were plugged with [`GuestMemory::plug`]. The range
    /// can be removed only as a whole.
    ///
    /// # Errors
    ///
    /// Fails if a part of the range is not plugged or is already available to the guest, or if the
    /// number of ranges exceeds the limit of the hypervisor.
    fn plug_memory(&self, memory: &GuestMemory, range: RamRange) -> Result<(), HypervisorError>;

    /// Removes a range that was added with [`plug_memory`](Self::plug_memory). Later accesses of
    /// the guest are handled like accesses to an unknown device.
    ///
    /// # Errors
    ///
    /// Fails if no range starts at this address.
    fn unplug_memory(&self, range: RamRange) -> Result<(), HypervisorError>;
}
