//! A device connected to a driver, without a guest or a transport.
#![expect(clippy::unwrap_used, reason = "tests fail by panicking")]

use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kiln_event::Event;
use kiln_memory::{Backing, GuestMemory, RamRange};
use kiln_units::{ByteSize, GuestAddress};

use crate::waiting_devices::is_shortage;
use crate::{ActiveQueue, Buffer, Device, Driver, DriverSignal, Queue, Session, SessionOrigin};

/// Time limit for every wait for the device.
const DEADLINE: Duration = Duration::from_secs(10);

/// Address of the first queue, below [`DeviceUnderTest::DATA`].
const QUEUES: u64 = 0x1000;

/// Distance between two queues, sufficient for 512 entries.
const QUEUE_SPACING: u64 = 0x4000;

/// A running device and its driver.
#[derive(Debug)]
pub struct DeviceUnderTest<D> {
    /// The device.
    pub device: D,
    /// Memory of the simulated guest.
    pub memory: GuestMemory,
    /// Driver side of each queue.
    pub drivers: Vec<Driver>,
    /// Receives configuration changes and errors from the device.
    pub signal: Arc<DriverSignal>,
    /// Notification event of each queue.
    notifications: Vec<Arc<Event>>,
    /// Features that the driver accepted.
    features: u64,
}

impl<D: Device> DeviceUnderTest<D> {
    /// Size of the RAM, which starts at address zero.
    pub const RAM: ByteSize = ByteSize::from_mib(4);

    /// Start of the RAM available to tests.
    pub const DATA: u64 = 0x10_0000;

    /// Starts the device with all of its queues, for a driver that accepted the device-specific
    /// features `accepted`.
    ///
    /// # Panics
    ///
    /// Panics if the host cannot provide the memory or events, or if the device does not start.
    #[must_use]
    pub fn start(device: D, accepted: u64) -> Self {
        Self::start_as(SessionOrigin::NewDriver, device, accepted)
    }

    /// Starts the device like [`DeviceUnderTest::start`], with a session of the given origin.
    ///
    /// # Panics
    ///
    /// Panics if the host cannot provide the memory or events, or if the device does not start.
    #[must_use]
    pub fn start_as(origin: SessionOrigin, device: D, accepted: u64) -> Self {
        let ram = RamRange {
            start: GuestAddress::new(0),
            size: Self::RAM,
        };
        let memory = GuestMemory::new(&[ram], Backing::Memfd).unwrap();
        let signal = Arc::new(DriverSignal::default());
        let sizes = device.queue_sizes();
        let starts = (QUEUES..).step_by(usize::try_from(QUEUE_SPACING).unwrap());
        let drivers: Vec<_> = starts
            .zip(sizes)
            .map(|(start, size)| Driver::new(&memory, GuestAddress::new(start), *size))
            .collect();
        let notifications: Vec<_> = sizes
            .iter()
            .map(|_| Arc::new(Event::new().unwrap()))
            .collect();
        let queues = drivers.iter().zip(&notifications).enumerate();
        let queues = queues.map(|(index, (driver, notifications))| ActiveQueue {
            index,
            queue: Queue::new(memory.clone(), &driver.queue_state(true)).unwrap(),
            notifications: Arc::clone(notifications),
            interrupt: None,
        });
        let features = device.queue_features() | accepted;
        let started = device.start(Session {
            origin,
            features,
            queues: queues.collect(),
            signal: Arc::clone(&signal),
        });
        started.unwrap();
        Self {
            device,
            memory,
            drivers,
            signal,
            notifications,
            features,
        }
    }

    /// Resumes the device with the queues that [`DeviceUnderTest::stop`] returned.
    ///
    /// # Panics
    ///
    /// Panics if the device does not start.
    pub fn resume(&self, queues: Vec<ActiveQueue>) {
        self.try_to_resume(queues).unwrap();
    }

    /// Does the same as [`DeviceUnderTest::resume`], for a device that may not start.
    ///
    /// # Errors
    ///
    /// Returns the error of the device.
    pub fn try_to_resume(&self, queues: Vec<ActiveQueue>) -> io::Result<()> {
        self.device.start(Session {
            origin: SessionOrigin::Resumed,
            features: self.features,
            queues,
            signal: Arc::clone(&self.signal),
        })
    }

    /// Resumes the device like [`DeviceUnderTest::resume`], on a host that accepts no event source
    /// at first, and one more in each further attempt. Returns the number of failed attempts.
    ///
    /// # Panics
    ///
    /// Panics if an attempt fails for another reason, or if the device then reports an error.
    pub fn resume_after_shortages(&self, queues: &[ActiveQueue]) -> usize {
        let runner = self.device.runner();
        for count in 0.. {
            let again = queues.iter().map(|active| ActiveQueue {
                index: active.index,
                queue: Queue::new(self.memory.clone(), &active.queue.state().unwrap()).unwrap(),
                notifications: Arc::clone(&active.notifications),
                interrupt: active.interrupt.clone(),
            });
            runner.limit_sources(Some(count));
            let resumed = self.try_to_resume(again.collect());
            runner.limit_sources(None);
            match resumed {
                Ok(()) => return count,
                Err(error) => assert!(is_shortage(&error), "{error}"),
            }
            assert!(!self.signal.is_broken());
            assert!(self.stop().is_empty(), "a part of the session has started");
        }
        unreachable!("a device has a limited number of event sources");
    }

    /// Makes a chain of buffers available, each given as address and size, and notifies the device.
    ///
    /// # Panics
    ///
    /// Panics if the queue does not exist.
    pub fn ask(&mut self, queue: usize, readable: &[(u64, u64)], writable: &[(u64, u64)]) -> u16 {
        let buffers = |list: &[(u64, u64)]| -> Vec<Buffer> {
            let buffers = list.iter().map(|(address, size)| Buffer {
                address: GuestAddress::new(*address),
                size: ByteSize::from_bytes(*size),
            });
            buffers.collect()
        };
        let driver = self.drivers.get_mut(queue).unwrap();
        let head = driver.add(&buffers(readable), &buffers(writable)).unwrap();
        self.notify(queue);
        head
    }

    /// Returns the configuration generation, which changes with every reported change of the
    /// device-specific registers.
    #[must_use]
    pub fn configuration_generation(&self) -> u8 {
        self.signal.state().generation()
    }

    /// Notifies the device, with or without new chains.
    ///
    /// # Panics
    ///
    /// Panics if the queue does not exist.
    pub fn notify(&self, queue: usize) {
        self.notifications.get(queue).unwrap().signal();
    }

    /// Waits for `count` used chains. Returns the head and the number of written bytes of each.
    ///
    /// # Panics
    ///
    /// Panics after a timeout.
    pub fn answers(&mut self, queue: usize, count: usize) -> Vec<(u32, u32)> {
        let deadline = Instant::now().checked_add(DEADLINE).unwrap();
        let driver = self.drivers.get_mut(queue).unwrap();
        let mut answers = Vec::new();
        while answers.len() < count {
            assert!(
                Instant::now() < deadline,
                "expected {count} used chains, got {answers:?}"
            );
            answers.extend(driver.take_used().unwrap());
        }
        answers
    }

    /// Waits until the device reports that it needs a reset.
    ///
    /// # Panics
    ///
    /// Panics after a timeout.
    pub fn wait_until_broken(&self) {
        let deadline = Instant::now().checked_add(DEADLINE).unwrap();
        while !self.signal.is_broken() {
            assert!(
                Instant::now() < deadline,
                "the device did not report an error"
            );
        }
    }

    /// Stops the device, and returns its queues.
    ///
    /// # Panics
    ///
    /// Panics after a timeout.
    #[must_use]
    pub fn stop(&self) -> Vec<ActiveQueue> {
        self.device.stop().wait(DEADLINE).unwrap()
    }

    /// Reads bytes of guest memory.
    ///
    /// # Panics
    ///
    /// Panics if the bytes are not in RAM.
    #[must_use]
    pub fn read(&self, address: u64, size: usize) -> Vec<u8> {
        let mut bytes = vec![0; size];
        let address = GuestAddress::new(address);
        self.memory.read_bytes(address, &mut bytes).unwrap();
        bytes
    }

    /// Writes bytes of guest memory.
    ///
    /// # Panics
    ///
    /// Panics if the bytes are not in RAM.
    pub fn write(&self, address: u64, bytes: &[u8]) {
        let address = GuestAddress::new(address);
        self.memory.write_bytes(address, bytes).unwrap();
    }
}
