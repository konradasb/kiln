//! The trait for the use of PCI devices of the host by a VM.

use std::fmt::Debug;
use std::os::fd::BorrowedFd;

use crate::HypervisorError;

/// Registers the VFIO devices of a VM with the hypervisor. This is an optional part of a
/// [`Vm`](crate::Vm).
pub trait HostDeviceController: Debug + Send + Sync {
    /// Tells the hypervisor that the VM uses a device of the host, by the VFIO file of its group or
    /// of the device itself. The hypervisor then respects the caching attributes of the guest if
    /// the device can bypass the caches of the processors.
    ///
    /// # Errors
    ///
    /// Fails if the host kernel does not support VFIO in KVM, or if the file is not one of VFIO.
    fn use_host_device(&self, file: BorrowedFd<'_>) -> Result<(), HypervisorError>;

    /// Ends the use of a device after [`use_host_device`](Self::use_host_device), and closes its
    /// file.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not use the device.
    fn release_host_device(&self, file: BorrowedFd<'_>) -> Result<(), HypervisorError>;
}
