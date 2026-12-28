//! The kernel queues of a disk while no driver uses it.

use std::io;
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::kernel_queues::KernelQueues;

/// The rings of a disk that are not in use by a driver. Each queue of the disk has one, or `None` if
/// the disk uses synchronous system calls.
#[derive(Debug)]
pub(crate) struct SpareQueues {
    /// The number of entries, with those in use.
    count: usize,
    /// The rings.
    spare: Mutex<Vec<Option<KernelQueues>>>,
}

impl SpareQueues {
    /// Stores the rings.
    pub(crate) fn new(queues: Vec<Option<KernelQueues>>) -> Self {
        Self {
            count: queues.len(),
            spare: Mutex::new(queues),
        }
    }

    /// Takes the rings of one queue.
    ///
    /// # Errors
    ///
    /// Fails if the previous driver has not returned them.
    pub(crate) fn take(&self) -> io::Result<Option<KernelQueues>> {
        let queues = self.spare().pop();
        queues.ok_or_else(|| io::Error::other("the previous driver still has requests in flight"))
    }

    /// Returns the rings of one queue. No request may be in flight.
    pub(crate) fn put_back(&self, queues: Option<KernelQueues>) {
        self.spare().push(queues);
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
    fn spare(&self) -> MutexGuard<'_, Vec<Option<KernelQueues>>> {
        self.spare.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
