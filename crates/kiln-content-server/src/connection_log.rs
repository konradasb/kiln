//! The log of a listener.
//!
//! The rate of the messages is [limited](crate::message_limit) for each kind of failure, so that
//! many failures of one kind do not hide those of another. The threads of all connections write to
//! the log, but only the thread of the listener ends the intervals. A signal therefore tells this
//! thread when an interval begins.

use std::fmt::Display;
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::sync::Mutex;
use std::time::Instant;

use kiln_message_socket::displayable;

use crate::lock;
use crate::message_limit::MessageLimit;
use crate::signal::Signal;

/// The log of a listener. Its file descriptor becomes readable when [`Self::deadline`] changes.
#[derive(Debug)]
pub(crate) struct ConnectionLog<'task> {
    /// What the server does for a VM. The messages report failures to do it.
    task: &'task str,
    /// The limits of the messages.
    limits: Mutex<Limits>,
    /// The signal for a new deadline.
    has_new_deadline: Signal,
}

/// The limit of each kind of message.
#[derive(Debug, Default)]
struct Limits {
    /// Connections that a process opened beyond its limit.
    refusals: MessageLimit,
    /// Connections that failed.
    failures: MessageLimit,
    /// Connections that the host had no resources to accept.
    shortages: MessageLimit,
}

impl Limits {
    /// Returns the limits of all kinds.
    fn all(&mut self) -> [&mut MessageLimit; 3] {
        [&mut self.refusals, &mut self.failures, &mut self.shortages]
    }
}

impl<'task> ConnectionLog<'task> {
    /// Creates a log for failures to do `task`. Fails if this process has reached its limit of open
    /// files.
    pub(crate) fn new(task: &'task str) -> io::Result<Self> {
        Ok(Self {
            task,
            limits: Mutex::default(),
            has_new_deadline: Signal::new()?,
        })
    }

    /// Logs the refusal of a connection.
    pub(crate) fn refused(&self, reason: &str) {
        let message = format!("cannot {}: {reason}", self.task);
        self.write(message, |limits| &mut limits.refusals);
    }

    /// Logs the failure of a connection. The error can contain text from a client.
    pub(crate) fn failed(&self, error: &impl Display) {
        let error = displayable(&error.to_string());
        let message = format!("cannot {}: {error}", self.task);
        self.write(message, |limits| &mut limits.failures);
    }

    /// Logs that the host lacks resources for a connection.
    pub(crate) fn not_accepted(&self, error: &impl Display) {
        let message = format!("cannot accept the connection of a VM: {error}");
        self.write(message, |limits| &mut limits.shortages);
    }

    /// Logs or counts a message.
    fn write(&self, message: String, kind: impl FnOnce(&mut Limits) -> &mut MessageLimit) {
        // The lock is not held while the message is written.
        let message = kind(&mut lock(&self.limits)).admit(message, Instant::now());
        if let Some(message) = message {
            log::error!("{message}");
            self.has_new_deadline.raise();
        }
    }

    /// Returns the time of the next call of [`Self::write_due`], if one is necessary.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        // A change after this line raises the signal again.
        self.has_new_deadline.clear();
        let mut limits = lock(&self.limits);
        let deadlines = limits.all().map(|limit| limit.deadline());
        deadlines.into_iter().flatten().min()
    }

    /// Logs the omitted messages of each interval that is over.
    pub(crate) fn write_due(&self) {
        let now = Instant::now();
        let omitted = lock(&self.limits).all().map(|limit| limit.take_due(now));
        for omitted in omitted.into_iter().flatten() {
            log::error!("{omitted}");
        }
    }

    /// Logs all omitted messages, at the end of the server.
    pub(crate) fn finish(self) {
        let omitted = lock(&self.limits).all().map(MessageLimit::take_all);
        for omitted in omitted.into_iter().flatten() {
            log::error!("{omitted}");
        }
    }
}

/// The descriptor becomes readable when the deadline changes.
impl AsFd for ConnectionLog<'_> {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.has_new_deadline.as_fd()
    }
}
