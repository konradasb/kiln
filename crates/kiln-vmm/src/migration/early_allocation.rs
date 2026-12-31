//! The allocation of the guest memory during a transfer.
//!
//! The source omits pages of zeros, so the memory that the guest has never used is not allocated
//! when all contents have arrived. With `memory.prefault`, the destination must allocate this
//! memory before the guest runs. The guest is paused by then, so the allocation starts together
//! with the transfer.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{Builder, JoinHandle};

use kiln_memory::GuestMemory;

use crate::machine::MemoryLayout;

/// An allocation in progress. It only makes the later [`MemoryLayout::prefault`] faster, which also
/// reports errors. A drop ends the allocation early.
#[derive(Debug)]
pub(super) struct EarlyAllocation {
    /// Whether the memory is still needed.
    is_wanted: Arc<AtomicBool>,
    /// The thread, until it is joined.
    thread: Option<JoinHandle<()>>,
}

impl EarlyAllocation {
    /// Starts the allocation if the spec requests it.
    pub(super) fn begin(layout: &MemoryLayout, memory: &GuestMemory) -> Self {
        let is_wanted = Arc::new(AtomicBool::new(true));
        let thread = layout.is_prefaulted().then(|| {
            let (memory, is_wanted) = (memory.clone(), Arc::clone(&is_wanted));
            let allocate = move || {
                if let Err(error) = memory.allocate_while(&|| is_wanted.load(Ordering::Relaxed)) {
                    log::debug!("cannot allocate the memory during the transfer: {error}");
                }
            };
            // Without the thread, all memory is allocated at the end.
            Builder::new()
                .name("allocation".to_owned())
                .spawn(allocate)
                .ok()
        });
        Self {
            is_wanted,
            thread: thread.flatten(),
        }
    }

    /// Waits for the end of the allocation.
    pub(super) fn wait(mut self) {
        self.join();
    }

    /// Waits for the thread, if there is one.
    fn join(&mut self) {
        if let Some(thread) = self.thread.take() {
            // This fails if the thread has panicked, which has already been reported.
            let _ = thread.join();
        }
    }
}

impl Drop for EarlyAllocation {
    fn drop(&mut self) {
        self.is_wanted.store(false, Ordering::Relaxed);
        self.join();
    }
}
