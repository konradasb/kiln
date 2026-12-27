//! A signal for a pin of the interrupt controller.

use std::sync::Arc;

use crate::InterruptRouter;

/// Raises the interrupt of a pin of the hypervisor's interrupt controller from any thread. The
/// guest configures and masks the pin in the interrupt controller.
#[derive(Debug)]
pub struct PinSignal {
    /// The router, which delivers the interrupts.
    router: Arc<InterruptRouter>,
    /// The pin.
    pin: u32,
}

impl PinSignal {
    /// Returns a signal of a pin.
    pub(crate) fn new(router: Arc<InterruptRouter>, pin: u32) -> Self {
        Self { router, pin }
    }

    /// Raises the interrupt.
    pub fn raise(&self) {
        self.router.raise_pin(self.pin);
    }
}
