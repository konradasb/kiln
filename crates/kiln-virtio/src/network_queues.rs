//! The queues of a network card with several queue pairs.
//!
//! Such a device offers [`CONTROL_QUEUE`] and [`MULTIQUEUE`]. Its driver starts with the first
//! pair, and selects the number of pairs with a command in the control queue. The driver adds no
//! buffers to the other pairs, so the device must not deliver frames to them.

use crate::{ActiveQueue, QueueError};

/// `VIRTIO_NET_F_CTRL_VQ`: the device has a control queue.
pub const CONTROL_QUEUE: u64 = 1 << 17;

/// `VIRTIO_NET_F_MQ`: the device has several queue pairs.
pub const MULTIQUEUE: u64 = 1 << 22;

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
pub enum QueueRole {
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
pub struct QueueRoles {
    /// The number of pairs that the driver can use. The control queue follows them.
    pair_count: usize,
}

impl QueueRoles {
    /// Returns the roles for a driver that accepted these features of a device with `pair_count`
    /// pairs.
    #[must_use]
    pub fn new(pair_count: u16, features: u64) -> Self {
        let has_several = features & MULTIQUEUE != 0;
        Self {
            pair_count: if has_several { pair_count.into() } else { 1 },
        }
    }

    /// Returns the role of the queue with this index.
    #[must_use]
    pub fn role_of(self, index: usize) -> QueueRole {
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
    #[must_use]
    pub fn pair_of(self, index: usize) -> usize {
        match self.role_of(index) {
            QueueRole::Receive | QueueRole::Transmit => index / 2,
            QueueRole::Control | QueueRole::Unused => 0,
        }
    }
}

/// The control queue, and the execution of its commands.
#[derive(Debug)]
pub struct CommandQueue(ActiveQueue);

impl CommandQueue {
    /// Returns the executor for the commands in this queue.
    #[must_use]
    pub fn new(active: ActiveQueue) -> Self {
        Self(active)
    }

    /// Executes a bounded number of commands. `select` changes the number of pairs that the driver
    /// uses, and returns whether the device has as many. Returns whether the queue has more
    /// commands.
    ///
    /// # Errors
    ///
    /// Fails if the driver violates the protocol.
    pub fn serve(&mut self, mut select: impl FnMut(u16) -> bool) -> Result<bool, QueueError> {
        self.0.serve(COMMANDS_AT_ONCE, |memory, chain| {
            let mut command = [0; 4];
            let mut readable = chain.readable();
            let is_done = if readable.size().as_usize() < command.len() {
                false
            } else {
                readable.read_bytes(memory, &mut command)?;
                let [class, number, count @ ..] = command;
                [class, number] == SELECT_PAIRS && select(u16::from_le_bytes(count))
            };
            let mut writable = chain.writable();
            if writable.size().as_usize() == 0 {
                return Ok(0);
            }
            writable.write(memory, &[if is_done { DONE } else { FAILED }])?;
            Ok(1)
        })
    }

    /// Returns the queue.
    #[must_use]
    pub fn into_queue(self) -> ActiveQueue {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the roles of the first queues.
    fn roles_of(pair_count: u16, features: u64) -> Vec<(QueueRole, usize)> {
        let roles = QueueRoles::new(pair_count, features);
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
        assert_eq!(roles_of(1, CONTROL_QUEUE | MULTIQUEUE), one);
        assert_eq!(roles_of(2, CONTROL_QUEUE), one);
        let two = [
            (Receive, 0),
            (Transmit, 0),
            (Receive, 1),
            (Transmit, 1),
            (Control, 0),
            (Unused, 0),
        ];
        assert_eq!(roles_of(2, CONTROL_QUEUE | MULTIQUEUE), two);
    }
}
