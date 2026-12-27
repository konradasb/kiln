//! The trait for a hypervisor.

use std::fmt::Debug;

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
}
