//! The CPU time of another thread, from the clock that POSIX gives each thread.

use std::mem::MaybeUninit;
use std::os::unix::thread::JoinHandleExt;
use std::thread::JoinHandle;
use std::time::Duration;

use super::time_of;

/// Returns the CPU time of a thread. With musl, the clock of an ended thread is that of the caller.
pub(super) fn time_of_thread<T>(thread: &JoinHandle<T>) -> Option<Duration> {
    clock_of_thread(thread).and_then(time_of)
}

/// Returns the CPU-time clock of a thread.
fn clock_of_thread<T>(thread: &JoinHandle<T>) -> Option<libc::clockid_t> {
    let mut clock = MaybeUninit::uninit();
    // SAFETY: the C library knows a thread until its handle is joined or dropped, even if the
    // thread has ended by now, and `clock` has room for the result.
    let result = unsafe { libc::pthread_getcpuclockid(thread_id(thread)?, clock.as_mut_ptr()) };
    if result != 0 {
        return None;
    }
    // SAFETY: the call has succeeded, so it wrote the clock.
    Some(unsafe { clock.assume_init() })
}

/// Returns the C library's identifier of a thread. With musl, Rust exposes it as a number.
#[cfg(target_env = "musl")]
fn thread_id<T>(thread: &JoinHandle<T>) -> Option<libc::pthread_t> {
    let address = usize::try_from(thread.as_pthread_t()).ok()?;
    Some(std::ptr::with_exposed_provenance_mut(address))
}

/// Returns the C library's identifier of a thread.
#[cfg(not(target_env = "musl"))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the conversion can fail with musl"
)]
fn thread_id<T>(thread: &JoinHandle<T>) -> Option<libc::pthread_t> {
    Some(thread.as_pthread_t())
}
