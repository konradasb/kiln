//! Blocks that cannot change for some time.
//!
//! The destination of a migration allocates the plugged blocks before the guest is paused, so they
//! must stay the same until the end. The device answers all changes with `VIRTIO_MEM_RESP_BUSY`
//! meanwhile. A driver must accept this answer at any time, and Linux repeats the request later.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::blocks::Blocks;
use crate::driver::Driver;

/// Keeps all blocks of a device as they are, until drop.
///
/// The drop interrupts the guest, so it must be on a thread that may do so.
#[derive(Debug)]
pub struct HeldBlocks {
    /// The blocks.
    blocks: Arc<Blocks>,
    /// The driver, whose request may have been refused.
    driver: Arc<Driver>,
}

impl HeldBlocks {
    /// Holds these blocks. Waits for a change in progress.
    pub(crate) fn new(blocks: Arc<Blocks>, driver: Arc<Driver>) -> Self {
        let mut holds = blocks.holds().lock();
        holds.count = holds.count.saturating_add(1);
        drop(holds);
        Self { blocks, driver }
    }

    /// Notifies the driver already now that it can repeat a refused request. The guest and the
    /// device must be paused. The saved state of the device then contains the notification, and
    /// the driver receives it as soon as the guest runs, here or on the destination.
    pub fn announce_end(&self) {
        let must_repeat = self.blocks.holds().lock().take_refusal();
        if must_repeat {
            self.driver.notify();
        }
    }
}

impl Drop for HeldBlocks {
    fn drop(&mut self) {
        let mut holds = self.blocks.holds().lock();
        holds.count = holds.count.saturating_sub(1);
        let must_repeat = holds.count == 0 && holds.take_refusal();
        drop(holds);
        if must_repeat {
            // Otherwise, Linux repeats its request only after 50 s to 5 minutes.
            self.driver.notify();
        }
    }
}

/// The current [`HeldBlocks`] of a device.
#[derive(Debug, Default)]
pub(crate) struct Holds(Mutex<HoldCount>);

/// The number of the current [`HeldBlocks`].
#[derive(Debug, Default)]
pub(crate) struct HoldCount {
    /// The number.
    count: usize,
    /// Whether a request of the driver was refused, and the driver was not notified since then.
    has_refused: bool,
}

impl Holds {
    /// Locks the number. Every change of the blocks happens under this lock.
    pub(crate) fn lock(&self) -> MutexGuard<'_, HoldCount> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl HoldCount {
    /// Returns whether the blocks must stay as they are.
    pub(crate) fn are_held(&self) -> bool {
        self.count > 0
    }

    /// Records that a request of the driver was refused.
    pub(crate) fn note_refusal(&mut self) {
        self.has_refused = true;
    }

    /// Returns whether the driver must be notified, once for all refused requests.
    fn take_refusal(&mut self) -> bool {
        std::mem::take(&mut self.has_refused)
    }
}
