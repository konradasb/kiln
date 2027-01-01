//! Channels for messages, which [`Mistake::NoWakeups`](crate::Mistake::NoWakeups) makes useless.
//!
//! The channels of loom have no end and no timeouts.

use std::collections::VecDeque;
use std::fmt::{self, Debug, Formatter};
use std::sync::mpsc::{RecvError, RecvTimeoutError, SendError, TryRecvError};
use std::sync::{Arc, PoisonError};
use std::thread::panicking;
use std::time::Duration;

use loom::sync::{Mutex, MutexGuard};

use crate::Condvar;

/// The side of a channel that sends messages, with methods of the standard library.
pub struct Sender<T>(Arc<Channel<T>>);

/// The side of a channel that receives messages, with methods of the standard library.
pub struct Receiver<T>(Arc<Channel<T>>);

/// The state that both sides share.
struct Channel<T> {
    /// The messages and the sides.
    state: Mutex<State<T>>,
    /// Signalled after a message, and at the end of the sender.
    has_changed: Condvar,
}

/// The messages and the sides of a channel.
struct State<T> {
    /// The messages that were not received yet.
    messages: VecDeque<T>,
    /// Whether the sender exists.
    has_sender: bool,
    /// Whether the receiver exists.
    has_receiver: bool,
}

/// Returns an empty channel.
#[must_use]
pub fn channel<T>() -> (Sender<T>, Receiver<T>) {
    let channel = Arc::new(Channel {
        state: Mutex::new(State {
            messages: VecDeque::new(),
            has_sender: true,
            has_receiver: true,
        }),
        has_changed: Condvar::new(),
    });
    (Sender(Arc::clone(&channel)), Receiver(channel))
}

impl<T> Channel<T> {
    /// Returns the state.
    fn state(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<T> Sender<T> {
    /// Sends a message.
    ///
    /// # Errors
    ///
    /// Fails if the receiver was dropped.
    pub fn send(&self, message: T) -> Result<(), SendError<T>> {
        let mut state = self.0.state();
        if !state.has_receiver {
            return Err(SendError(message));
        }
        state.messages.push_back(message);
        self.0.has_changed.notify_all();
        Ok(())
    }
}

impl<T> Receiver<T> {
    /// Waits for a message.
    ///
    /// # Errors
    ///
    /// Fails if the sender was dropped, and no message is left.
    pub fn recv(&self) -> Result<T, RecvError> {
        let mut state = self.0.state();
        loop {
            if let Some(message) = state.messages.pop_front() {
                return Ok(message);
            }
            if !state.has_sender {
                return Err(RecvError);
            }
            let waited = self.0.has_changed.wait(state);
            state = waited.unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Returns a message if there is one.
    ///
    /// # Errors
    ///
    /// Fails if there is no message.
    pub fn try_recv(&self) -> Result<T, TryRecvError> {
        let mut state = self.0.state();
        let message = state.messages.pop_front();
        message.ok_or(if state.has_sender {
            TryRecvError::Empty
        } else {
            TryRecvError::Disconnected
        })
    }

    /// Does the same as [`Self::try_recv`] if `time` is zero, and as [`Self::recv`] otherwise: the
    /// time never ends, so a missing message is a deadlock.
    ///
    /// # Errors
    ///
    /// Fails like these methods.
    pub fn recv_timeout(&self, time: Duration) -> Result<T, RecvTimeoutError> {
        if time.is_zero() {
            return self.try_recv().map_err(|error| match error {
                TryRecvError::Empty => RecvTimeoutError::Timeout,
                TryRecvError::Disconnected => RecvTimeoutError::Disconnected,
            });
        }
        self.recv().map_err(Into::into)
    }
}

impl<T> Drop for Sender<T> {
    fn drop(&mut self) {
        // A model that has failed has no state any more.
        if !panicking() {
            self.0.state().has_sender = false;
            self.0.has_changed.notify_all();
        }
    }
}

impl<T> Drop for Receiver<T> {
    fn drop(&mut self) {
        if !panicking() {
            self.0.state().has_receiver = false;
        }
    }
}

impl<T> Debug for Sender<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Sender").finish_non_exhaustive()
    }
}

impl<T> Debug for Receiver<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Receiver").finish_non_exhaustive()
    }
}
