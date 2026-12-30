//! A view of an event as the type that `kvm-ioctls` takes.

use std::marker::PhantomData;
use std::mem::ManuallyDrop;
use std::ops::Deref;
use std::os::fd::{AsRawFd, FromRawFd};

use kiln_event::Event;
use vmm_sys_util::eventfd::EventFd;

/// An event of Kiln as an `EventFd`, without a second file descriptor.
pub(crate) struct BorrowedEvent<'event> {
    /// The file descriptor, which belongs to the event and is therefore never closed here.
    descriptor: ManuallyDrop<EventFd>,
    /// The borrow of the event.
    event: PhantomData<&'event Event>,
}

impl<'event> From<&'event Event> for BorrowedEvent<'event> {
    #[expect(
        unsafe_code,
        reason = "`kvm-ioctls` takes no other type than `EventFd`"
    )]
    fn from(event: &'event Event) -> Self {
        // SAFETY: on Linux, an event is an open `eventfd`. The event stays borrowed for as long as
        // this value exists, and `ManuallyDrop` leaves the descriptor to its owner.
        let descriptor = unsafe { EventFd::from_raw_fd(event.as_raw_fd()) };
        Self {
            descriptor: ManuallyDrop::new(descriptor),
            event: PhantomData,
        }
    }
}

impl Deref for BorrowedEvent<'_> {
    type Target = EventFd;

    fn deref(&self) -> &EventFd {
        &self.descriptor
    }
}
