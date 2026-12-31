//! The configuration space of a balloon.

use std::sync::atomic::{AtomicU32, Ordering};

use kiln_units::ByteSize;
use kiln_virtio::read_registers;
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

use crate::hinting;

/// The unit of the balloon size, regardless of the page size of the guest.
pub(crate) const PAGE_SIZE: u64 = 4096;

/// The layout of the configuration space, for the features that Kiln offers.
#[derive(Clone, Copy, Debug, FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
struct Layout {
    /// `num_pages`: the target number of pages.
    target: u32,
    /// `actual`: the current number of pages, written by the driver.
    actual: u32,
    /// `free_page_hint_cmd_id`: the command ID of free page hinting.
    hinting_command: u32,
}

/// The offset of `actual`.
const ACTUAL: u64 = 4;

/// The configuration space of a balloon.
#[derive(Debug)]
pub(crate) struct Registers {
    /// The target number of pages.
    target: AtomicU32,
    /// The target number of pages in the last notification to the driver.
    announced: AtomicU32,
    /// The current number of pages, as reported by the driver.
    actual: AtomicU32,
    /// The command ID of free page hinting.
    hinting_command: AtomicU32,
}

impl Registers {
    /// Returns the registers of an empty balloon with this target size.
    pub(crate) fn new(target: ByteSize) -> Self {
        let target = pages(target);
        Self {
            target: AtomicU32::new(target),
            announced: AtomicU32::new(target),
            actual: AtomicU32::new(0),
            hinting_command: AtomicU32::new(hinting::STOP),
        }
    }

    /// Changes the target size.
    pub(crate) fn set_target(&self, size: ByteSize) {
        self.target.store(pages(size), Ordering::Relaxed);
    }

    /// Records a notification of the driver, and returns whether the target size has changed since
    /// the last one.
    pub(crate) fn announce_target(&self) -> bool {
        let target = self.target.load(Ordering::Relaxed);
        self.announced.swap(target, Ordering::Relaxed) != target
    }

    /// Returns the target size.
    pub(crate) fn target(&self) -> ByteSize {
        size(self.target.load(Ordering::Relaxed))
    }

    /// Returns the current size, as reported by the driver.
    pub(crate) fn actual(&self) -> ByteSize {
        size(self.actual.load(Ordering::Relaxed))
    }

    /// Changes the command ID of free page hinting.
    pub(crate) fn set_hinting_command(&self, command: u32) {
        self.hinting_command.store(command, Ordering::Release);
    }

    /// Performs a read of the driver.
    pub(crate) fn read(&self, offset: u64, data: &mut [u8]) {
        let registers = Layout {
            target: self.target.load(Ordering::Relaxed).to_le(),
            actual: self.actual.load(Ordering::Relaxed).to_le(),
            // Pairs with the release store of the command, so that the driver sees all earlier
            // writes.
            hinting_command: self.hinting_command.load(Ordering::Acquire).to_le(),
        };
        read_registers(registers.as_bytes(), offset, data);
    }

    /// Performs a write of the driver, which can write only `actual`, and only as a whole.
    pub(crate) fn write(&self, offset: u64, data: &[u8]) {
        if let (ACTUAL, Ok(bytes)) = (offset, <[u8; 4]>::try_from(data)) {
            let actual = u32::from_le_bytes(bytes);
            self.actual.store(actual, Ordering::Relaxed);
        }
    }

    /// Restores the saved registers. The target size can differ from the saved one.
    ///
    /// A saved hinting run has ended, because it belongs to the original VM. The driver may not
    /// know this yet, even if the end preceded the snapshot, and must still read
    /// [`DONE`](hinting::DONE). Without it, Linux would keep the free pages of the run.
    pub(crate) fn restore(&self, saved: &[u8]) {
        if let Ok(([target, actual], rest)) = <[u32; 2]>::read_from_prefix(saved) {
            self.announced
                .store(u32::from_le(target), Ordering::Relaxed);
            self.actual.store(u32::from_le(actual), Ordering::Relaxed);
            let command = u32::read_from_prefix(rest);
            if command.is_ok_and(|(command, _)| u32::from_le(command) != hinting::STOP) {
                self.set_hinting_command(hinting::DONE);
            }
        }
    }

    /// Resets the values of the last driver. The next driver starts with an empty balloon.
    pub(crate) fn forget_driver(&self) {
        self.actual.store(0, Ordering::Relaxed);
        self.set_hinting_command(hinting::STOP);
    }
}

/// Returns the size of this many pages, which is less than 2^44 bytes.
fn size(pages: u32) -> ByteSize {
    ByteSize::from_bytes(u64::from(pages).saturating_mul(PAGE_SIZE))
}

/// Returns the number of pages for a size, limited to the maximum of a register.
fn pages(size: ByteSize) -> u32 {
    let pages = size.as_u64() / PAGE_SIZE;
    u32::try_from(pages).unwrap_or(u32::MAX)
}
