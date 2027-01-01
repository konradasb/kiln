//! The flushes and durable writes of a queue.
//!
//! They wait for a commit of the overlay, or for a sync of a disk without one: see
//! [`joint_flushes`](crate::joint_flushes).

use std::time::Instant;
use std::{io, mem};

use kiln_image::FlushState;
use kiln_virtio::QueueError;

use super::served_queue::{ServedQueue, Work};
use crate::disk::Disk;
use crate::request::{Request, Status};
use crate::system_calls::is_temporary;

impl ServedQueue {
    /// Returns the number of failed syncs, if they affect only flushes that the driver has already
    /// submitted to the queue. Durable writes in flight can have lost their data too.
    pub(super) fn passable_failures(&self, is_write_through: bool) -> Option<u64> {
        let failures = self.flushes.failures()?;
        (!is_write_through || self.ring.is_idle()).then_some(failures)
    }

    /// Records that the queue is empty, so these failures no longer affect its flushes. `failures`
    /// is the result of [`Self::passable_failures`] before the task took requests from the queue,
    /// and `has_taken` is whether it took any.
    pub(super) fn end_failures(
        &self,
        failures: Option<u64>,
        has_taken: bool,
        is_write_through: bool,
    ) {
        // The durable writes among the taken requests may still be in flight.
        if let Some(failures) = failures
            && !(has_taken && is_write_through)
        {
            self.flushes.pass_failures(failures);
        }
    }

    /// Completes a request as soon as all earlier writes are durable.
    pub(super) fn wait_until_durable(&mut self, request: Request) -> Result<(), QueueError> {
        let (answerable, status) = match &mut self.overlaid {
            Some(overlaid) => (overlaid.wait(request), Status::Done),
            None => (self.flushes.wait(request), Status::Failed),
        };
        answerable.map_or(Ok(()), |request| self.answer(request.into_answer(status)))
    }

    /// Completes the flushes whose sync has ended, and submits the next sync if requests wait for
    /// it.
    pub(super) fn proceed_with_flushes(&mut self, disk: &Disk) -> Result<(), QueueError> {
        if mem::take(&mut self.has_unconfirmed_flush) {
            self.end_flush(Ok(0), disk)?;
        }
        while let Some((requests, status)) = self.flushes.take_ended() {
            self.answer_all(requests, status)?;
        }
        if self.flushes.begin_sync() {
            self.submit_flush(disk)?;
        }
        Ok(())
    }

    /// Submits the sync of the waiting flushes to the kernel.
    fn submit_flush(&mut self, disk: &Disk) -> Result<(), QueueError> {
        match self.ring.push(Work::Flush)? {
            Ok(()) => Ok(()),
            // The ring has a slot for each of the flushes.
            Err(_) => self.end_failed_flush(disk),
        }
    }

    /// Records the result of a sync for flushes.
    pub(super) fn end_flush(
        &mut self,
        result: io::Result<u32>,
        disk: &Disk,
    ) -> Result<(), QueueError> {
        let wakeup = self.flushes.wakeup();
        match result.and_then(|_| disk.check_flush(wakeup.as_ref())) {
            Ok(FlushState::Durable) => {
                self.flushes.end_sync();
                Ok(())
            }
            Ok(FlushState::Unconfirmed) if wakeup.is_some() => {
                self.has_unconfirmed_flush = true;
                Ok(())
            }
            // Nothing would tell the queue when to check again.
            Ok(FlushState::Unconfirmed) => self.submit_flush(disk),
            Err(error) if is_temporary(&error) => self.submit_flush(disk),
            Err(error) => {
                log::warn!("a flush of disk {} failed: {error}", disk.id());
                self.end_failed_flush(disk)
            }
        }
    }

    /// Reports the failure of a sync for all flushes that the driver may have submitted before it
    /// learns of the failure.
    fn end_failed_flush(&mut self, disk: &Disk) -> Result<(), QueueError> {
        disk.note_failed_flush();
        let requests = self.flushes.take_failed();
        let answered = self.answer_all(requests, Status::Failed);
        let reported = answered.and_then(|()| self.publish(false, Instant::now()));
        if reported.is_err() {
            disk.note_unanswered_failure();
        }
        self.flushes.end_failed_sync();
        reported.map(drop)
    }

    /// Records the result of a sync for flushes whose queue no longer answers requests.
    pub(super) fn end_unanswered_flush(&mut self, result: io::Result<u32>, disk: &Disk) {
        match result.and_then(|_| disk.check_flush(None)) {
            Ok(FlushState::Durable) => self.flushes.end_sync(),
            // Another queue repeats the sync when this one gives up.
            Ok(FlushState::Unconfirmed) => {}
            Err(error) if is_temporary(&error) => {}
            Err(_) => {
                disk.note_unanswered_failure();
                self.flushes.end_failed_sync();
            }
        }
    }
}
