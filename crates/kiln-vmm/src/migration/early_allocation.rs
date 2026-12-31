//! The allocation of the guest memory during a transfer.
//!
//! The source omits pages of zeros, so the memory that the guest has never used is not allocated
//! when all contents have arrived. With `memory.prefault`, the destination must allocate this
//! memory before the guest runs. The guest is paused by then, so the allocation starts together
//! with the transfer. It uses one thread, because the transfer needs the other processors. At the
//! end of the transfer, it stops, and [`MemoryLayout::prefault`] allocates the rest with several.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{Builder, JoinHandle};

use kiln_memory::GuestMemory;

use crate::machine::MemoryLayout;

/// An allocation in progress. It only makes the later [`MemoryLayout::prefault`] faster, which also
/// reports errors. A drop ends the allocation after the current share of the memory.
#[derive(Debug)]
pub(super) struct EarlyAllocation {
    /// Whether the memory is still needed.
    is_wanted: Arc<AtomicBool>,
    /// The thread, until it is joined.
    thread: Option<JoinHandle<()>>,
}

impl EarlyAllocation {
    /// Starts the allocation if the spec requests it.
    pub(super) fn begin(layout: &MemoryLayout, memory: &GuestMemory) -> Option<Self> {
        layout.is_prefaulted().then(|| {
            let memory = memory.clone();
            Self::run(move |is_wanted| {
                if let Err(error) = memory.allocate_while(&|| is_wanted.load(Ordering::Relaxed)) {
                    log::debug!("cannot allocate the memory during the transfer: {error}");
                }
            })
        })
    }

    /// Runs an allocation in a thread. It ends early once its argument is false.
    fn run(allocate: impl FnOnce(&AtomicBool) + Send + 'static) -> Self {
        let is_wanted = Arc::new(AtomicBool::new(true));
        let of_thread = Arc::clone(&is_wanted);
        let thread = Builder::new().name("allocation".to_owned());
        // Without the thread, all memory is allocated at the end.
        let thread = thread.spawn(move || allocate(&of_thread)).ok();
        Self { is_wanted, thread }
    }
}

impl Drop for EarlyAllocation {
    fn drop(&mut self) {
        self.is_wanted.store(false, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            // This fails if the thread has panicked, which has already been reported.
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::thread;

    use super::*;

    #[test]
    fn the_end_of_the_transfer_does_not_wait_for_all_memory() {
        let (sender, ended) = mpsc::channel();
        let allocation = EarlyAllocation::run(move |is_wanted| {
            while is_wanted.load(Ordering::Relaxed) {
                thread::yield_now();
            }
            sender.send(()).unwrap();
        });
        drop(allocation);
        // The next allocation must not wait for a page that this thread is allocating.
        ended.try_recv().unwrap();
    }
}
