//! The trait for memory that the guest can only read.

use std::fmt::Debug;

use kiln_memory::GuestMemory;

use crate::HypervisorError;

/// Adds and removes read-only memory. This trait is separate from [`Vm`](crate::Vm), so that
/// devices with such memory can be tested without a hypervisor.
///
/// The guest reads the memory like RAM, without an exit. A write causes an exit, and is forwarded
/// to the device at the address.
pub trait ReadOnlyMemoryController: Debug + Send + Sync {
    /// Adds memory at the guest addresses that it contains. The VM keeps the memory mapped until it
    /// is removed.
    ///
    /// # Errors
    ///
    /// Fails if the memory overlaps existing memory, or if the number of ranges exceeds the limit
    /// of the hypervisor.
    fn add_read_only_memory(&self, memory: &GuestMemory) -> Result<(), HypervisorError>;

    /// Removes memory. Later reads of the guest are also forwarded to the device at the address.
    ///
    /// # Errors
    ///
    /// Fails if the memory was not added.
    fn remove_read_only_memory(&self, memory: &GuestMemory) -> Result<(), HypervisorError>;
}
