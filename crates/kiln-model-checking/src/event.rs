//! An event, which [`Mistake::NoWakeups`] makes useless.

use std::io;
use std::sync::Arc;

use loom::sync::Notify;

use crate::exploration::Mistake;

/// An event with the methods of `kiln_event::Event`, which wakes one thread.
///
/// A signal before the wait is not lost, and several signals before it count as one. A wait can
/// also end without a signal, like that for a file descriptor.
#[derive(Debug)]
pub struct Event(Arc<Notify>);

impl Event {
    /// Returns an event without a signal.
    ///
    /// # Errors
    ///
    /// Never fails. The result is that of the production code.
    pub fn new() -> io::Result<Self> {
        Ok(Self(Arc::new(Notify::new())))
    }

    /// Returns another reference to the same event.
    ///
    /// # Errors
    ///
    /// Never fails. The result is that of the production code.
    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self(Arc::clone(&self.0)))
    }

    /// Signals the event from the code under test.
    #[track_caller]
    pub fn signal(&self) {
        if !Mistake::NoWakeups.is_made() {
            self.signal_always();
        }
    }

    /// Signals the event from a part of the model that makes no mistakes.
    #[track_caller]
    pub fn signal_always(&self) {
        self.0.notify();
    }

    /// Waits for a signal, and takes it.
    #[track_caller]
    pub fn wait(&self) {
        self.0.wait();
    }
}
