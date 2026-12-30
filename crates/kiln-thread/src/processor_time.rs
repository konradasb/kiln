//! CPU time of threads and of the process.
//!
//! POSIX gives each thread a CPU-time clock, which any thread of the process can read with
//! `clock_gettime`. The files in `/proc` have the same numbers, but a confined thread cannot open
//! them.

use std::mem::MaybeUninit;
use std::os::unix::thread::JoinHandleExt;
use std::thread::JoinHandle;
use std::time::Duration;

/// Returns the CPU time of a thread, or `None` once the thread has ended. The time of a vCPU thread
/// includes that of the guest.
#[must_use]
pub fn processor_time_of_thread<T>(thread: &JoinHandle<T>) -> Option<Duration> {
    unless_finished(thread, || clock_of_thread(thread).and_then(time_of))
}

/// Returns the value that `read` obtains from the C library about a thread, or `None` if the thread
/// has ended. With musl, the clock of an ended thread is that of the caller. The check therefore
/// follows the read. A thread counts as finished before its end.
fn unless_finished<T, V>(thread: &JoinHandle<T>, read: impl FnOnce() -> Option<V>) -> Option<V> {
    read().filter(|_| !thread.is_finished())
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

/// Returns the CPU time of this process, including that of threads that have ended.
#[must_use]
pub fn processor_time_of_process() -> Option<Duration> {
    time_of(libc::CLOCK_PROCESS_CPUTIME_ID)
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

/// Reads a clock, or returns `None` if it does not exist.
fn time_of(clock: libc::clockid_t) -> Option<Duration> {
    let mut time = MaybeUninit::<libc::timespec>::uninit();
    // SAFETY: `time` has room for the result.
    if unsafe { libc::clock_gettime(clock, time.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: the call has succeeded, so it wrote the time.
    let time = unsafe { time.assume_init() };
    let seconds = u64::try_from(time.tv_sec).ok()?;
    Some(Duration::new(seconds, u32::try_from(time.tv_nsec).ok()?))
}

#[cfg(test)]
mod tests {
    use std::hint::spin_loop;
    use std::sync::mpsc::channel;
    use std::thread::spawn;

    use super::*;

    #[test]
    fn a_waiting_thread_uses_no_cpu_time() {
        let (stop, stopped) = channel::<()>();
        let idle = spawn(move || stopped.recv());
        let busy = spawn(|| {
            loop {
                spin_loop();
            }
        });
        let long = Duration::from_millis(20);
        while processor_time_of_thread(&busy).unwrap() < long {}
        assert!(processor_time_of_thread(&idle).unwrap() < long / 2);
        assert!(processor_time_of_process().unwrap() >= long);
        drop(stop);
        while !idle.is_finished() {}
        assert_eq!(processor_time_of_thread(&idle), None);
    }

    #[test]
    fn a_thread_that_ends_during_the_read_has_no_time() {
        let (stop, stopped) = channel::<()>();
        let thread = spawn(move || stopped.recv());
        assert_eq!(unless_finished(&thread, || Some(1)), Some(1));
        let time = unless_finished(&thread, || {
            drop(stop);
            while !thread.is_finished() {}
            Some(2)
        });
        assert_eq!(time, None);
    }
}
