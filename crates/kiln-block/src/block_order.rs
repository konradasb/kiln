//! The order of writes to the same block of a disk with direct I/O.
//!
//! If the blocks of the storage are larger than a sector, a write of a part of a block also writes
//! the rest of it. No other write may change this rest at the same time, whichever queue it comes
//! from: see [`BlockClaims`].

use std::ops::Range;
use std::sync::Arc;

use kiln_direct_io::{BlockClaim, BlockClaims};
use kiln_overlay::SECTOR_SIZE;
use vmm_sys_util::eventfd::EventFd;

use crate::Disk;

/// The claims of the blocks of a disk, as one of its queues uses them.
#[derive(Debug)]
pub(crate) struct QueueClaims {
    /// The state that all queues share.
    shared: Arc<SharedClaims>,
    /// The position of the queue.
    index: usize,
}

/// The state that all queues of a disk share.
#[derive(Debug)]
struct SharedClaims {
    /// The claims for the file that the guest writes to.
    claims: BlockClaims,
    /// Wakes the task of each queue when it can repeat a claim. A single queue needs no event.
    wakeups: Vec<Arc<EventFd>>,
}

impl QueueClaims {
    /// Returns the claims for each of `count` queues, or none if each sector is a block of its own.
    /// `wakeups` contains an event for each queue, or none for a single one.
    pub(crate) fn for_queues(disk: &Disk, count: usize, wakeups: &[Arc<EventFd>]) -> Vec<Self> {
        let alignment = disk
            .alignment()
            .filter(|alignment| u64::from(alignment.block_size()) > SECTOR_SIZE);
        let Some(alignment) = alignment else {
            return Vec::new();
        };
        let shared = Arc::new(SharedClaims {
            claims: BlockClaims::new(alignment),
            wakeups: wakeups.to_vec(),
        });
        let queues = (0..count).map(|index| Self {
            shared: Arc::clone(&shared),
            index,
        });
        queues.collect()
    }

    /// Returns the event that another task signals when this queue can repeat a claim, if there are
    /// other tasks.
    pub(crate) fn wakeup(&self) -> Option<Arc<EventFd>> {
        self.shared.wakeups.get(self.index).cloned()
    }

    /// Claims the blocks that contain these bytes of the file. Returns nothing if another write
    /// uses one of them. The end of that write wakes the task of this queue, unless the write is
    /// from the same queue.
    pub(crate) fn claim(&self, bytes: Range<u64>) -> Option<BlockClaim> {
        self.shared.claims.claim(bytes, self.index)
    }

    /// Ends a claim, and wakes the queues that wait.
    pub(crate) fn release(&self, claim: BlockClaim) {
        let waiting = self.shared.claims.release(claim).into_iter();
        for index in waiting.filter(|index| *index != self.index) {
            if let Some(wakeup) = self.shared.wakeups.get(index) {
                // This fails only after 2^64 - 1 signals.
                let _ = wakeup.write(1);
            }
        }
    }
}
