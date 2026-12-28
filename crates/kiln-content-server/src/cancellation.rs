//! The end of a server, and of fetches whose result is no longer needed.

use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use rustix::event::PollFlags;

use crate::lock;
use crate::signal::{Signal, wait};

/// Tells other threads that they should finish. All clones share one state.
///
/// A fetch should check it between its steps. Its file descriptor becomes readable on
/// cancellation, so a fetch can also await it with `poll`, together with a socket.
#[derive(Clone, Debug)]
pub struct Cancellation(Arc<State>);

/// The state of a cancellation.
#[derive(Debug)]
struct State {
    /// Whether the cancellation has happened.
    is_cancelled: AtomicBool,
    /// The signal for threads that wait. It is never cleared.
    signal: Signal,
    /// The cancellations that follow this one.
    children: Mutex<Vec<Weak<State>>>,
}

impl Cancellation {
    /// Creates a cancellation that has not happened.
    ///
    /// # Errors
    ///
    /// Fails if this process has reached its limit of open files.
    pub fn new() -> io::Result<Self> {
        Ok(Self(Arc::new(State {
            is_cancelled: AtomicBool::new(false),
            signal: Signal::new()?,
            children: Mutex::default(),
        })))
    }

    /// Tells all threads that they should finish. Further calls have no effect.
    pub fn cancel(&self) {
        let mut waiting = vec![Arc::clone(&self.0)];
        while let Some(state) = waiting.pop() {
            let mut children = lock(&state.children);
            state.is_cancelled.store(true, Ordering::Release);
            state.signal.raise();
            waiting.extend(children.drain(..).filter_map(|child| child.upgrade()));
        }
    }

    /// Returns whether the threads should finish.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.is_cancelled.load(Ordering::Acquire)
    }

    /// Waits for this time, for example before another attempt. Returns early on cancellation, and
    /// returns whether it has happened.
    #[must_use]
    pub fn wait(&self, time: Duration) -> bool {
        // Without a deadline that the clock can represent, only a cancellation ends the wait.
        let deadline = Instant::now().checked_add(time);
        // An error, for example a lack of memory, ends the wait early.
        let _ = wait([(self.as_fd(), PollFlags::IN)], deadline);
        self.is_cancelled()
    }

    /// Creates a cancellation that also happens with this one.
    pub(crate) fn child(&self) -> io::Result<Self> {
        let child = Self::new()?;
        let mut children = lock(&self.0.children);
        // The lock orders this check and `cancel`.
        if self.is_cancelled() {
            child.cancel();
        } else {
            children.retain(|child| child.strong_count() > 0);
            children.push(Arc::downgrade(&child.0));
        }
        Ok(child)
    }
}

/// The descriptor becomes readable on cancellation. It must not be read.
impl AsFd for Cancellation {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.signal.as_fd()
    }
}

/// Cancels on drop.
#[derive(Debug)]
pub(crate) struct CancelOnDrop(pub(crate) Cancellation);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    #[test]
    fn a_cancellation_reaches_its_children_only() {
        let parent = Cancellation::new().unwrap();
        let (first, second) = (parent.child().unwrap(), parent.child().unwrap());
        let grandchild = first.child().unwrap();
        first.cancel();
        assert!(first.is_cancelled() && grandchild.is_cancelled());
        assert!(!parent.is_cancelled() && !second.is_cancelled());
        assert!(!second.wait(Duration::from_millis(1)));
        thread::scope(|scope| {
            let waiting = scope.spawn(|| second.wait(Duration::MAX));
            parent.cancel();
            assert!(waiting.join().unwrap());
        });
        assert!(parent.child().unwrap().is_cancelled());
    }
}
