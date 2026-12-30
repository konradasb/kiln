//! The trait for a hypervisor.

use std::fmt::Debug;
use std::os::fd::BorrowedFd;

use crate::{HostFeatures, HypervisorError, Vm};

/// A hypervisor, which creates VMs.
pub trait Hypervisor: HostFeatures + Debug + Send + Sync {
    /// Creates a VM with an interrupt controller, and with no memory or vCPUs.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request.
    fn create_vm(&self) -> Result<Box<dyn Vm>, HypervisorError>;

    /// Returns the maximum number of vCPUs per VM.
    fn max_vcpus(&self) -> usize;

    /// Returns the file through which this process uses the hypervisor, or `None` if the hypervisor
    /// has another interface. A process that closes its inherited files must keep this one.
    fn file(&self) -> Option<BorrowedFd<'_>>;
}
