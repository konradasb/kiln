//! The start of a pause without the wait for its end.
//!
//! A vCPU that waits for missing memory can delay a pause until its memory server responds. The
//! control thread can begin the pause, serve its clients in the meantime, and complete the pause
//! with [`RunningVcpus::pause`].

use std::time::{Duration, Instant};

use super::RunningVcpus;
use super::thread::VcpuThread;

/// The time for which the caller waits at the start of a pause. Most memory arrives sooner.
pub(super) const PATIENCE: Duration = Duration::from_millis(10);

/// The progress of a pause that was begun.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PauseProgress {
    /// The rest of the pause does not wait for missing memory.
    Complete,
    /// A vCPU has not stopped yet.
    Waiting,
}

impl RunningVcpus {
    /// Interrupts all vCPUs, and returns whether they have stopped. The first call waits for up to
    /// 10 ms, and later calls only check the progress.
    ///
    /// The vCPUs that have stopped do not continue by themselves, so the caller must complete the
    /// pause. An error of a thread is returned by the completion.
    pub fn begin_pause(&mut self) -> PauseProgress {
        let begun = *self.pause_begun.get_or_insert_with(Instant::now);
        let threads = self.threads.iter_mut();
        if threads
            .map(VcpuThread::request_pause)
            .any(|asked| asked.is_err())
        {
            return PauseProgress::Complete;
        }
        self.pause_progress(begun + PATIENCE)
    }

    /// Waits for all requested pauses until this time, and returns whether they are complete.
    pub(super) fn pause_progress(&mut self, end: Instant) -> PauseProgress {
        let mut threads = self.threads.iter_mut();
        if threads.any(|thread| thread.is_pausing_after(end)) {
            PauseProgress::Waiting
        } else {
            PauseProgress::Complete
        }
    }

    /// Returns the time since the start of the pause, unless none was begun.
    pub(crate) fn time_since_begun_pause(&self) -> Option<Duration> {
        self.pause_begun.as_ref().map(Instant::elapsed)
    }
}
