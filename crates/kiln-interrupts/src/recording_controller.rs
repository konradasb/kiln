//! An interrupt controller for tests without KVM.

use std::collections::BTreeMap;
use std::mem;
use std::sync::{Mutex, MutexGuard, PoisonError};

use kiln_event::Event;
use kiln_hypervisor::{
    Gsi, HypervisorError, InterruptController, InterruptLineController, InterruptMessage,
    InterruptRoute,
};

/// An interrupt controller that records interrupts instead of raising them.
#[derive(Debug, Default)]
pub struct RecordingController {
    /// The recorded state.
    recorded: Mutex<Recorded>,
}

/// The state of a [`RecordingController`].
#[derive(Debug, Default)]
struct Recorded {
    /// The connected event of each line.
    events: BTreeMap<Gsi, Event>,
    /// The message of each line that has a route.
    routes: BTreeMap<Gsi, InterruptMessage>,
    /// The number of times that the routes were replaced.
    route_changes: u32,
    /// The messages raised without an event.
    messages: Vec<InterruptMessage>,
    /// The raised pins.
    pins: Vec<u32>,
}

impl RecordingController {
    /// Returns the interrupts that a guest would have received since the last call: first those
    /// raised without an event, and then the others in the order of their lines.
    #[must_use]
    pub fn take_interrupts(&self) -> Vec<InterruptMessage> {
        let mut recorded = self.recorded();
        let mut messages = mem::take(&mut recorded.messages);
        let signalled = recorded.events.iter().filter(|(_, event)| event.take());
        messages.extend(signalled.filter_map(|(gsi, _)| recorded.routes.get(gsi).copied()));
        messages
    }

    /// Returns the pins that were raised since the last call.
    #[must_use]
    pub fn take_pins(&self) -> Vec<u32> {
        mem::take(&mut self.recorded().pins)
    }

    /// Returns the number of times that the routes were replaced, which is slow in KVM.
    #[must_use]
    pub fn route_changes(&self) -> u32 {
        self.recorded().route_changes
    }

    /// Returns the message of a line, if it has a route.
    #[cfg(all(test, target_arch = "x86_64"))]
    pub(crate) fn route(&self, gsi: Gsi) -> Option<InterruptMessage> {
        self.recorded().routes.get(&gsi).copied()
    }

    /// Locks the recorded state.
    fn recorded(&self) -> MutexGuard<'_, Recorded> {
        self.recorded.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl InterruptController for RecordingController {
    fn raise_interrupt(&self, message: InterruptMessage) {
        self.recorded().messages.push(message);
    }

    fn raise_pin(&self, pin: u32) {
        self.recorded().pins.push(pin);
    }

    fn lines(&self) -> Option<&dyn InterruptLineController> {
        Some(self)
    }
}

impl InterruptLineController for RecordingController {
    fn connect_interrupt(&self, gsi: Gsi, event: &Event) -> Result<(), HypervisorError> {
        let event = event
            .try_clone()
            .map_err(|source| HypervisorError::Refused {
                action: "clone an event",
                source,
            })?;
        self.recorded().events.insert(gsi, event);
        Ok(())
    }

    fn disconnect_interrupt(&self, gsi: Gsi, _event: &Event) -> Result<(), HypervisorError> {
        self.recorded().events.remove(&gsi);
        Ok(())
    }

    fn set_interrupt_routes(&self, routes: &[InterruptRoute]) -> Result<(), HypervisorError> {
        let mut recorded = self.recorded();
        recorded.routes = routes
            .iter()
            .map(|route| (route.gsi, route.message))
            .collect();
        recorded.route_changes = recorded.route_changes.saturating_add(1);
        Ok(())
    }
}
