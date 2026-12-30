//! The kernel queues of a disk while no driver uses it.

use std::io;
use std::os::fd::AsFd;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use rustix::event::{PollFd, PollFlags, Timespec, poll};

use crate::system::rings::KernelQueues;

/// The interval between two looks at a ring. Its descriptor normally ends the wait earlier.
const INTERVAL: Timespec = Timespec {
    tv_sec: 0,
    tv_nsec: 50_000_000,
};

/// The rings of a disk that are not in use by a driver.
#[derive(Debug)]
pub(crate) struct SpareQueues {
    /// The number of entries, with those in use.
    count: usize,
    /// The rings.
    spare: Mutex<Vec<SpareRing>>,
}

/// The rings of one queue of a disk while no driver uses them.
#[derive(Debug)]
pub(crate) struct SpareRing {
    /// The rings, or `None` if the disk uses synchronous system calls.
    pub(crate) queues: Option<KernelQueues>,
    /// The user data of a sync that the previous session has left in flight. At most one ring of a
    /// disk has one, because no commit of the overlay begins before the end of this sync.
    pub(crate) earlier_sync: Option<usize>,
}

impl SpareRing {
    /// Waits for the sync of the previous session, and returns its result. Returns nothing if there
    /// is none, or if it is still in flight at the deadline.
    fn finish_earlier_sync(&mut self, deadline: Instant) -> Option<io::Result<()>> {
        let user_data = self.earlier_sync?;
        let queues = self.queues.as_mut()?;
        loop {
            while let Some(completion) = queues.next_completion() {
                if usize::try_from(completion.user_data) == Ok(user_data) {
                    self.earlier_sync = None;
                    return Some(completion.outcome().map(drop));
                }
            }
            if Instant::now() >= deadline {
                return None;
            }
            // A failure only makes the next look earlier.
            let _ = poll(
                &mut [PollFd::from_borrowed_fd(queues.as_fd(), PollFlags::IN)],
                Some(&INTERVAL),
            );
        }
    }
}

impl SpareQueues {
    /// Stores the rings.
    pub(crate) fn new(queues: Vec<Option<KernelQueues>>) -> Self {
        let rings = queues.into_iter().map(|queues| SpareRing {
            queues,
            earlier_sync: None,
        });
        Self {
            count: rings.len(),
            spare: Mutex::new(rings.collect()),
        }
    }

    /// Takes the rings of one queue. The first caller receives those with a sync of the previous
    /// session, because a driver may use fewer queues than the previous one.
    ///
    /// # Errors
    ///
    /// Fails if the previous driver has not returned them.
    pub(crate) fn take(&self) -> io::Result<SpareRing> {
        let mut spare = self.spare();
        let with_sync = spare.iter().position(|ring| ring.earlier_sync.is_some());
        let ring = match with_sync {
            Some(index) => Some(spare.swap_remove(index)),
            None => spare.pop(),
        };
        ring.ok_or_else(|| io::Error::other("the previous driver still has requests in flight"))
    }

    /// Returns the rings of one queue. No request may be in flight, except an `earlier_sync`.
    pub(crate) fn put_back(&self, ring: SpareRing) {
        self.spare().push(ring);
    }

    /// Waits for the sync that the previous session has left in flight, and returns its result.
    /// Returns nothing if there is none, or if it is still in flight at the deadline.
    pub(crate) fn finish_earlier_sync(&self, deadline: Instant) -> Option<io::Result<()>> {
        let mut spare = self.spare();
        let mut rings = spare.iter_mut();
        rings.find_map(|ring| ring.finish_earlier_sync(deadline))
    }

    /// Returns the number of queues, with those in use.
    pub(crate) fn count(&self) -> usize {
        self.count
    }

    /// Returns whether no driver uses any of the rings.
    pub(crate) fn are_complete(&self) -> bool {
        self.spare().len() == self.count
    }

    /// Returns the rings that are not in use.
    fn spare(&self) -> MutexGuard<'_, Vec<SpareRing>> {
        self.spare.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
