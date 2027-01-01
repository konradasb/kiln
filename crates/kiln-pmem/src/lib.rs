//! virtio-pmem device.
//!
//! The guest accesses an image file as memory, without a request to the device. The hypervisor maps
//! the file: see [`GuestMemory::attach_files`]. The device tells the driver the address range, and
//! makes writes durable when the driver requests a flush.
//!
//! [`GuestMemory::attach_files`]: kiln_memory::GuestMemory::attach_files
#![forbid(unsafe_code)]
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod activity;
mod flush_task;
mod request;

use std::io;
use std::sync::Arc;

use activity::PmemCounters;
use flush_task::FlushTask;
use kiln_event_loop::Worker;
use kiln_image::Image;
use kiln_memory::RamRange;
use kiln_rate_limit::{RateLimit, RateLimits};
use kiln_virtio::{Device, DeviceKind, Session, SessionRunner, read_registers};

pub use activity::PmemActivity;

/// The queue size. Linux has one flush in flight for each process that waits for a sync.
const QUEUE_SIZE: u16 = 128;

/// A virtio-pmem device.
#[derive(Debug)]
pub struct Pmem {
    /// The file. It stays locked while the device exists.
    image: Arc<Image>,
    /// The device-specific registers: the address and the size of the file in guest memory.
    registers: [u8; 16],
    /// Limits the number of syncs.
    limits: RateLimits,
    /// Counts the syncs.
    counters: Arc<PmemCounters>,
    /// Runs the task of the queue.
    runner: SessionRunner,
}

impl Pmem {
    /// Returns a device for the image at the guest addresses `range`. Each flush blocks `worker`
    /// until the writes are durable, so a writable image needs a worker of its own.
    #[must_use]
    pub fn new(worker: Arc<Worker>, image: Image, range: RamRange, limit: RateLimit) -> Self {
        let mut registers = [0; 16];
        let values = [range.start.as_u64(), range.size.as_u64()];
        let bytes = values.into_iter().flat_map(u64::to_le_bytes);
        for (register, byte) in registers.iter_mut().zip(bytes) {
            *register = byte;
        }
        Self {
            image: Arc::new(image),
            registers,
            limits: RateLimits::new(limit, None),
            counters: Arc::default(),
            runner: SessionRunner::new(worker),
        }
    }

    /// Returns the image.
    #[must_use]
    pub fn image(&self) -> &Image {
        &self.image
    }

    /// Returns the activity of the device since its creation.
    #[must_use]
    pub fn activity(&self) -> PmemActivity {
        PmemActivity {
            syncs: self.counters.syncs.total(),
            failures: self.counters.failures.total(),
            throttled: self.limits.throttled(),
        }
    }

    /// Returns the rate limits.
    #[must_use]
    pub fn limits(&self) -> &RateLimits {
        &self.limits
    }

    /// Applies a changed rate limit to waiting requests immediately.
    pub fn apply_limits(&self) {
        self.limits.end_pause();
        self.runner.wake();
    }
}

impl Device for Pmem {
    fn kind(&self) -> DeviceKind {
        DeviceKind::Pmem
    }

    fn queue_sizes(&self) -> &[u16] {
        &[QUEUE_SIZE]
    }

    fn read_configuration(&self, offset: u64, data: &mut [u8]) {
        read_registers(&self.registers, offset, data);
    }

    fn runner(&self) -> &SessionRunner {
        &self.runner
    }

    fn start(&self, session: Session) -> io::Result<()> {
        self.runner.start(session, |session, sources| {
            let image = Arc::clone(&self.image);
            let (limits, counters) = (self.limits.clone(), Arc::clone(&self.counters));
            FlushTask::new(session, image, limits, counters, sources)
        })
    }
}

#[cfg(test)]
mod tests;
