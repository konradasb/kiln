//! The device's side of an interrupt.

use std::sync::Arc;

use vmm_sys_util::eventfd::EventFd;

use crate::InterruptError;
use crate::line::Line;

/// Raises an interrupt from any thread. All clones raise the same interrupt.
#[derive(Clone, Debug)]
pub struct InterruptSignal(Arc<Line>);

impl InterruptSignal {
    /// Returns a signal of a line.
    pub(crate) fn new(line: Arc<Line>) -> Self {
        Self(line)
    }

    /// Raises the interrupt. If the guest has masked it, the interrupt remains pending. Several
    /// signals can be delivered as one interrupt.
    pub fn raise(&self) {
        self.0.raise();
    }

    /// Gives each of these interrupts of one VM an [event](Self::event), for a back end outside
    /// this process. The events exist until the last signal is dropped. An interrupt that already
    /// has an event is unchanged.
    ///
    /// # Errors
    ///
    /// Fails if the VM has no free interrupt line, if the process has no free file descriptor, or
    /// if the hypervisor refuses.
    pub fn use_events<'a>(
        signals: impl IntoIterator<Item = &'a Self, IntoIter: Clone>,
    ) -> Result<(), InterruptError> {
        let signals = signals.into_iter();
        let mut routes = Vec::new();
        for signal in signals.clone() {
            routes.extend(signal.0.use_event()?);
        }
        let Some(first) = signals.clone().next() else {
            return Ok(());
        };
        first.0.router().route(routes)?;
        for signal in signals {
            signal.0.connect_event()?;
        }
        Ok(())
    }

    /// Returns the event that raises the interrupt when it is signalled, or `None` if
    /// [`Self::use_events`] has not created one.
    #[must_use]
    pub fn event(&self) -> Option<Arc<EventFd>> {
        self.0.event()
    }
}
