//! Notifications to the driver other than used chains.

use std::sync::{Mutex, MutexGuard, PoisonError};

use kiln_interrupts::InterruptSignal;
use serde::{Deserialize, Serialize};

/// ISR status bit for a configuration change.
const CONFIGURATION_INTERRUPT: u8 = 1 << 1;

/// Notifies a driver of a configuration change or a device error. Any holder can do so at any time.
#[derive(Debug)]
pub struct DriverSignal {
    /// Signal state and interrupt.
    inner: Mutex<Inner>,
}

/// Signal state and interrupt.
#[derive(Debug)]
struct Inner {
    /// The state that is saved in a snapshot.
    state: DriverSignalState,
    /// Configuration interrupt. `None` while no driver is ready, or if the driver assigned no
    /// vector to it.
    interrupt: Option<InterruptSignal>,
    /// Whether a driver is ready.
    is_connected: bool,
}

/// Saved state of a [`DriverSignal`].
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DriverSignalState {
    /// Configuration generation. It changes with every configuration change, so that a driver can
    /// detect a torn read of several registers.
    generation: u8,
    /// Whether the configuration changed while no driver was ready.
    has_unsent_change: bool,
    /// Whether the device is unusable until the driver resets it.
    needs_reset: bool,
    /// Whether a configuration interrupt occurred since the last read of the ISR status. Snapshots
    /// of format 1 lack this field.
    #[serde(default)]
    has_unread_interrupt: bool,
}

impl DriverSignal {
    /// Returns a signal without a driver.
    pub(crate) fn new(state: DriverSignalState) -> Self {
        let inner = Inner {
            state,
            interrupt: None,
            is_connected: false,
        };
        Self {
            inner: Mutex::new(inner),
        }
    }

    /// Reports a change of the device-specific registers. If no driver is ready, the next driver is
    /// notified as soon as it is.
    pub fn configuration_changed(&self) {
        let mut inner = self.inner();
        inner.state.generation = inner.state.generation.wrapping_add(1);
        if inner.is_connected {
            inner.interrupt();
        } else {
            inner.state.has_unsent_change = true;
        }
    }

    /// Reports that the device cannot continue. The driver has to reset the device.
    pub fn report_broken(&self) {
        let mut inner = self.inner();
        inner.state.needs_reset = true;
        inner.interrupt();
    }

    /// Returns whether the device is unusable until the driver resets it.
    #[must_use]
    pub fn is_broken(&self) -> bool {
        self.inner().state.needs_reset
    }

    /// Returns and clears the ISR status, as for a read by the driver.
    ///
    /// The specification requires the configuration bit with MSI-X too. The queue bit exists only
    /// for `INTx` interrupts, which Kiln does not support.
    pub(crate) fn take_interrupt_status(&self) -> u8 {
        let is_set = std::mem::take(&mut self.inner().state.has_unread_interrupt);
        if is_set { CONFIGURATION_INTERRUPT } else { 0 }
    }

    /// Returns the state for a snapshot or the registers.
    pub(crate) fn state(&self) -> DriverSignalState {
        self.inner().state
    }

    /// Connects a ready driver.
    pub(crate) fn connect(&self, interrupt: Option<InterruptSignal>) {
        let mut inner = self.inner();
        inner.interrupt = interrupt;
        inner.is_connected = true;
        if std::mem::take(&mut inner.state.has_unsent_change) {
            inner.interrupt();
        }
    }

    /// Disconnects the driver.
    pub(crate) fn disconnect(&self) {
        let mut inner = self.inner();
        inner.interrupt = None;
        inner.is_connected = false;
    }

    /// Discards the state of the driver after a device reset.
    pub(crate) fn reset(&self) {
        self.disconnect();
        let mut inner = self.inner();
        inner.state.needs_reset = false;
        inner.state.has_unsent_change = false;
        inner.state.has_unread_interrupt = false;
    }

    /// Locks the state. No thread panics while it holds the lock.
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Default for DriverSignal {
    fn default() -> Self {
        Self::new(DriverSignalState::default())
    }
}

impl DriverSignalState {
    /// Returns the configuration generation.
    pub(crate) fn generation(self) -> u8 {
        self.generation
    }

    /// See [`DriverSignal::is_broken`].
    pub(crate) fn needs_reset(self) -> bool {
        self.needs_reset
    }
}

impl Inner {
    /// Interrupts the driver if it assigned a vector. The ISR status is set before the interrupt is
    /// sent.
    fn interrupt(&mut self) {
        self.state.has_unread_interrupt = true;
        if let Some(interrupt) = &self.interrupt {
            interrupt.raise();
        }
    }
}
