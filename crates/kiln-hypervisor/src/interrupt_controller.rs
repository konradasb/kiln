//! The trait for interrupts of the guest.

use std::fmt::Debug;

use vmm_sys_util::eventfd::EventFd;

use crate::{Gsi, HypervisorError, InterruptMessage, InterruptRoute};

/// Raises interrupts, and converts events into interrupts. This trait is separate from
/// [`Vm`](crate::Vm), so that devices
/// with interrupts can be tested without a hypervisor.
pub trait InterruptController: Debug + Send + Sync {
    /// Raises the interrupt of a message. As on hardware, the interrupt is lost if the guest has
    /// written a message without a valid destination.
    fn raise_interrupt(&self, message: InterruptMessage);

    /// Raises the edge-triggered interrupt of a pin of the interrupt controller. Has no effect if
    /// the hypervisor emulates no controller with this pin.
    fn raise_pin(&self, pin: u32);

    /// Connects an event to an interrupt line. A signal of `event` then raises the interrupt that
    /// the route of `gsi` defines.
    ///
    /// # Errors
    ///
    /// Fails if the event is already connected.
    fn connect_interrupt(&self, gsi: Gsi, event: &EventFd) -> Result<(), HypervisorError>;

    /// Disconnects an event from an interrupt line. Later signals remain pending in `event`, and
    /// raise the interrupt when the event is connected again.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request.
    fn disconnect_interrupt(&self, gsi: Gsi, event: &EventFd) -> Result<(), HypervisorError>;

    /// Replaces all interrupt routes.
    ///
    /// # Errors
    ///
    /// Fails if the number of routes exceeds the limit of the hypervisor.
    fn set_interrupt_routes(&self, routes: &[InterruptRoute]) -> Result<(), HypervisorError>;
}
