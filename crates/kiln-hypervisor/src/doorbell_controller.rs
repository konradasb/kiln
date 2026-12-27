//! The trait for doorbells: guest writes that signal events.

use std::fmt::Debug;

use vmm_sys_util::eventfd::EventFd;

use crate::{Doorbell, HypervisorError};

/// Converts writes of the guest into events. This trait is separate from [`Vm`](crate::Vm), so that
/// devices with doorbells can be tested without a hypervisor.
pub trait DoorbellController: Debug + Send + Sync {
    /// Registers a doorbell. A matching write of the guest signals `event`, and does not stop the
    /// vCPU.
    ///
    /// # Errors
    ///
    /// Fails if the same doorbell is already registered.
    fn add_doorbell(&self, doorbell: Doorbell, event: &EventFd) -> Result<(), HypervisorError>;

    /// Removes a doorbell. `event` must be the event with which the doorbell was registered.
    ///
    /// # Errors
    ///
    /// Fails if the doorbell is not registered.
    fn remove_doorbell(&self, doorbell: Doorbell, event: &EventFd) -> Result<(), HypervisorError>;
}
