//! virtio-mem device for memory hotplug.
//!
//! The host sets a requested size. The driver then plugs or unplugs blocks until the guest has this
//! size, and selects the blocks. A guest that cannot free a block keeps it.
//!
//! Unlike a balloon, the device enforces the limit. The guest cannot plug blocks beyond the
//! requested size. Unplugged blocks are not registered with the hypervisor, so an access to one of
//! them behaves like an access to an address without a device.
//!
//! Only [`GuestMemory`] stores which blocks are plugged. Snapshots, restores and forks use this
//! state, and not the device.
#![forbid(unsafe_code)]
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod blocks;
mod driver;
mod held_blocks;
mod registers;
mod request;

use std::io;
use std::sync::Arc;

use kiln_event_loop::Worker;
use kiln_hypervisor::{HypervisorError, PluggableMemoryController};
use kiln_memory::GuestMemory;
use kiln_units::ByteSize;
use kiln_virtio::{Chain, Device, DeviceKind, Session, SessionRunner};

pub use blocks::RequestObserver;
pub use held_blocks::HeldBlocks;

use blocks::Blocks;
use driver::Driver;
use registers::Registers;
use request::{Answer, Request};

/// The size of the queue. Linux uses one request at a time.
const QUEUE_SIZE: u16 = 64;

/// The number of requests that are processed before other tasks run. A single request can cover
/// many blocks.
const REQUESTS_AT_ONCE: usize = 1;

/// The feature `VIRTIO_MEM_F_UNPLUGGED_INACCESSIBLE`: the driver must not read unplugged blocks. A
/// driver without support for the feature may read them for a memory dump, and gets no valid data.
const FEATURE_UNPLUGGED_INACCESSIBLE: u64 = 1 << 1;

/// The virtio-mem device.
#[derive(Debug)]
pub struct MemoryHotplug {
    /// The runner of the task that serves the queue.
    runner: SessionRunner,
    /// The state of the blocks.
    blocks: Arc<Blocks>,
    /// The configuration space.
    registers: Registers,
    /// The active driver, which is notified of a changed size.
    driver: Arc<Driver>,
}

impl MemoryHotplug {
    /// Creates a device for the pluggable range of `memory`. All plugged blocks must already be
    /// registered with `controller`, the controller of the same VM. `observer` is notified when the
    /// guest reaches the requested size, unless it already has this size.
    ///
    /// Returns `None` if the memory has no pluggable range.
    #[must_use]
    pub fn new(
        worker: Arc<Worker>,
        memory: GuestMemory,
        controller: Arc<dyn PluggableMemoryController>,
        requested: ByteSize,
        observer: Box<dyn RequestObserver>,
    ) -> Option<Self> {
        let blocks = Arc::new(Blocks::new(memory, controller, requested, observer)?);
        Some(Self {
            runner: SessionRunner::new(worker),
            registers: Registers::new(Arc::clone(&blocks)),
            blocks,
            driver: Arc::default(),
        })
    }

    /// Changes the requested size, which must be a multiple of the block size. The guest adapts to
    /// it asynchronously. It cannot exceed the requested size, but may keep blocks that it cannot
    /// free.
    pub fn request(&self, size: ByteSize) {
        self.blocks.set_requested(size);
        self.announce_request();
    }

    /// Returns the total size of the plugged blocks.
    #[must_use]
    pub fn plugged(&self) -> ByteSize {
        self.blocks.plugged()
    }

    /// Keeps all blocks as they are until the drop of the returned value. The driver receives the
    /// response that the device is busy, and repeats its request afterwards. The requested size can
    /// still change.
    #[must_use]
    pub fn hold_blocks(&self) -> HeldBlocks {
        HeldBlocks::new(Arc::clone(&self.blocks), Arc::clone(&self.driver))
    }

    /// Unplugs all blocks, before a reboot. The device must be stopped, and no vCPU may run.
    ///
    /// The blocks must not be [held](Self::hold_blocks). A reboot ends a migration.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor cannot remove a block. Some blocks may remain plugged.
    pub fn take_all(&self) -> Result<(), HypervisorError> {
        self.blocks.unplug_all()
    }

    /// Notifies the driver if the requested size has changed.
    fn announce_request(&self) {
        self.driver.notify_if(|| self.registers.announce_request());
    }
}

impl Device for MemoryHotplug {
    fn kind(&self) -> DeviceKind {
        DeviceKind::Memory
    }

    fn features(&self) -> u64 {
        FEATURE_UNPLUGGED_INACCESSIBLE
    }

    fn queue_sizes(&self) -> &[u16] {
        &[QUEUE_SIZE]
    }

    fn read_configuration(&self, offset: u64, data: &mut [u8]) {
        self.registers.read(offset, data);
    }

    fn restore_configuration(&self, saved: &[u8]) {
        self.registers.restore(saved);
    }

    fn runner(&self) -> &SessionRunner {
        &self.runner
    }

    fn start(&self, session: Session) -> io::Result<()> {
        self.driver.begin(Arc::clone(&session.signal));
        self.announce_request();
        let blocks = Arc::clone(&self.blocks);
        let answer = move |memory: &GuestMemory, chain: &Chain| {
            let request = Request::read(memory, chain)?;
            Answer::check_room(chain)?;
            blocks.answer(request).write(memory, chain)
        };
        self.runner
            .start_answering(self.kind(), session, REQUESTS_AT_ONCE, answer)
    }

    // The blocks remain plugged. A new driver unplugs all blocks first, because it does not know
    // which blocks are in use.
    fn forget_driver(&self) {
        self.driver.end();
    }
}

#[cfg(test)]
mod tests;
