//! A thread that waits for the end of the parent process, because macOS sends no signal for it.

use std::io;
use std::sync::{Mutex, PoisonError};

use nix::errno::Errno;
use nix::sys::event::{EvFlags, EventFilter, FilterFlag, KEvent, Kqueue};
use nix::sys::signal::SigSet;
use rustix::process::{Signal, getpid, getppid, kill_process};

use crate::diagnostics::tell;

/// The signal for the end of the parent process, if this process still depends on it.
static REQUESTED: Mutex<Option<Signal>> = Mutex::new(None);

/// Requests this signal for the end of the parent process.
pub(super) fn request_signal(signal: Signal) -> io::Result<()> {
    let parent = getppid().ok_or(io::ErrorKind::NotFound)?;
    let parent = usize::try_from(parent.as_raw_nonzero().get()).map_err(io::Error::other)?;
    let queue = Kqueue::new()?;
    let end_of_parent = KEvent::new(
        parent,
        EventFilter::EVFILT_PROC,
        EvFlags::EV_ADD,
        FilterFlag::NOTE_EXIT,
        0,
        0,
    );
    // This fails if the parent has already ended.
    queue.kevent(&[end_of_parent], &mut [], None)?;
    set_request(Some(signal));
    kiln_thread::thread("parent-process").spawn(move || wait_for_end(&queue, end_of_parent))?;
    Ok(())
}

/// Withdraws the request. The thread sends no signal after this function has returned.
#[expect(clippy::unnecessary_wraps, reason = "the call of Linux can fail")]
pub(super) fn withdraw_request() -> io::Result<()> {
    set_request(None);
    Ok(())
}

/// Changes the requested signal.
fn set_request(signal: Option<Signal>) {
    *REQUESTED.lock().unwrap_or_else(PoisonError::into_inner) = signal;
}

/// Waits for the end of the parent process, and sends the requested signal to this process.
fn wait_for_end(queue: &Kqueue, placeholder: KEvent) {
    // The main thread receives the signals of the process, but blocks them only later.
    let _ = SigSet::all().thread_block();
    let mut events = [placeholder];
    while let Err(error) = queue.kevent(&[], &mut events, None) {
        if error != Errno::EINTR {
            tell(format_args!(
                "warning: cannot observe the parent process: {error}"
            ));
            return;
        }
    }
    let requested = REQUESTED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(signal) = *requested {
        let _ = kill_process(getpid(), signal);
    }
}
