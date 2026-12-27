//! virtio-balloon device, with free page reporting and hinting.
//!
//! The guest returns memory to the host in three ways:
//!
//! - **Balloon:** the host requests a size, and the driver allocates that much memory. The balloon
//!   can grow and shrink.
//! - **Free page reporting:** the driver reports free memory some seconds after it was freed.
//! - **Free page hinting:** the driver names all free memory when the host requests it.
//!
//! In the first two cases the guest has given up the content of the pages. The host discards them,
//! and provides a new page on the next access. A hint can be out of date, so
//! [`Balloon::hint_free_memory`] only returns the hints.
//!
//! None of this limits the guest. A malicious guest can use all of its memory and report arbitrary
//! statistics.
#![forbid(unsafe_code)]
#![cfg(target_os = "linux")]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod hinting;
mod page_list;
mod registers;
mod statistics;
mod task;

use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kiln_event_loop::Worker;
use kiln_memory::RamRange;
use kiln_units::ByteSize;
use kiln_virtio::{Device, DeviceKind, DriverSignal, Session, SessionRunner};
use rustix::rand::{GetRandomFlags, getrandom};

use hinting::HintingRuns;
use registers::Registers;
pub use statistics::GuestStatistics;
use statistics::StatisticsRequests;
use task::BalloonTask;

/// The queue size. Linux has at most one request of each type in flight.
const QUEUE_SIZE: u16 = 64;

/// The queues without free page reporting: inflate, deflate, statistics and hinting.
const QUEUES: [u16; 4] = [QUEUE_SIZE; 4];

/// The queues with free page reporting. Linux numbers only the queues of accepted features, without
/// gaps.
const QUEUES_WITH_REPORTING: [u16; 5] = [QUEUE_SIZE; 5];

/// `VIRTIO_BALLOON_F_STATS_VQ`: the driver provides memory statistics.
const FEATURE_STATISTICS: u64 = 1 << 1;

/// `VIRTIO_BALLOON_F_DEFLATE_ON_OOM`: the guest can take memory from the balloon before it runs out
/// of memory.
const FEATURE_DEFLATE_ON_OOM: u64 = 1 << 2;

/// `VIRTIO_BALLOON_F_FREE_PAGE_HINT`: the driver names all free memory on request.
const FEATURE_HINTING: u64 = 1 << 3;

/// `VIRTIO_BALLOON_F_PAGE_REPORTING`: the driver reports free memory.
const FEATURE_REPORTING: u64 = 1 << 5;

/// The configuration of a balloon.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BalloonSettings {
    /// The initial target size.
    pub target: ByteSize,
    /// Whether the guest can deflate the balloon before it runs out of memory.
    pub deflates_on_low_memory: bool,
    /// Whether the guest reports free memory.
    pub is_reporting: bool,
}

/// A virtio balloon device.
#[derive(Debug)]
pub struct Balloon {
    /// The runner of the task that serves the queues.
    runner: SessionRunner,
    /// The offered features.
    features: u64,
    /// The registers of the driver.
    registers: Arc<Registers>,
    /// The requests for statistics.
    statistics: Arc<StatisticsRequests>,
    /// The hinting runs.
    hinting: Arc<HintingRuns>,
    /// The driver, if the device is active.
    driver: Mutex<Option<Driver>>,
}

/// An active driver.
#[derive(Debug)]
struct Driver {
    /// The signal for configuration changes.
    signal: Arc<DriverSignal>,
    /// The accepted features.
    features: u64,
}

impl Balloon {
    /// Returns a device whose queues this worker serves.
    ///
    /// # Errors
    ///
    /// Fails if the process has reached its limit of file descriptors.
    pub fn new(worker: Arc<Worker>, settings: BalloonSettings) -> io::Result<Self> {
        let mut features = FEATURE_STATISTICS | FEATURE_HINTING;
        if settings.deflates_on_low_memory {
            features |= FEATURE_DEFLATE_ON_OOM;
        }
        if settings.is_reporting {
            features |= FEATURE_REPORTING;
        }
        Ok(Self {
            runner: SessionRunner::new(worker),
            features,
            registers: Arc::new(Registers::new(settings.target)),
            statistics: Arc::new(StatisticsRequests::new()?),
            hinting: Arc::default(),
            driver: Mutex::new(None),
        })
    }

    /// Sets the target size of the balloon. The guest inflates or deflates the balloon at its own
    /// speed, and may not reach the target.
    pub fn set_target(&self, target: ByteSize) {
        self.registers.set_target(target);
        self.announce_target();
    }

    /// Returns the target size.
    #[must_use]
    pub fn target(&self) -> ByteSize {
        self.registers.target()
    }

    /// Returns the current size, as reported by the guest.
    #[must_use]
    pub fn size(&self) -> ByteSize {
        self.registers.actual()
    }

    /// Requests memory statistics from the driver, and waits for at most this time. Returns `None`
    /// after the timeout. Earlier statistics are not returned, because they can be out of date.
    #[must_use]
    pub fn statistics(&self, timeout: Duration) -> Option<GuestStatistics> {
        self.statistics.request(timeout)
    }

    /// Makes the guest name all of its free memory, and returns the ranges received within this
    /// time. The guest does not use the memory before [`Self::end_hinting`], unless it runs out of
    /// other memory.
    ///
    /// **The guest can have written to the memory since it named it.** The caller must discard only
    /// pages that have not been written since before this call.
    ///
    /// Returns an empty list if the driver does not support hinting.
    ///
    /// # Errors
    ///
    /// Fails if the host provides no random numbers.
    pub fn hint_free_memory(&self, timeout: Duration) -> io::Result<Vec<RamRange>> {
        // A restored or forked guest ignores a repeated command ID, and this process does not know
        // the last one. A random ID avoids a repetition.
        let mut random = [0; 4];
        getrandom(&mut random, GetRandomFlags::empty())?;
        let command = u32::from_ne_bytes(random).max(hinting::FIRST_RUN);
        if !self.has_hinting_driver() {
            return Ok(Vec::new());
        }
        let announce = || self.send_hinting_command(command);
        Ok(self.hinting.run(command, announce, timeout))
    }

    /// Returns the memory named in [`Self::hint_free_memory`] to the guest.
    pub fn end_hinting(&self) {
        if self.has_hinting_driver() {
            self.send_hinting_command(hinting::DONE);
        }
    }

    /// Returns whether an active driver supports hinting.
    fn has_hinting_driver(&self) -> bool {
        let driver = self.driver();
        let features = driver.as_ref().map_or(0, |driver| driver.features);
        features & FEATURE_HINTING != 0
    }

    /// Sends a command for free page hinting.
    fn send_hinting_command(&self, command: u32) {
        self.registers.set_hinting_command(command);
        if let Some(driver) = &*self.driver() {
            driver.signal.configuration_changed();
        }
    }

    /// Notifies the driver of a new target size. Without an active driver, the next one reads the
    /// size during its initialisation.
    fn announce_target(&self) {
        if let Some(driver) = &*self.driver()
            && self.registers.announce_target()
        {
            driver.signal.configuration_changed();
        }
    }

    /// Returns the active driver. No thread panics while it holds the lock.
    fn driver(&self) -> MutexGuard<'_, Option<Driver>> {
        self.driver.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Device for Balloon {
    fn kind(&self) -> DeviceKind {
        DeviceKind::Balloon
    }

    fn features(&self) -> u64 {
        self.features
    }

    fn queue_sizes(&self) -> &[u16] {
        if self.features & FEATURE_REPORTING == 0 {
            &QUEUES
        } else {
            &QUEUES_WITH_REPORTING
        }
    }

    fn read_configuration(&self, offset: u64, data: &mut [u8]) {
        self.registers.read(offset, data);
    }

    fn write_configuration(&self, offset: u64, data: &[u8]) {
        self.registers.write(offset, data);
    }

    fn restore_configuration(&self, saved: &[u8]) {
        self.registers.restore(saved);
    }

    fn runner(&self) -> &SessionRunner {
        &self.runner
    }

    fn start(&self, session: Session) {
        *self.driver() = Some(Driver {
            signal: Arc::clone(&session.signal),
            features: session.features,
        });
        self.announce_target();
        let statistics = Arc::clone(&self.statistics);
        let hinting = Arc::clone(&self.hinting);
        self.runner.start(session, |session, sources| {
            BalloonTask::new(session, statistics, hinting, sources)
        });
    }

    fn forget_driver(&self) {
        self.driver().take();
        self.registers.forget_driver();
    }
}

#[cfg(test)]
mod tests;
