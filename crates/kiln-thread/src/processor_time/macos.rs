//! The CPU time of another thread, from its Mach port.

use std::mem::{MaybeUninit, size_of};
use std::os::unix::thread::JoinHandleExt;
use std::thread::JoinHandle;
use std::time::Duration;

use libc::{
    KERN_SUCCESS, THREAD_BASIC_INFO, integer_t, mach_msg_type_number_t, pthread_mach_thread_np,
    thread_basic_info, thread_info, time_value_t,
};

/// Returns the CPU time of a thread.
pub(super) fn time_of_thread<T>(thread: &JoinHandle<T>) -> Option<Duration> {
    let mut times = MaybeUninit::<thread_basic_info>::uninit();
    let words = size_of::<thread_basic_info>() / size_of::<integer_t>();
    let mut count = mach_msg_type_number_t::try_from(words).ok()?;
    // SAFETY: the C library knows a thread until its handle is joined or dropped, even if the
    // thread has ended by now. `times` has room for `count` numbers.
    let result = unsafe {
        let port = pthread_mach_thread_np(thread.as_pthread_t());
        let kind = u32::try_from(THREAD_BASIC_INFO).ok()?;
        thread_info(port, kind, times.as_mut_ptr().cast(), &raw mut count)
    };
    if result != KERN_SUCCESS {
        return None;
    }
    // SAFETY: the call has succeeded, so it wrote all fields.
    let times = unsafe { times.assume_init() };
    duration_of(times.user_time)?.checked_add(duration_of(times.system_time)?)
}

/// Returns a time of the kernel, which is never negative.
fn duration_of(time: time_value_t) -> Option<Duration> {
    let seconds = Duration::from_secs(time.seconds.try_into().ok()?);
    seconds.checked_add(Duration::from_micros(time.microseconds.try_into().ok()?))
}
