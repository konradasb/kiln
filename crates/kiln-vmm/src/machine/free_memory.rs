//! Immediate reclaim of the guest's free memory.
//!
//! The guest reports its free memory through the balloon (free page hinting). Linux may use a
//! reported page again before Kiln discards it, and would then lose the new contents. The reclaim
//! therefore has three steps:
//!
//! 1. Start to log the writes of the guest and the devices. Only then request the hints.
//! 2. Bring the machine to rest after the guest has reported its memory.
//! 3. Discard the reported pages without a write since the first step.
//!
//! Such a page was free at the time of its report, and has not changed since then. Its contents are
//! therefore irrelevant, even if the guest has allocated it again.

use std::time::Duration;

use kiln_hypervisor::WrittenPageRecorder;
use kiln_memory::{GuestMemory, RamRange};
use kiln_snapshot::{PAGE_SIZE, PageSet};
use kiln_units::ByteSize;

use super::memory_changes::{take_written_pages, written_page_recorder};
use super::{MachineError, Parts, RestingMachine, RunningMachine};

/// Memory that a guest has reported as free. The guest may have used some of it again.
#[derive(Debug)]
pub(crate) struct HintedMemory(PageSet);

impl HintedMemory {
    /// Returns the whole pages in the reported ranges, which are untrusted. Linux reports each page
    /// only once, so hints beyond the size of the memory are ignored. Otherwise a guest could keep
    /// this thread busy.
    fn new(memory: &GuestMemory, hints: Vec<RamRange>) -> Self {
        let mut pages = PageSet::new(memory.whole_file_size() / PAGE_SIZE);
        let mut remaining = memory.whole_file_size();
        for hint in hints {
            let size = hint.size.as_u64();
            let Some(rest) = remaining.checked_sub(size) else {
                break;
            };
            remaining = rest;
            if let Some(start) = memory.position_in_whole_file(hint.start) {
                let end = start.saturating_add(size);
                pages.insert_range(start.div_ceil(PAGE_SIZE)..end / PAGE_SIZE);
            }
        }
        Self(pages)
    }
}

impl RunningMachine {
    /// Requests the free memory of the guest, with a time limit. Writes of the guest are logged
    /// until [`Parts::end_hinting`], which slows the guest down.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot log writes.
    pub(crate) fn hint_free_memory(
        &mut self,
        timeout: Duration,
    ) -> Result<HintedMemory, MachineError> {
        let parts = &mut self.parts;
        parts.start_write_log()?;
        let hints = match &parts.memory_devices.balloon {
            Some(balloon) => balloon
                .hint_free_memory(timeout)
                .map_err(MachineError::exhausted("to provide random numbers"))?,
            None => Vec::new(),
        };
        // This takes some time, so the guest is still running.
        Ok(HintedMemory::new(parts.board.memory(), hints))
    }
}

impl RestingMachine {
    /// Discards the reported memory without a write since then. Returns the size of its resident
    /// part, which the host regains ([`GuestMemory::resident_size`]).
    ///
    /// # Errors
    ///
    /// Fails if the host cannot report the written pages or the resident pages.
    pub(crate) fn discard(&mut self, hinted: HintedMemory) -> Result<ByteSize, MachineError> {
        let parts = &mut self.parts;
        let memory = parts.board.memory().clone();
        let written = parts.take_logged_pages()?;
        let HintedMemory(mut free) = hinted;
        free.remove_all(&written);
        let mut discarded = ByteSize::ZERO;
        for pages in free.ranges() {
            let bytes = pages.start.saturating_mul(PAGE_SIZE)..pages.end.saturating_mul(PAGE_SIZE);
            for part in memory.parts_of_whole_file(bytes) {
                let resident = memory.resident_size(part)?;
                memory.forget(part)?;
                discarded = discarded.checked_add(resident).unwrap_or(discarded);
            }
        }
        Ok(discarded)
    }
}

impl Parts {
    /// Starts to log the writes of the guest and the devices. Fails if the host cannot log them, or
    /// if the host kernel or the back end of a device continues to write to the memory without a
    /// log.
    pub(super) fn start_write_log(&mut self) -> Result<(), MachineError> {
        if self.changes.is_some() {
            // The log is already active, for the next incremental snapshot.
            self.take_logged_pages()?;
            return Ok(());
        }
        self.io_devices.begin_write_logs(&self.spec)?;
        let (vm, memory) = (&*self.board.vm, self.board.memory());
        memory.track_written_pages();
        let _ = memory.take_written_pages();
        let tracked = written_page_recorder(vm).and_then(WrittenPageRecorder::track_written_pages);
        Ok(tracked.inspect_err(|_| self.end_write_log())?)
    }

    /// Allows the guest to use the reported memory again, and stops the log unless a snapshot needs
    /// it.
    pub(crate) fn end_hinting(&self) {
        if let Some(balloon) = &self.memory_devices.balloon {
            balloon.end_hinting();
        }
        self.end_write_log();
    }

    /// Stops the log of writes, unless the next incremental snapshot needs it.
    pub(crate) fn end_write_log(&self) {
        if self.changes.is_some() {
            return;
        }
        self.io_devices.end_write_logs();
        let recorder = self.board.vm.written_page_recorder();
        let stopped = recorder.map(WrittenPageRecorder::stop_tracking_written_pages);
        if let Some(Err(error)) = stopped {
            log::warn!("cannot stop the log of memory writes, which slows the guest down: {error}");
        }
    }

    /// Returns the pages written since the last call. If changes since the last snapshot are
    /// tracked, the pages are also added to these changes.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot report the pages. The changes since the last snapshot are then
    /// incomplete, so they are discarded and the log ends.
    pub(super) fn take_logged_pages(&mut self) -> Result<PageSet, MachineError> {
        let written =
            take_written_pages(&*self.board.vm, self.board.memory()).inspect_err(|_| {
                self.changes = None;
                self.end_write_log();
            })?;
        if let Some(changes) = &mut self.changes {
            changes.add(&written);
        }
        Ok(written)
    }
}

#[cfg(test)]
impl Parts {
    /// Returns whether the hypervisor logs the writes of the guest.
    pub(crate) fn has_write_log(&self) -> bool {
        take_written_pages(&*self.board.vm, self.board.memory()).is_ok()
    }
}
