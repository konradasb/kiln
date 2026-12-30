//! The delivery of interrupts to the hypervisor, and the allocation of lines for events.

use std::collections::BTreeMap;
#[cfg(any(test, target_arch = "aarch64"))]
use std::collections::BTreeSet;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use kiln_hypervisor::{
    Gsi, HypervisorError, INTERRUPT_PINS, InterruptController, InterruptLineController,
    InterruptMessage, InterruptRoute,
};
use thiserror::Error;
use vmm_sys_util::eventfd::EventFd;

use crate::line::Line;

/// The number of interrupt lines in KVM.
const LINE_COUNT: u32 = 4096;

/// An error of the interrupt routing.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum InterruptError {
    /// All interrupt lines are in use.
    #[error("all {LINE_COUNT} interrupt lines are in use")]
    NoLineLeft,
    /// The I/O APIC does not have this line.
    #[error("the I/O APIC has no line {line}")]
    NoSuchLine {
        /// The number of the line.
        line: u32,
    },
    /// The saved state is that of an I/O APIC with another number of lines.
    #[error("the saved state is of an I/O APIC with other lines")]
    WrongState,
    /// The host cannot create or duplicate an eventfd.
    #[error("cannot create an event for an interrupt: {source}")]
    Event {
        /// The cause.
        source: io::Error,
    },
    /// The hypervisor refused.
    #[error(transparent)]
    Hypervisor(#[from] HypervisorError),
}

/// Delivers the interrupts of a VM, and allocates the lines for those with an event. The hypervisor
/// can only replace all routes of these lines at once, so all interrupts of a VM share one router.
#[derive(Debug)]
pub struct InterruptRouter {
    /// The hypervisor's side of the VM.
    controller: Arc<dyn InterruptController>,
    /// The lines with an event, and the postponed interrupts.
    lines: Mutex<Lines>,
}

/// The lines with an event, and everything that the hypervisor does not have yet.
#[derive(Debug, Default)]
struct Lines {
    /// The allocated lines, each with its message if it has one.
    messages: BTreeMap<Gsi, Option<InterruptMessage>>,
    /// The postponed actions. `None` means that nothing is postponed.
    postponed: Option<Postponed>,
}

/// The actions to perform at the end of a postponement.
#[derive(Debug, Default)]
struct Postponed {
    /// The events to connect, by line.
    events: BTreeMap<Gsi, EventFd>,
    /// The connected lines without an event, which can have a pending interrupt. A line refers to
    /// its router, so the router must not own the line.
    lines: Vec<Weak<Line>>,
    /// The raised pins.
    #[cfg(any(test, target_arch = "aarch64"))]
    pins: BTreeSet<u32>,
}

impl Lines {
    /// Returns the routes of all lines that have a message.
    fn routes(&self) -> Vec<InterruptRoute> {
        let lines = self.messages.iter();
        let routes = lines.filter_map(|(gsi, message)| {
            message.map(|message| InterruptRoute { gsi: *gsi, message })
        });
        routes.collect()
    }
}

impl InterruptRouter {
    /// Returns a router for a VM without routes.
    #[must_use]
    pub fn new(controller: Arc<dyn InterruptController>) -> Arc<Self> {
        Arc::new(Self {
            controller,
            lines: Mutex::default(),
        })
    }

    /// Raises an interrupt in the guest.
    pub(crate) fn raise(&self, message: InterruptMessage) {
        self.controller.raise_interrupt(message);
    }

    /// Returns a signal that raises the edge-triggered interrupt of a pin of the hypervisor's
    /// interrupt controller. Such an interrupt has no message.
    #[cfg(any(test, target_arch = "aarch64"))]
    #[must_use]
    pub fn pin(self: &Arc<Self>, pin: u32) -> crate::PinSignal {
        crate::PinSignal::new(Arc::clone(self), pin)
    }

    /// Raises the interrupt of a pin.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn raise_pin(&self, pin: u32) {
        if let Some(postponed) = &mut self.lines().postponed {
            postponed.pins.insert(pin);
            return;
        }
        self.controller.raise_pin(pin);
    }

    /// Records a line whose interrupts must wait for the end of the postponement. Returns `false`
    /// if nothing is postponed.
    pub(crate) fn postpone(&self, line: &Arc<Line>) -> bool {
        let mut lines = self.lines();
        let Some(postponed) = &mut lines.postponed else {
            return false;
        };
        postponed.lines.push(Arc::downgrade(line));
        true
    }

    /// Allocates a free line that does not belong to a pin of the interrupt controller.
    pub(crate) fn take_line(&self) -> Result<Gsi, InterruptError> {
        let mut lines = self.lines();
        // The lines are sorted, so the first gap is the lowest free line.
        let used = lines.messages.range(Gsi(INTERRUPT_PINS)..);
        let mut used = used.map(|(gsi, _)| *gsi);
        let gsi = (INTERRUPT_PINS..LINE_COUNT)
            .map(Gsi)
            .find(|gsi| used.next() != Some(*gsi))
            .ok_or(InterruptError::NoLineLeft)?;
        lines.messages.insert(gsi, None);
        Ok(gsi)
    }

    /// Releases a line, which must have no connected event. The hypervisor keeps the route until
    /// the next update of the routes.
    pub(crate) fn release_line(&self, gsi: Gsi) {
        self.lines().messages.remove(&gsi);
    }

    /// Sets the messages of these lines. If a message differs from the current one, the hypervisor
    /// replaces all routes, which takes about as long for one line as for all.
    pub(crate) fn route(
        &self,
        messages: impl IntoIterator<Item = (Gsi, InterruptMessage)>,
    ) -> Result<(), InterruptError> {
        let mut lines = self.lines();
        let mut previous = Vec::new();
        for (gsi, message) in messages {
            let before = lines.messages.insert(gsi, Some(message)).flatten();
            if before != Some(message) {
                previous.push((gsi, before));
            }
        }
        if previous.is_empty() || lines.postponed.is_some() {
            return Ok(());
        }
        // The lock is held during the call, so that a concurrent change cannot be overwritten with
        // older routes.
        self.set_routes(&lines).inspect_err(|_| {
            lines.messages.extend(previous);
        })
    }

    /// Sets the message of a level-triggered pin. No event uses this route. KVM reports the end of
    /// an interrupt only if a pin has a route with its vector.
    #[cfg(target_arch = "x86_64")]
    pub(crate) fn route_pin(
        &self,
        pin: u32,
        message: InterruptMessage,
    ) -> Result<(), InterruptError> {
        self.route([(Gsi(pin), message)])
    }

    /// Connects an event to a line, or records the connection if connections are postponed.
    pub(crate) fn connect(&self, gsi: Gsi, event: &EventFd) -> Result<(), InterruptError> {
        let mut lines = self.lines();
        if let Some(postponed) = &mut lines.postponed {
            let event = event
                .try_clone()
                .map_err(|source| InterruptError::Event { source })?;
            postponed.events.insert(gsi, event);
            return Ok(());
        }
        Ok(self.event_lines()?.connect_interrupt(gsi, event)?)
    }

    /// Disconnects an event from a line, or removes its postponed connection.
    pub(crate) fn disconnect(&self, gsi: Gsi, event: &EventFd) -> Result<(), InterruptError> {
        let mut lines = self.lines();
        let postponed = lines.postponed.as_mut();
        if postponed.is_some_and(|postponed| postponed.events.remove(&gsi).is_some()) {
            return Ok(());
        }
        Ok(self.event_lines()?.disconnect_interrupt(gsi, event)?)
    }

    /// Postpones all interrupts, routes and connections until [`Self::connect_postponed`].
    pub fn postpone_connections(&self) {
        self.lines().postponed.get_or_insert_default();
    }

    /// Applies the postponed routes and connections, raises the pending interrupts, and ends the
    /// postponement.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor refuses. The VM is unusable then.
    pub fn connect_postponed(&self) -> Result<(), InterruptError> {
        let mut lines = self.lines();
        let postponed = lines.postponed.take().unwrap_or_default();
        // The routes include those of lines without a connected event. [`Self::route`] assumes from
        // now on that the hypervisor has the message of every line, and does not set it again.
        if lines.messages.values().any(Option::is_some) {
            self.set_routes(&lines)?;
        }
        for (gsi, event) in &postponed.events {
            self.event_lines()?.connect_interrupt(*gsi, event)?;
        }
        // A line locks the router while its own lock is held, so the router must not lock a line.
        drop(lines);
        for line in postponed.lines.iter().filter_map(Weak::upgrade) {
            line.end_postponement();
        }
        #[cfg(any(test, target_arch = "aarch64"))]
        for pin in postponed.pins {
            self.controller.raise_pin(pin);
        }
        Ok(())
    }

    /// Replaces the routes of the hypervisor. A hypervisor without interrupt lines needs no routes,
    /// because an event cannot be connected then.
    fn set_routes(&self, lines: &Lines) -> Result<(), InterruptError> {
        if let Some(controller) = self.controller.lines() {
            controller.set_interrupt_routes(&lines.routes())?;
        }
        Ok(())
    }

    /// Returns the interrupt lines of the hypervisor.
    fn event_lines(&self) -> Result<&dyn InterruptLineController, InterruptError> {
        let missing = HypervisorError::MissingCapability {
            capability: "interrupts from events",
        };
        Ok(self.controller.lines().ok_or(missing)?)
    }

    /// Locks the lines. The lock cannot be poisoned, because no code panics while it holds the
    /// lock.
    fn lines(&self) -> MutexGuard<'_, Lines> {
        self.lines.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests;
