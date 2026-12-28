//! The queue pairs of a device.
//!
//! A device with several queue pairs offers `VIRTIO_NET_F_MQ`, and its driver selects the number of
//! pairs. The host must then distribute the frames among exactly these pairs, because the driver
//! adds no buffers to the others.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};

use kiln_virtio::network_queues::{CONTROL_QUEUE, MULTIQUEUE, QueueRoles};

use crate::link::Link;

/// The queue pairs of a device, and the number that the driver has selected.
#[derive(Debug)]
pub(crate) struct QueuePairs {
    /// The host side, which distributes the frames.
    link: Arc<Link>,
    /// The number of pairs.
    count: u16,
    /// The number of pairs that the driver uses.
    selected: AtomicU16,
}

impl QueuePairs {
    /// Returns as many pairs as the link has queues, of which the driver uses the first.
    pub(crate) fn new(link: Arc<Link>) -> Self {
        Self {
            count: u16::try_from(link.queue_count()).unwrap_or(u16::MAX),
            link,
            selected: AtomicU16::new(1),
        }
    }

    /// Returns the number of pairs.
    pub(crate) fn count(&self) -> u16 {
        self.count
    }

    /// Returns the number of queues, with the control queue.
    pub(crate) fn queue_count(&self) -> usize {
        let of_pairs = usize::from(self.count).saturating_mul(2);
        if self.count > 1 {
            of_pairs.saturating_add(1)
        } else {
            of_pairs
        }
    }

    /// Returns the features for the pairs. A device with one pair offers none, and is identical to
    /// that of earlier releases.
    pub(crate) fn features(&self) -> u64 {
        if self.count > 1 {
            CONTROL_QUEUE | MULTIQUEUE
        } else {
            0
        }
    }

    /// Returns the roles of the queues for a driver that accepted these features.
    pub(crate) fn roles(&self, features: u64) -> QueueRoles {
        QueueRoles::new(self.count, features)
    }

    /// Returns the number of pairs that the driver uses.
    pub(crate) fn selected(&self) -> u16 {
        self.selected.load(Ordering::Relaxed)
    }

    /// Returns whether the driver uses the pair with this index.
    pub(crate) fn is_selected(&self, pair: usize) -> bool {
        pair < self.selected().into()
    }

    /// Selects the number of pairs that the driver uses.
    ///
    /// # Errors
    ///
    /// Fails if the device has fewer pairs, or if the host refuses the change.
    pub(crate) fn select(&self, count: u16) -> io::Result<()> {
        self.link.activate_queues(count.into())?;
        self.selected.store(count, Ordering::Relaxed);
        Ok(())
    }
}
