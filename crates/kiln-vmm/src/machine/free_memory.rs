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

    /// Discards the reported pages except for the `written` ones, and returns the size of the
    /// memory that the host regains. The guest can have unplugged a part of the reported memory
    /// since then.
    fn discard(self, memory: &GuestMemory, written: &PageSet) -> Result<ByteSize, MachineError> {
        let Self(mut free) = self;
        free.remove_all(written);
        free.remove_all(&unplugged_pages(memory));
        let mut discarded = ByteSize::ZERO;
        for pages in free.ranges() {
            let bytes = pages.start.saturating_mul(PAGE_SIZE)..pages.end.saturating_mul(PAGE_SIZE);
            for part in memory.parts_of_whole_file(bytes) {
                let regained = memory.reclaim(part)?;
                discarded = discarded.checked_add(regained).unwrap_or(discarded);
            }
        }
        Ok(discarded)
    }
}

/// Returns the pages of the pluggable memory that are not plugged.
fn unplugged_pages(memory: &GuestMemory) -> PageSet {
    let page_count = memory.whole_file_size() / PAGE_SIZE;
    let mut unplugged = PageSet::new(page_count);
    if memory.pluggable().is_none() {
        return unplugged;
    }
    let mut usable = PageSet::new(page_count);
    for range in memory.usable_ranges() {
        if let Some(start) = memory.position_in_whole_file(range.start) {
            let end = start.saturating_add(range.size.as_u64());
            usable.insert_range(start / PAGE_SIZE..end / PAGE_SIZE);
        }
    }
    unplugged.insert_range(0..page_count);
    unplugged.remove_all(&usable);
    unplugged
}

impl RunningMachine {
    /// Requests the free memory of the guest, with a time limit. The caller must have started the
    /// log of writes ([`Parts::start_write_log`]), which slows the guest down until
    /// [`Parts::end_hinting`].
    ///
    /// # Errors
    ///
    /// Fails if the host is out of random numbers.
    pub(crate) fn hint_free_memory(&self, timeout: Duration) -> Result<HintedMemory, MachineError> {
        let parts = &self.parts;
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
    /// Discards the reported memory without a write since then. Returns the size of the memory that
    /// the host regains ([`GuestMemory::reclaim`]).
    ///
    /// # Errors
    ///
    /// Fails if the host cannot report the written pages or the resident pages.
    pub(crate) fn discard(&mut self, hinted: HintedMemory) -> Result<ByteSize, MachineError> {
        let parts = &mut self.parts;
        let written = parts.take_logged_pages()?;
        hinted.discard(parts.board.memory(), &written)
    }
}

impl Parts {
    /// Starts to log the writes of the guest and the devices. Fails if the host cannot log them, or
    /// if the host kernel or the back end of a device continues to write to the memory without a
    /// log.
    ///
    /// The vCPUs must be paused if some of the memory is missing.
    pub(crate) fn start_write_log(&mut self) -> Result<(), MachineError> {
        if self.changes.is_some() {
            // The log is already active, for the next incremental snapshot.
            self.take_logged_pages()?;
            return Ok(());
        }
        self.io_devices.begin_write_logs(&self.spec)?;
        self.is_log_unused.set(false);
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

    /// Stops the log of writes, unless the next incremental snapshot needs it. While memory is
    /// missing, the hypervisor continues its log until the next pause of the vCPUs, or until all
    /// memory has arrived.
    pub(crate) fn end_write_log(&self) {
        if self.changes.is_some() {
            return;
        }
        self.io_devices.end_write_logs();
        self.is_log_unused.set(true);
        // KVM waits for all running vCPUs, which can wait for the memory.
        if !self.is_restoring() {
            self.end_unused_log();
        }
    }

    /// Stops the log of the hypervisor if nothing needs it. If some of the memory is missing, the
    /// vCPUs must be paused.
    pub(crate) fn end_unused_log(&self) {
        if !self.is_log_unused.take() || self.changes.is_some() {
            return;
        }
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
#[cfg(target_os = "linux")]
impl Parts {
    /// Returns whether the hypervisor logs the writes of the guest.
    pub(crate) fn has_write_log(&self) -> bool {
        take_written_pages(&*self.board.vm, self.board.memory()).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use kiln_memory::{Backing, pluggable_range, x86_64_layout};
    use kiln_units::GuestAddress;

    use super::*;

    #[test]
    fn unplugged_memory_does_not_prevent_the_discard_of_the_rest() {
        let size = ByteSize::from_mib(2);
        let boot = x86_64_layout(size);
        let more = pluggable_range(&boot, ByteSize::from_mib(6), size).unwrap();
        let memory = GuestMemory::with_pluggable(&boot, Some(more), Backing::Private).unwrap();
        let block = |number: u32| {
            let start = more.range.start.checked_add(ByteSize::from_mib(2 * number));
            let start = start.unwrap();
            RamRange { start, size }
        };
        for number in 0..3 {
            memory.plug(block(number)).unwrap();
            memory.write(block(number).start, &7_u64).unwrap();
        }
        let hint = RamRange {
            start: more.range.start,
            size: ByteSize::from_mib(6),
        };
        let hinted = HintedMemory::new(&memory, vec![hint]);
        memory.unplug(block(1)).unwrap();
        let written = PageSet::new(memory.whole_file_size() / PAGE_SIZE);
        let discarded = hinted.discard(&memory, &written).unwrap();
        assert!(discarded >= ByteSize::from_bytes(2 * PAGE_SIZE));
        for number in [0, 2] {
            assert_eq!(memory.read::<u64>(block(number).start).unwrap(), 0);
        }
    }

    #[test]
    fn a_part_of_a_host_page_is_not_discarded() {
        let memory = GuestMemory::new(&x86_64_layout(ByteSize::from_mib(96)), Backing::Private);
        let memory = memory.unwrap();
        let start = GuestAddress::new(16 << 20);
        let size = ByteSize::from_mib(68);
        for offset in (0..size.as_u64()).step_by(4096) {
            let address = start.checked_add(ByteSize::from_bytes(offset)).unwrap();
            memory.write(address, &7_u64).unwrap();
        }
        let hint = RamRange { start, size };
        // The guest has used the first page again, whose size is that of a page of the guest.
        let mut written = PageSet::new(memory.whole_file_size() / PAGE_SIZE);
        let first = memory.position_in_whole_file(start).unwrap() / PAGE_SIZE;
        written.insert_range(first..first + 1);
        let discard = || HintedMemory::new(&memory, vec![hint]).discard(&memory, &written);
        let least = size.checked_sub(ByteSize::from_kib(16)).unwrap();
        assert!(discard().unwrap() >= least);
        assert_eq!(memory.read::<u64>(start).unwrap(), 7);
        let discarded = start.checked_add(least).unwrap();
        assert_eq!(memory.read::<u64>(discarded).unwrap(), 0);
        // The host has nothing left to regain. The read may have allocated one page again.
        assert!(discard().unwrap() <= ByteSize::from_kib(2048));
    }
}
