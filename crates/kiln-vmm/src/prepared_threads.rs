//! Threads that are started before there is a VM.

use std::io;
use std::thread::JoinHandle;

use kiln_thread::{ChosenThreads, IdleThread, thread};

/// Starts an idle thread for a part of a boot.
///
/// The thread requests long time slices and joins `with_long_slices`, because the thread that will
/// use it keeps normal ones. It then calls `prepare`.
///
/// # Errors
///
/// Fails if the host cannot create a thread.
pub(crate) fn idle_thread(
    name: &str,
    with_long_slices: &ChosenThreads,
    prepare: impl FnOnce() + Send + 'static,
) -> io::Result<IdleThread> {
    let with_long_slices = with_long_slices.clone();
    IdleThread::start(name, move || {
        if let Err(error) = with_long_slices.add_current() {
            log::debug!("a thread has normal time slices: {error}");
        }
        prepare();
    })
}

/// The idle thread that loads the boot files.
#[derive(Debug)]
pub(crate) struct PreparedLoaderThread {
    /// The thread.
    pub(crate) thread: IdleThread,
    /// All idle threads, which have long time slices until this thread ends them.
    pub(crate) with_long_slices: ChosenThreads,
}

/// Runs `work` in the idle thread, if there is one, or in a new thread with this name. A new thread
/// inherits the time slices of the caller.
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
