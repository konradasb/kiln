//! The threads of a session between the terminal of the user and a guest, such as `kiln console` or
//! `kiln exec`.
//!
//! The output, the input, the signals and the messages about them have one thread each. No thread
//! waits for another one.
//! A terminal that accepts no output, or a guest that sends an incomplete message, therefore cannot
//! prevent the end of Kiln. The threads end with the process.

use std::io;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

use crate::Error;
use crate::failure::{Failure, host_failure};

/// The threads of one session, whose end has the type `E`.
#[derive(Debug)]
pub(crate) struct SessionThreads<E> {
    /// Receives the end from any thread.
    sender: Sender<Result<E, Error>>,
    /// Returns the ends in the order of their arrival.
    ends: Receiver<Result<E, Error>>,
}

impl<E: Send + 'static> SessionThreads<E> {
    /// Returns a session without threads.
    pub(crate) fn new() -> Self {
        let (sender, ends) = channel();
        Self { sender, ends }
    }

    /// Starts a thread. If `work` returns a result, the session ends with it. Otherwise, the
    /// session continues with the other threads.
    ///
    /// `work` must not use `io::stdout` or `io::stderr`, whose locks the main thread needs at the
    /// end of the process.
    pub(crate) fn start(
        &self,
        name: &str,
        work: impl FnOnce() -> Option<Result<E, Error>> + Send + 'static,
    ) -> Result<(), Failure> {
        let sender = self.sender.clone();
        start_thread(name, move || {
            if let Some(end) = work() {
                // The session may already have ended for another reason.
                let _ = sender.send(end);
            }
        })
    }

    /// Waits for the first end. The other threads continue until the process exits.
    pub(crate) fn wait_for_end(self) -> Result<E, Error> {
        let Self { sender, ends } = self;
        drop(sender);
        ends.recv().unwrap_or_else(|_| {
            let error = io::Error::other("all threads of the session have ended");
            Err(host_failure("to continue the session", &error).into())
        })
    }
}

/// Starts a thread that ends with the process.
pub(crate) fn start_thread(
    name: &str,
    work: impl FnOnce() + Send + 'static,
) -> Result<(), Failure> {
    let started = thread::Builder::new().name(name.to_owned()).spawn(work);
    started
        .map(drop)
        .map_err(|error| host_failure("to start a thread", &error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blocked_thread_does_not_delay_the_end() {
        let threads = SessionThreads::new();
        let (_blocker, blocked) = channel::<()>();
        let block = move || {
            let _ = blocked.recv();
            None
        };
        threads.start("output", block).unwrap();
        threads.start("input", || None).unwrap();
        threads.start("signals", || Some(Ok(7))).unwrap();
        assert_eq!(threads.wait_for_end().unwrap(), 7);
    }

    #[test]
    fn a_session_without_threads_is_a_failure() {
        let threads = SessionThreads::<()>::new();
        threads.start("input", || None).unwrap();
        assert!(matches!(threads.wait_for_end(), Err(Error::Failure(_))));
    }
}
