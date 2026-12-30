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
    /// if the hypervisor refuses. All interrupts are unchanged then, so that a device in this
    /// process can still raise them.
    pub fn use_events<'a>(
        signals: impl IntoIterator<Item = &'a Self>,
    ) -> Result<(), InterruptError> {
        let signals = signals.into_iter();
        let new: Vec<_> = signals.filter(|signal| signal.event().is_none()).collect();
        Self::create_events(&new)
            .inspect_err(|_| new.iter().for_each(|signal| signal.0.remove_event()))
    }

    /// Creates an event for each of these interrupts, and connects it.
    fn create_events(signals: &[&Self]) -> Result<(), InterruptError> {
        let Some(first) = signals.first() else {
            return Ok(());
        };
        let mut routes = Vec::new();
        for signal in signals {
            routes.extend(signal.0.use_event()?);
        }
        first.0.router().route(routes)?;
        signals
            .iter()
            .try_for_each(|signal| signal.0.connect_event())
    }

    /// Returns the event that raises the interrupt when it is signalled, or `None` if
    /// [`Self::use_events`] has not created one.
    #[must_use]
    pub fn event(&self) -> Option<Arc<EventFd>> {
        self.0.event()
    }
}
