//! The queue pairs of a network card, and the number that the driver has selected.
//!
//! The back end serves the pairs. It does not know the control queue, so the front end executes the
//! commands in it, and enables the selected pairs in the back end.

use std::sync::atomic::{AtomicU16, Ordering};

use kiln_virtio::network_queues::{CONTROL_QUEUE, MULTIQUEUE};

/// The queue pairs of a network card.
#[derive(Debug)]
pub(crate) struct QueuePairs {
    /// The number of pairs.
    count: u16,
    /// The number of pairs that the driver uses.
    selected: AtomicU16,
}

impl QueuePairs {
    /// Returns the pairs of a card with this number of queues, of which the driver uses the first.
    pub(crate) fn new(queue_count: u16) -> Self {
        Self {
            count: queue_count / 2,
            selected: AtomicU16::new(1),
        }
    }

    /// Returns the number of pairs.
    pub(crate) fn count(&self) -> u16 {
        self.count
    }

    /// Returns the features that the front end implements for the pairs. A card with one pair has
    /// no control queue.
    pub(crate) fn features(&self) -> u64 {
        if self.count > 1 {
            CONTROL_QUEUE | MULTIQUEUE
        } else {
            0
        }
    }

    /// Returns the number of pairs that the driver uses.
    pub(crate) fn selected(&self) -> u16 {
        self.selected.load(Ordering::Relaxed)
    }

    /// Returns whether the driver uses the queue with this index.
    pub(crate) fn is_selected(&self, queue: usize) -> bool {
        queue / 2 < self.selected().into()
    }

    /// Selects the number of pairs that the driver uses. Returns `false` if the card does not have
    /// as many.
    pub(crate) fn select(&self, count: u16) -> bool {
        let is_valid = (1..=self.count).contains(&count);
        if is_valid {
            self.selected.store(count, Ordering::Relaxed);
        }
        is_valid
    }
}
