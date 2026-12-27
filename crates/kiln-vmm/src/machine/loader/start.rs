//! The resources that only the start of a guest needs: long time slices, and the memory of the
//! program code.

use std::time::{Duration, Instant};

use kiln_thread::{ChosenThreads, LongTimeSlices, request_normal_time_slices};

/// The duration of a start on a busy host. The resources of the start are released afterwards.
const START: Duration = Duration::from_secs(2);

/// The resources of a start.
pub(in crate::machine) struct Start {
    /// The long time slices of the threads, if there are any.
    time_slices: Option<LongTimeSlices>,
    /// The time at which the guest has probably booted.
    pub(super) end: Instant,
}

impl Start {
    /// Begins a start. All threads that this thread creates have long time slices until the end of
    /// the start. This fails without `/proc`, for example in a jail, where normal time slices could
    /// not be restored.
    pub(in crate::machine) fn begin() -> Self {
        let time_slices = LongTimeSlices::begin()
            .inspect_err(|error| log::debug!("threads have normal time slices: {error}"));
        Self::new(time_slices.ok())
    }

    /// Begins a start in which only the prepared threads have long time slices. A client waits for
    /// the current thread in this case, and a waking thread can preempt one with a longer time
    /// slice.
    pub(super) fn with_prepared_threads(threads: ChosenThreads) -> Self {
        Self::new(Some(threads.into()))
    }

    /// Returns a start that begins now.
    fn new(time_slices: Option<LongTimeSlices>) -> Self {
        Self {
            time_slices,
            end: Instant::now() + START,
        }
    }

    /// Restores the normal time slice of the loader thread, which has loaded the boot files. The
    /// current thread must be the loader thread.
    ///
    /// Linux determines when a time slice ends as soon as the thread wakes up. If the loader ended
    /// its long time slice only at a request, other threads would still wait for up to 12 ms.
    pub(super) fn end_long_time_slice_of_loader(&self) {
        if self.time_slices.is_some()
            && let Err(error) = request_normal_time_slices()
        {
            log::warn!("cannot restore the normal time slice of the loader thread: {error}");
        }
    }

    /// Restores the normal time slices before the end of the start. A thread with a long time slice
    /// can delay the I/O threads of a running guest by the length of the slice.
    pub(super) fn end_long_time_slices(&mut self) {
        if let Some(time_slices) = self.time_slices.take()
            && let Err(error) = time_slices.end()
        {
            log::warn!("cannot restore the normal time slices of all threads: {error}");
        }
    }

    /// Releases the resources of the start.
    pub(super) fn end(mut self) {
        self.end_long_time_slices();
        if let Err(error) = kiln_program_memory::unmap_unused() {
            log::debug!("cannot release the memory of the program code: {error}");
        }
    }
}
