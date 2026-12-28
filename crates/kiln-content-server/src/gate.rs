//! Fetches that a test observes and releases one by one.

use std::collections::BTreeSet;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use crate::{Cancellation, SourceError, lock};

/// The maximum time that a test waits for an event.
pub(crate) const LIMIT: Duration = Duration::from_secs(20);

/// Holds each fetch until the test releases it, or until its cancellation.
#[derive(Debug)]
pub(crate) struct Gate {
    /// Receives the number of each started fetch.
    started: Sender<u64>,
    /// The released fetches.
    released: Mutex<BTreeSet<u64>>,
    /// Wakes the fetches after a release.
    changed: Condvar,
}

impl Gate {
    /// Returns a gate, and the numbers of the started fetches.
    pub(crate) fn new() -> (Self, Receiver<u64>) {
        let (started, starts) = channel();
        let gate = Self {
            started,
            released: Mutex::default(),
            changed: Condvar::new(),
        };
        (gate, starts)
    }

    /// Reports the start of a fetch, and waits for its release.
    pub(crate) fn pass(&self, number: u64, end: &Cancellation) -> Result<(), SourceError> {
        self.started.send(number)?;
        let mut released = lock(&self.released);
        while !released.remove(&number) {
            if end.is_cancelled() {
                return Err("cancelled".into());
            }
            let step = Duration::from_millis(5);
            released = self.changed.wait_timeout(released, step).unwrap().0;
        }
        Ok(())
    }

    /// Releases a fetch.
    pub(crate) fn release(&self, number: u64) {
        lock(&self.released).insert(number);
        self.changed.notify_all();
    }
}
