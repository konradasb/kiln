//! Threads that are started before there is a VM.

use std::io;
use std::thread::JoinHandle;

use kiln_thread::{IdleThread, thread};

/// Runs `work` in the idle thread, if there is one, or in a new thread with this name.
///
/// # Errors
///
/// Fails if the host cannot create a thread.
pub(crate) fn start_thread(
    idle: Option<IdleThread>,
    name: &str,
    work: impl FnOnce() + Send + 'static,
) -> io::Result<JoinHandle<()>> {
    match idle {
        Some(idle) => Ok(idle.run(work)),
        None => thread(name).spawn(work),
    }
}
