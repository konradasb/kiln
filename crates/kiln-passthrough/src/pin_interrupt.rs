//! The interrupt of a function over its pin (`INTx`).
//!
//! The interrupt is level-triggered, and other functions can share its line. The host kernel masks
//! the interrupt whenever it signals the event. When the guest has handled the interrupt, KVM
//! reports this to the I/O APIC, and Kiln removes the mask. If the cause persists, the function
//! signals the event again.
//!
//! The function cannot signal its pin and messages at the same time. Most drivers use messages, so
//! the pin is enabled only when the guest unmasks its line.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kiln_hypervisor::InterruptMessage;
use kiln_interrupts::{
    Interrupt, InterruptError, InterruptRouter, InterruptSignal, LevelInterruptController,
    LevelSource,
};

use crate::host_function::{HostFunction, InterruptKind};

/// The line of the interrupt controller to which the pin of a function is connected.
#[derive(Clone, Debug)]
pub struct PinConnection {
    /// The interrupt controller.
    pub controller: Arc<dyn LevelInterruptController>,
    /// The line.
    pub line: u32,
}

/// The pin of a function.
#[derive(Debug)]
pub(crate) struct PinInterrupt {
    /// The function.
    host: Arc<dyn HostFunction>,
    /// The interrupt of the guest.
    interrupt: Interrupt,
    /// The state.
    state: Mutex<State>,
}

/// The state of a pin.
#[derive(Debug, Default)]
struct State {
    /// Whether the guest has unmasked the line before.
    is_used: bool,
    /// Whether the function signals messages instead.
    has_messages: bool,
    /// Whether the function signals its pin.
    is_enabled: bool,
}

impl PinInterrupt {
    /// Connects the pin of a function to a line.
    pub(crate) fn new(
        host: Arc<dyn HostFunction>,
        router: &Arc<InterruptRouter>,
        connection: &PinConnection,
    ) -> Result<Arc<Self>, InterruptError> {
        let pin = Arc::new(Self {
            host,
            interrupt: Interrupt::new(router),
            state: Mutex::default(),
        });
        let source: Arc<dyn LevelSource> = pin.clone();
        connection.controller.add_source(connection.line, &source)?;
        Ok(pin)
    }

    /// Disables the pin while the function signals messages.
    pub(crate) fn set_messages(&self, has_messages: bool) {
        let mut state = self.state();
        state.has_messages = has_messages;
        self.update(&mut state);
    }

    /// Enables or disables the pin.
    fn update(&self, state: &mut State) {
        let wanted = state.is_used && !state.has_messages;
        if wanted == state.is_enabled {
            return;
        }
        match self.switch(wanted) {
            Ok(()) => state.is_enabled = wanted,
            // The guest notices missing interrupts as timeouts of the device.
            Err(error) => {
                log::error!("the host cannot change the pin of a passed-through device: {error}");
            }
        }
    }

    /// Lets the function signal its pin, or ends this.
    fn switch(&self, is_enabled: bool) -> Result<(), InterruptError> {
        let mut events = Vec::new();
        if is_enabled {
            let signal = self.interrupt.signal();
            InterruptSignal::use_events([&signal])?;
            events.extend(signal.event());
        }
        self.host
            .set_interrupts(InterruptKind::Pin, &events)
            .map_err(|source| InterruptError::Event { source })?;
        if !is_enabled {
            self.interrupt.forget_pending();
        }
        Ok(())
    }

    /// Locks the state. The lock cannot be poisoned, because no code panics while it holds the
    /// lock.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl LevelSource for PinInterrupt {
    fn set_message(&self, message: Option<InterruptMessage>) {
        let mut state = self.state();
        let connected = match message {
            Some(message) => self.interrupt.connect(message),
            None => self.interrupt.disconnect(),
        };
        if let Err(error) = connected {
            log::error!("cannot connect the pin of a passed-through device: {error}");
            return;
        }
        // While the guest masks the line, the event keeps an interrupt that the function signals.
        state.is_used |= message.is_some();
        self.update(&mut state);
    }

    fn unmask(&self) {
        if self.state().is_enabled
            && let Err(error) = self.host.unmask_pin()
        {
            log::error!("cannot unmask the pin of a passed-through device: {error}");
        }
    }
}
