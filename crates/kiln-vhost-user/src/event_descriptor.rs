//! The file descriptor of an event, for a message to a back end.
#![expect(
    unsafe_code,
    reason = "`EventFd` provides its descriptor only as a number"
)]

use std::os::fd::{AsRawFd, BorrowedFd};

use vmm_sys_util::eventfd::EventFd;

/// Returns the file descriptor of an event.
pub(crate) fn descriptor_of(event: &EventFd) -> BorrowedFd<'_> {
    // SAFETY: the event owns the descriptor, which stays open for the lifetime of the borrow.
    unsafe { BorrowedFd::borrow_raw(event.as_raw_fd()) }
}
