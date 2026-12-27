//! An interrupt of a device.

use std::sync::Arc;

use kiln_hypervisor::InterruptMessage;

use crate::line::Line;
use crate::{InterruptError, InterruptRouter, InterruptSignal};

/// An interrupt of a device, which the guest can configure and mask. The device raises the
/// interrupt with a [signal](Self::signal).
#[derive(Debug)]
pub struct Interrupt {
    /// The state, which all signals share.
    line: Arc<Line>,
}

impl Interrupt {
    /// Returns an interrupt that is not connected yet.
    #[must_use]
    pub fn new(router: &Arc<InterruptRouter>) -> Self {
        Self {
            line: Arc::new(Line::new(router)),
        }
    }

    /// Returns a signal, with which any thread can raise the interrupt.
    #[must_use]
    pub fn signal(&self) -> InterruptSignal {
        InterruptSignal::new(Arc::clone(&self.line))
    }

    /// Raises the interrupt. If the interrupt is not connected, it remains pending until it is.
    /// Several signals can be delivered as one interrupt.
    pub fn trigger(&self) {
        self.line.raise();
    }

    /// Connects the interrupt to the guest with this message. A pending interrupt is delivered.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor refuses.
    pub fn connect(&self, message: InterruptMessage) -> Result<(), InterruptError> {
        Self::connect_all(&[(self, message)])
    }

    /// Connects several interrupts of one router. If they have events, this is faster than separate
    /// calls, because it updates the routes of the hypervisor once.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor refuses.
    pub fn connect_all(interrupts: &[(&Self, InterruptMessage)]) -> Result<(), InterruptError> {
        let mut routes = Vec::new();
        for (interrupt, message) in interrupts {
            routes.extend(interrupt.line.set_message(*message));
        }
        let Some((first, _)) = interrupts.first() else {
            return Ok(());
        };
        // KVM delivers a pending interrupt when the event is connected, and drops it if the line
        // has no route. The routes are therefore set first.
        first.line.router().route(routes)?;
        for (interrupt, _) in interrupts {
            interrupt.line.connect_event()?;
        }
        Ok(())
    }

    /// Disconnects the interrupt from the guest. Interrupts that are raised from now on remain
    /// pending.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor refuses.
    pub fn disconnect(&self) -> Result<(), InterruptError> {
        self.line.disconnect()
    }

    /// Returns whether an interrupt is pending. A connected interrupt never is.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        self.line.is_pending()
    }

    /// Discards a pending interrupt.
    pub fn forget_pending(&self) {
        self.line.forget_pending();
    }
}

impl Drop for Interrupt {
    fn drop(&mut self) {
        // Signals can outlive the interrupt, and have no effect then.
        if let Err(error) = self.line.disconnect() {
            log::error!("cannot disconnect an interrupt: {error}");
        }
    }
}
