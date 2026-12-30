//! Events of macOS.
//!
//! Each event is a kernel queue with one user event. The queue is readable while the user event is
//! triggered, so another queue can watch its file descriptor. A take removes the trigger, and the
//! next signal makes the queue readable again.
#![expect(unsafe_code, reason = "`rustix` has no immediate `kevent` call")]

use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::ptr;

use libc::{
    EV_ADD, EV_CLEAR, EVFILT_USER, F_SETFD, FD_CLOEXEC, KEVENT_FLAG_IMMEDIATE, NOTE_TRIGGER,
    kevent64_s,
};

/// The number of the user event in its queue.
const USER_EVENT: u64 = 0;

/// Creates an event.
pub(crate) fn create() -> io::Result<OwnedFd> {
    // SAFETY: the call takes no arguments.
    let queue = unsafe { libc::kqueue() };
    if queue < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call returned a new file descriptor, which nothing else owns.
    let queue = unsafe { OwnedFd::from_raw_fd(queue) };
    // SAFETY: the file descriptor is open, and the call takes no pointers.
    if unsafe { libc::fcntl(queue.as_raw_fd(), F_SETFD, FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    change(&queue, EV_ADD | EV_CLEAR, 0)?;
    Ok(queue)
}

/// Signals an event.
pub(crate) fn signal(event: BorrowedFd<'_>) -> io::Result<()> {
    change(&event, 0, NOTE_TRIGGER)
}

/// Resets an event, and returns whether it was signalled.
pub(crate) fn take(event: BorrowedFd<'_>) -> io::Result<bool> {
    let mut found = user_event(0, 0);
    // A timeout of zero is not sufficient: the kernel then takes a slower path, which costs at
    // least 12 µs instead of 0.1 µs if nothing is signalled.
    // SAFETY: the kernel writes at most one element to the list. The other pointers are null, which
    // the call permits.
    let count = unsafe {
        libc::kevent64(
            event.as_raw_fd(),
            ptr::null(),
            0,
            &raw mut found,
            1,
            KEVENT_FLAG_IMMEDIATE,
            ptr::null(),
        )
    };
    match count {
        0 => Ok(false),
        1.. => Ok(true),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Applies a change to the user event of a queue.
fn change(queue: &impl AsRawFd, flags: u16, triggers: u32) -> io::Result<()> {
    let change = user_event(flags, triggers);
    // SAFETY: the kernel reads one element of the list. The other pointers are null, which the call
    // permits.
    let result = unsafe {
        libc::kevent64(
            queue.as_raw_fd(),
            &raw const change,
            1,
            ptr::null_mut(),
            0,
            0,
            ptr::null(),
        )
    };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Returns the description of the user event.
fn user_event(flags: u16, triggers: u32) -> kevent64_s {
    kevent64_s {
        ident: USER_EVENT,
        filter: EVFILT_USER,
        flags,
        fflags: triggers,
        data: 0,
        udata: 0,
        ext: [0; 2],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Watches a queue in another one, as an event loop does.
    fn watch(outer: &OwnedFd, inner: &OwnedFd) {
        let mut source = user_event(EV_ADD | EV_CLEAR, 0);
        source.ident = u64::try_from(inner.as_raw_fd()).unwrap();
        source.filter = libc::EVFILT_READ;
        // SAFETY: the kernel reads one element of the list.
        let result = unsafe {
            libc::kevent64(
                outer.as_raw_fd(),
                &raw const source,
                1,
                ptr::null_mut(),
                0,
                0,
                ptr::null(),
            )
        };
        assert_eq!(result, 0);
    }

    #[test]
    fn each_signal_after_a_take_wakes_an_event_loop() {
        use std::os::fd::AsFd;

        let outer = create().unwrap();
        let inner = create().unwrap();
        watch(&outer, &inner);
        assert!(!take(outer.as_fd()).unwrap());
        for _ in 0..3 {
            signal(inner.as_fd()).unwrap();
            assert!(take(outer.as_fd()).unwrap());
            assert!(!take(outer.as_fd()).unwrap());
            assert!(take(inner.as_fd()).unwrap());
        }
    }
}
