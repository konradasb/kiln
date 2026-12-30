//! The state of an interrupt, which its owner and its signals share.
//!
//! A device in this process raises an interrupt with a request to the hypervisor. A back end in the
//! kernel or in another process cannot do this, and needs an eventfd that the hypervisor watches
//! (*irqfd*). KVM takes a lock of the whole host and searches the irqfds of all VMs for each new
//! one, so a line has an event only if a back end needs it (decision 0194).

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kiln_hypervisor::{Gsi, InterruptMessage};
use vmm_sys_util::eventfd::{EFD_CLOEXEC, EFD_NONBLOCK, EventFd};

use crate::{InterruptError, InterruptRouter};

/// An interrupt line.
#[derive(Debug)]
pub(crate) struct Line {
    /// The router, which delivers the interrupts.
    router: Arc<InterruptRouter>,
    /// The state. A device holds the lock while it raises an interrupt. Once the guest has masked
    /// the interrupt, no device can therefore still raise it.
    state: Mutex<State>,
}

/// The state of a [`Line`].
#[derive(Debug, Default)]
struct State {
    /// The message for the guest, or `None` while the interrupt is masked.
    message: Option<InterruptMessage>,
    /// Whether the router postpones the interrupts of this line.
    is_postponed: bool,
    /// Whether an interrupt is pending. If the line has an event, the event contains this state.
    is_pending: bool,
    /// The event, if a back end outside this process needs one.
    event: Option<LineEvent>,
}

/// The event of a line.
#[derive(Debug)]
struct LineEvent {
    /// The number of the line in the hypervisor.
    gsi: Gsi,
    /// The event.
    event: Arc<EventFd>,
    /// Whether the hypervisor watches the event.
    is_connected: bool,
}

impl LineEvent {
    /// Signals the event.
    fn signal(&self) {
        // The write fails only if the counter of the event would overflow. The interrupt is pending
        // then.
        let _ = self.event.write(1);
    }
}

impl Line {
    /// Returns a line without a message.
    pub(crate) fn new(router: &Arc<InterruptRouter>) -> Self {
        Self {
            router: Arc::clone(router),
            state: Mutex::default(),
        }
    }

    /// Returns the router.
    pub(crate) fn router(&self) -> &InterruptRouter {
        &self.router
    }

    /// Raises the interrupt, or records it as pending.
    pub(crate) fn raise(&self) {
        let mut state = self.state();
        match (&state.event, state.message) {
            (Some(event), _) => event.signal(),
            (None, Some(message)) if !state.is_postponed => self.router.raise(message),
            (None, _) => state.is_pending = true,
        }
    }

    /// Sets the message, and delivers a pending interrupt. If the line has an event, returns its
    /// route instead. The caller must set the route, and then call [`Self::connect_event`].
    pub(crate) fn set_message(
        self: &Arc<Self>,
        message: InterruptMessage,
    ) -> Option<(Gsi, InterruptMessage)> {
        let mut state = self.state();
        state.message = Some(message);
        if let Some(event) = &state.event {
            return Some((event.gsi, message));
        }
        state.is_postponed |= self.router.postpone(self);
        self.deliver_pending(&mut state);
        None
    }

    /// Ends the postponement, and delivers a pending interrupt.
    pub(crate) fn end_postponement(&self) {
        let mut state = self.state();
        state.is_postponed = false;
        self.deliver_pending(&mut state);
    }

    /// Delivers a pending interrupt if the line is connected.
    fn deliver_pending(&self, state: &mut State) {
        if let Some(message) = state.message
            && !state.is_postponed
            && std::mem::take(&mut state.is_pending)
        {
            self.router.raise(message);
        }
    }

    /// Gives the line an event if it has none, and returns the new route of a line with a message.
    /// The caller must set the route, and then call [`Self::connect_event`].
    pub(crate) fn use_event(&self) -> Result<Option<(Gsi, InterruptMessage)>, InterruptError> {
        let mut state = self.state();
        if state.event.is_some() {
            return Ok(None);
        }
        let event = EventFd::new(EFD_NONBLOCK | EFD_CLOEXEC)
            .map_err(|source| InterruptError::Event { source })?;
        let event = LineEvent {
            gsi: self.router.take_line()?,
            event: Arc::new(event),
            is_connected: false,
        };
        if std::mem::take(&mut state.is_pending) {
            event.signal();
        }
        let route = state.message.map(|message| (event.gsi, message));
        state.event = Some(event);
        Ok(route)
    }

    /// Removes the event, which no back end uses yet. The line then raises its interrupts itself.
    pub(crate) fn remove_event(&self) {
        let mut state = self.state();
        let Some(event) = state.event.take() else {
            return;
        };
        if event.is_connected
            && let Err(error) = self.router.disconnect(event.gsi, &event.event)
        {
            log::error!("cannot remove the event of an interrupt: {error}");
            state.event = Some(event);
            return;
        }
        self.router.release_line(event.gsi);
        state.is_pending = event.event.read().is_ok();
        self.deliver_pending(&mut state);
    }

    /// Lets the hypervisor watch the event, if the line has an event and a message.
    pub(crate) fn connect_event(&self) -> Result<(), InterruptError> {
        let mut state = self.state();
        let is_masked = state.message.is_none();
        if let Some(event) = &mut state.event
            && !event.is_connected
            && !is_masked
        {
            self.router.connect(event.gsi, &event.event)?;
            event.is_connected = true;
        }
        Ok(())
    }

    /// Removes the message.
    pub(crate) fn disconnect(&self) -> Result<(), InterruptError> {
        let mut state = self.state();
        state.message = None;
        if let Some(event) = &mut state.event
            && event.is_connected
        {
            self.router.disconnect(event.gsi, &event.event)?;
            event.is_connected = false;
        }
        Ok(())
    }

    /// Returns whether an interrupt is pending.
    pub(crate) fn is_pending(&self) -> bool {
        let state = self.state();
        match &state.event {
            // KVM consumes the signals of a connected event, so this function must not read them.
            Some(event) if event.is_connected || event.event.read().is_err() => false,
            Some(event) => {
                event.signal();
                true
            }
            None => state.is_pending,
        }
    }

    /// Discards a pending interrupt.
    pub(crate) fn forget_pending(&self) {
        let mut state = self.state();
        state.is_pending = false;
        if let Some(event) = &state.event
            && !event.is_connected
        {
            // The read fails if no interrupt is pending, and there is nothing to discard then.
            let _ = event.event.read();
        }
    }

    /// Returns the event, if the line has one.
    pub(crate) fn event(&self) -> Option<Arc<EventFd>> {
        let state = self.state();
        state.event.as_ref().map(|event| Arc::clone(&event.event))
    }

    /// Locks the state. The lock cannot be poisoned, because no code panics while it holds the
    /// lock.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        // The hypervisor must not watch the event of a line that is allocated again. The owner of
        // the interrupt has already disconnected the event, unless the hypervisor refused.
        match self.disconnect() {
            Ok(()) => {
                if let Some(event) = &self.state().event {
                    self.router.release_line(event.gsi);
                }
            }
            Err(error) => log::error!("an interrupt line is lost: {error}"),
        }
    }
}
