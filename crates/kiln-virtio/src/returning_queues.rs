//! The queues that a stopping device still has to return.

use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use crate::ActiveQueue;

/// The queues of a stopping device. Each task of the device returns its queues separately, once
/// none of its requests are in flight.
#[derive(Debug, Default)]
#[must_use = "the queues arrive later"]
pub struct ReturningQueues {
    /// The channels of the tasks that have not returned their queues.
    pending: Vec<Receiver<Vec<ActiveQueue>>>,
    /// The returned queues.
    returned: Vec<ActiveQueue>,
}

impl ReturningQueues {
    /// Returns the queues that arrive through these channels. A disconnected channel returns none.
    pub fn new(pending: Vec<Receiver<Vec<ActiveQueue>>>) -> Self {
        Self {
            pending,
            returned: Vec::new(),
        }
    }

    /// Waits up to `timeout` for all queues. Returns them, or `None` if some have not arrived.
    pub fn wait(&mut self, timeout: Duration) -> Option<Vec<ActiveQueue>> {
        let started = Instant::now();
        while let Some(channel) = self.pending.last() {
            let left = timeout.saturating_sub(started.elapsed());
            match channel.recv_timeout(left) {
                Ok(queues) => self.returned.extend(queues),
                Err(RecvTimeoutError::Timeout) => return None,
                Err(RecvTimeoutError::Disconnected) => {}
            }
            self.pending.pop();
        }
        Some(std::mem::take(&mut self.returned))
    }

    /// Returns the channels if no task has returned its queues yet.
    pub(crate) fn into_channels(self) -> Result<Vec<Receiver<Vec<ActiveQueue>>>, Self> {
        if self.returned.is_empty() {
            Ok(self.pending)
        } else {
            Err(self)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;

    use super::*;

    #[test]
    fn all_channels_must_answer_or_end() {
        assert!(ReturningQueues::default().wait(Duration::ZERO).is_some());
        let (first, first_queues) = channel();
        let (second, second_queues) = channel();
        let mut queues = ReturningQueues::new(vec![first_queues, second_queues]);
        assert!(queues.wait(Duration::ZERO).is_none());
        second.send(Vec::new()).unwrap();
        assert!(queues.wait(Duration::from_millis(1)).is_none());
        drop(first);
        assert!(queues.wait(Duration::ZERO).is_some());
    }
}
