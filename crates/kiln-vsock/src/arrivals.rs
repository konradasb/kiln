//! Host programs whose connections arrive through another thread, such as the one that serves the
//! API.

use std::io::{self, Write};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kiln_event::Event;

use crate::greeting::{self, Refusal};

/// The maximum number of host programs that wait for the driver of the guest. It equals the backlog
/// of the listening socket.
const MAX_WAITING: usize = 128;

/// The queue of connections for the device task.
#[derive(Debug)]
pub(crate) struct Arrivals {
    /// The connections.
    waiting: Mutex<Vec<UnixStream>>,
    /// The event that wakes the task.
    pub(crate) event: Arc<Event>,
}

impl Arrivals {
    /// Returns an empty queue.
    pub(crate) fn new() -> io::Result<Self> {
        Ok(Self {
            waiting: Mutex::default(),
            event: Arc::new(Event::new()?),
        })
    }

    /// Sends `greeting` to a host program, and adds its connection to the queue. The program is
    /// refused if the queue is full.
    pub(crate) fn add(&self, stream: UnixStream, greeting: &[u8]) {
        // The task may reply as soon as the connection is in the queue, so the greeting is first.
        if let Err(error) = (&stream).write_all(greeting) {
            log::debug!("a host program disconnected before its vsock connection: {error}");
            return;
        }
        let mut waiting = self.waiting();
        if waiting.len() >= MAX_WAITING {
            greeting::refuse(&stream, Refusal::TooManyConnections);
            return;
        }
        waiting.push(stream);
        drop(waiting);
        // `signal` cannot fail for an event.
        let _ = self.event.signal();
    }

    /// Removes and returns all connections.
    pub(crate) fn take(&self) -> Vec<UnixStream> {
        std::mem::take(&mut self.waiting())
    }

    /// Locks the queue. No thread can panic while it changes the queue, so a poisoned lock is
    /// valid.
    fn waiting(&self) -> MutexGuard<'_, Vec<UnixStream>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
