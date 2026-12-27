//! The queue pairs of a device.
//!
//! A device with several queue pairs offers `VIRTIO_NET_F_MQ`. Its driver starts with the first
//! pair, and selects the number of pairs with a command in the control queue. The host must then
//! distribute the frames among exactly these pairs, because the driver adds no buffers to the
//! others.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};

use kiln_virtio::{ActiveQueue, QueueError};

use crate::link::Link;

/// `VIRTIO_NET_F_CTRL_VQ`: the device has a control queue.
pub(crate) const FEATURE_CONTROL_QUEUE: u64 = 1 << 17;

/// `VIRTIO_NET_F_MQ`: the device has several queue pairs.
pub(crate) const FEATURE_MULTIQUEUE: u64 = 1 << 22;

/// The command `VIRTIO_NET_CTRL_MQ_VQ_PAIRS_SET`: its class, and its number in the class.
const SELECT_PAIRS: [u8; 2] = [4, 0];

/// The response to a successful command.
const DONE: u8 = 0;

/// The response to a failed command.
const FAILED: u8 = 1;

/// The number of commands in one pass, after which other tasks get their turn.
const COMMANDS_AT_ONCE: usize = 16;

/// The role of a queue.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum QueueRole {
    /// Frames to the guest.
    Receive,
    /// Frames from the guest.
    Transmit,
    /// Commands of the driver.
    Control,
    /// None with the features that the driver accepted.
    Unused,
}

/// The assignment of roles to the queues, which depends on the accepted features.
#[derive(Clone, Copy, Debug)]
pub(crate) struct QueueRoles {
    /// The number of pairs that the driver can use. The control queue follows them.
    pair_count: usize,
}

impl QueueRoles {
    /// Returns the role of the queue with this index.
    pub(crate) fn role_of(self, index: usize) -> QueueRole {
        let control = self.pair_count.saturating_mul(2);
        match index {
            index if index == control => QueueRole::Control,
            index if index > control => QueueRole::Unused,
            index if index.is_multiple_of(2) => QueueRole::Receive,
            _ => QueueRole::Transmit,
        }
    }

    /// Returns the pair whose task serves the queue with this index. The task of the first pair
    /// also serves the control queue.
    pub(crate) fn pair_of(self, index: usize) -> usize {
        match self.role_of(index) {
            QueueRole::Receive | QueueRole::Transmit => index / 2,
            QueueRole::Control | QueueRole::Unused => 0,
        }
    }
}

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
            FEATURE_CONTROL_QUEUE | FEATURE_MULTIQUEUE
        } else {
            0
        }
    }

    /// Returns the roles of the queues for a driver that accepted these features.
    pub(crate) fn roles(&self, features: u64) -> QueueRoles {
        let has_several = features & FEATURE_MULTIQUEUE != 0;
        QueueRoles {
            pair_count: if has_several { self.count.into() } else { 1 },
        }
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

/// Executes the commands in the control queue.
#[derive(Debug)]
pub(crate) struct CommandQueue {
    /// The queue.
    active: ActiveQueue,
    /// The pairs that the driver selects.
    pairs: Arc<QueuePairs>,
}

impl CommandQueue {
    /// Returns the executor for this queue.
    pub(crate) fn new(active: ActiveQueue, pairs: Arc<QueuePairs>) -> Self {
        Self { active, pairs }
    }

    /// Executes a bounded number of commands. Returns whether the queue has more.
    ///
    /// # Errors
    ///
    /// Fails if the driver violates the protocol.
    pub(crate) fn serve(&mut self) -> Result<bool, QueueError> {
        let pairs = &self.pairs;
        self.active.serve(COMMANDS_AT_ONCE, |memory, chain| {
            let mut command = [0; 4];
            let mut readable = chain.readable();
            let response = if readable.size().as_usize() < command.len() {
                FAILED
            } else {
                readable.read_bytes(memory, &mut command)?;
                execute(command, pairs)
            };
            let mut writable = chain.writable();
            if writable.size().as_usize() == 0 {
                return Ok(0);
            }
            writable.write(memory, &[response])?;
            Ok(1)
        })
    }

    /// Returns the queue.
    pub(crate) fn into_queue(self) -> ActiveQueue {
        self.active
    }
}

/// Executes a command, and returns the response.
fn execute(command: [u8; 4], pairs: &QueuePairs) -> u8 {
    let [class, number, count @ ..] = command;
    if [class, number] != SELECT_PAIRS {
        return FAILED;
    }
    match pairs.select(u16::from_le_bytes(count)) {
        Ok(()) => DONE,
        Err(error) => {
            log::warn!("cannot select the queue pairs of a network: {error}");
            FAILED
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the roles of the first queues.
    fn roles_of(pair_count: usize) -> Vec<(QueueRole, usize)> {
        let roles = QueueRoles { pair_count };
        let queues = 0..6;
        queues
            .map(|index| (roles.role_of(index), roles.pair_of(index)))
            .collect()
    }

    #[test]
    fn the_control_queue_follows_the_pairs() {
        use QueueRole::{Control, Receive, Transmit, Unused};
        let one = [
            (Receive, 0),
            (Transmit, 0),
            (Control, 0),
            (Unused, 0),
            (Unused, 0),
            (Unused, 0),
        ];
        assert_eq!(roles_of(1), one);
        let two = [
            (Receive, 0),
            (Transmit, 0),
            (Receive, 1),
            (Transmit, 1),
            (Control, 0),
            (Unused, 0),
        ];
        assert_eq!(roles_of(2), two);
    }
}
