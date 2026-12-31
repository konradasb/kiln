//! The continuation of the queues after the loss of a back end.
//!
//! After a loss, only the used ring in guest memory shows how far the back end has come. That is
//! enough if the back end returns chains in order, or if it had returned all of them. Otherwise a
//! new back end needs the record of the requests in flight, which outlives the old one. Without the
//! record, some requests would be lost or executed twice, so the device reports an error instead.

use kiln_memory::GuestMemory;
use kiln_virtio::{ActiveQueue, QueueError};

use super::SessionTask;

/// The reason why a new back end cannot continue the queues.
#[derive(Debug, thiserror::Error)]
pub(super) enum Discontinuity {
    /// The requests in flight are unknown.
    #[error(
        "requests were in flight, and the back end keeps no record of them \
         (`VHOST_USER_PROTOCOL_F_INFLIGHT_SHMFD`)"
    )]
    NoRecord,
    /// The driver has violated the protocol.
    #[error(transparent)]
    Queue(#[from] QueueError),
}

/// Moves each queue to the position after the last returned chain. `may_repeat` states that the
/// other chains can be taken again. Otherwise this fails unless there are none.
pub(super) fn continue_after_loss(
    queues: &mut [ActiveQueue],
    may_repeat: bool,
) -> Result<(), Discontinuity> {
    for active in queues {
        let returned = active.queue.returned_position()?;
        active.queue.continue_at(returned);
        if !may_repeat && active.queue.end()? != returned {
            return Err(Discontinuity::NoRecord);
        }
    }
    Ok(())
}

impl SessionTask {
    /// Completes the write log at the end of a loss.
    ///
    /// The lost back end may have ended between a write and its entry in the log. If it only did
    /// not respond in time, it may also have written after the loss, and without a log that began
    /// in the meantime. The log is therefore completed once the queues are used again or come to
    /// rest, and not at the time of the loss.
    pub(super) fn complete_write_log(&self) {
        let memory = self.queues.first().map(|queue| queue.queue.memory());
        let log = memory.and_then(GuestMemory::write_log);
        if let Some(log) = log.filter(|_| self.shared.memory_updates.newest().is_logged) {
            log.count_all_as_written();
        }
    }
}
