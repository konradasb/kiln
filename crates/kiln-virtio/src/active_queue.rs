//! A queue served by a device, with its events.

use std::io;
use std::sync::Arc;

use kiln_interrupts::InterruptSignal;
use kiln_memory::GuestMemory;
use vmm_sys_util::eventfd::EventFd;

use crate::{Chain, Queue, QueueError};

/// A queue that a device serves.
#[derive(Debug)]
pub struct ActiveQueue {
    /// Index of the queue in the device.
    pub index: usize,
    /// The queue.
    pub queue: Queue,
    /// Signalled when the driver notifies the device of new chains.
    pub notifications: Arc<EventFd>,
    /// Interrupts the driver. `None` if the driver assigned no vector to the queue.
    pub interrupt: Option<InterruptSignal>,
}

impl ActiveQueue {
    /// Publishes all completed chains to the driver, and interrupts the driver if it requested an
    /// interrupt for them.
    ///
    /// # Errors
    ///
    /// Fails if the queue is no longer in RAM.
    pub fn publish(&mut self) -> Result<(), QueueError> {
        if self.queue.publish()?
            && let Some(interrupt) = &self.interrupt
        {
            interrupt.raise();
        }
        Ok(())
    }

    /// Returns the event that interrupts the driver, or `None` if the driver assigned no vector to
    /// the queue.
    ///
    /// # Errors
    ///
    /// Fails if [`Session::use_interrupt_events`](crate::Session::use_interrupt_events) has not
    /// created the event.
    pub fn interrupt_event(&self) -> io::Result<Option<Arc<EventFd>>> {
        let event = |interrupt: &InterruptSignal| {
            let missing = || io::Error::other("the interrupt of the queue has no event");
            interrupt.event().ok_or_else(missing)
        };
        self.interrupt.as_ref().map(event).transpose()
    }

    /// Serves up to `limit` chains in order and completes them. `serve_one` returns the number of
    /// bytes that it wrote to a chain.
    ///
    /// Returns whether more chains may be available. If not, the driver notifies the device of the
    /// next chain.
    ///
    /// # Errors
    ///
    /// Fails if the driver violated the protocol, or if `serve_one` fails.
    pub fn serve(
        &mut self,
        limit: usize,
        serve_one: impl FnMut(&GuestMemory, &Chain) -> Result<u32, QueueError>,
    ) -> Result<bool, QueueError> {
        Ok(self.serve_while(limit, || true, serve_one)? || self.queue.resume_notifications()?)
    }

    /// Like [`Self::serve`], but also stops once `may_continue` returns `false`. The return value
    /// is then `true`.
    ///
    /// If it is `false`, the queue was empty. The driver still sends no notification for the next
    /// chain, so the device must look at the queue again or call [`Queue::resume_notifications`].
    ///
    /// # Errors
    ///
    /// Fails under the same conditions as [`Self::serve`].
    pub fn serve_while(
        &mut self,
        limit: usize,
        mut may_continue: impl FnMut() -> bool,
        mut serve_one: impl FnMut(&GuestMemory, &Chain) -> Result<u32, QueueError>,
    ) -> Result<bool, QueueError> {
        for _ in 0..limit {
            if !may_continue() {
                break;
            }
            let Some(chain) = self.queue.pop()? else {
                self.publish()?;
                return Ok(false);
            };
            let written = serve_one(self.queue.memory(), &chain)?;
            self.queue.complete(chain, written)?;
        }
        self.publish()?;
        Ok(true)
    }
}
