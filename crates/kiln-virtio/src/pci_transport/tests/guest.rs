//! A guest with one device, for tests. The tests access the device only through PCI.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::io;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Sender, channel};

use kiln_event::Event;
use kiln_hypervisor::{Doorbell, DoorbellAddress, HypervisorError};
use kiln_interrupts::RecordingController;
use kiln_memory::{Backing, RamRange};
use kiln_units::{ByteSize, GuestAddress};

use super::super::*;
use super::{DRIVER, FEATURES_OK, QUEUE_ENABLE, QUEUE_SELECT, READY, STATUS, capability};
use crate::{ActiveQueue, DeviceKind, Driver, ReturningQueues, Session, SessionRunner, features};

/// Feature bit of the test device.
pub(super) const SPECIAL: u64 = 1 << 5;

/// A device under full control of the test.
#[derive(Debug, Default)]
pub(super) struct TestDevice {
    /// The current session.
    pub(super) session: Mutex<Option<Session>>,
    /// Sender for the queues after a stop.
    pub(super) stopping: Mutex<Option<Sender<Vec<ActiveQueue>>>>,
    /// The error of the next starts.
    pub(super) start_error: Mutex<Option<io::ErrorKind>>,
    /// Number of calls of [`Device::forget_driver`].
    pub(super) forgotten: AtomicU32,
}

impl Device for TestDevice {
    fn kind(&self) -> DeviceKind {
        DeviceKind::Entropy
    }

    fn features(&self) -> u64 {
        SPECIAL
    }

    fn queue_sizes(&self) -> &[u16] {
        &[8, 16]
    }

    fn read_configuration(&self, offset: u64, data: &mut [u8]) {
        if offset == 0 {
            data[0] = 0x77;
        }
    }

    fn readable_registers(&self, features: u64) -> usize {
        // The second register belongs to a feature.
        if features & SPECIAL == 0 { 1 } else { 2 }
    }

    fn runner(&self) -> &SessionRunner {
        unreachable!("the tests take the place of the tasks")
    }

    fn start(&self, session: Session) -> io::Result<()> {
        if let Some(error) = *self.start_error.lock().unwrap() {
            return Err(error.into());
        }
        *self.session.lock().unwrap() = Some(session);
        Ok(())
    }

    fn stop(&self) -> ReturningQueues {
        let (sender, receiver) = channel();
        *self.stopping.lock().unwrap() = Some(sender);
        ReturningQueues::new(vec![receiver])
    }

    fn cancel_stop(&self, queues: ReturningQueues) -> Result<(), ReturningQueues> {
        match self.stopping.lock().unwrap().take() {
            Some(_) => Ok(()),
            None => Err(queues),
        }
    }

    fn forget_driver(&self) {
        assert!(!self.is_running(), "the session has not ended");
        self.forgotten.fetch_add(1, Ordering::Relaxed);
    }
}

impl TestDevice {
    /// Returns the queues after a stop.
    pub(super) fn return_queues(&self) {
        let session = self.session.lock().unwrap().take().unwrap();
        let sender = self.stopping.lock().unwrap().take().unwrap();
        sender.send(session.queues).unwrap();
    }

    pub(super) fn is_running(&self) -> bool {
        self.session.lock().unwrap().is_some()
    }

    /// Uses all available chains of a queue, and returns their number.
    pub(super) fn serve(&self, queue: usize) -> usize {
        let mut session = self.session.lock().unwrap();
        let active = &mut session.as_mut().unwrap().queues[queue];
        let mut count = 0;
        while let Some(chain) = active.queue.pop().unwrap() {
            active.queue.complete(chain, 0).unwrap();
            count += 1;
        }
        if active.queue.publish().unwrap()
            && let Some(interrupt) = &active.interrupt
        {
            interrupt.raise();
        }
        count
    }

    /// Lets all following starts fail with this error, or none.
    pub(super) fn fail_starts(&self, error: Option<io::ErrorKind>) {
        *self.start_error.lock().unwrap() = error;
    }

    /// Returns whether the driver has notified a queue since the last call.
    pub(super) fn was_notified(&self, queue: usize) -> bool {
        let session = self.session.lock().unwrap();
        session.as_ref().unwrap().queues[queue].notifications.take()
    }
}

/// Records doorbells without watching for writes. Like KVM, it refuses a second doorbell at the
/// same address.
#[derive(Debug, Default)]
pub(super) struct RecordingDoorbells(Mutex<BTreeMap<u64, Event>>);

impl RecordingDoorbells {
    pub(super) fn addresses(&self) -> Vec<u64> {
        self.0.lock().unwrap().keys().copied().collect()
    }
}

impl DoorbellController for RecordingDoorbells {
    fn add_doorbell(&self, doorbell: Doorbell, event: &Event) -> Result<(), HypervisorError> {
        let DoorbellAddress::Memory(address) = doorbell.address else {
            panic!("{doorbell:?}");
        };
        let event = event.try_clone().unwrap();
        match self.0.lock().unwrap().entry(address.as_u64()) {
            Entry::Vacant(entry) => entry.insert(event),
            Entry::Occupied(_) => {
                return Err(HypervisorError::Refused {
                    action: "add a doorbell",
                    source: std::io::ErrorKind::AlreadyExists.into(),
                });
            }
        };
        Ok(())
    }

    fn remove_doorbell(&self, doorbell: Doorbell, _event: &Event) -> Result<(), HypervisorError> {
        let DoorbellAddress::Memory(address) = doorbell.address else {
            panic!("{doorbell:?}");
        };
        let removed = self.0.lock().unwrap().remove(&address.as_u64());
        assert!(removed.is_some(), "{doorbell:?}");
        Ok(())
    }
}

/// A guest with one device.
pub(super) struct Guest {
    pub(super) host: TransportHost,
    pub(super) controller: Arc<RecordingController>,
    pub(super) doorbells: Arc<RecordingDoorbells>,
    pub(super) device: Arc<TestDevice>,
    pub(super) transport: Arc<PciTransport>,
}

pub(super) fn slot() -> Slot {
    Slot::new(1).unwrap()
}

impl Guest {
    pub(super) fn new() -> Self {
        let ram = RamRange {
            start: GuestAddress::new(0),
            size: ByteSize::from_kib(64),
        };
        let controller = Arc::new(RecordingController::default());
        let doorbells = Arc::new(RecordingDoorbells::default());
        let host = TransportHost {
            memory: GuestMemory::new(&[ram], Backing::Memfd).unwrap(),
            doorbells: Some(doorbells.clone()),
            interrupts: InterruptRouter::new(Arc::<RecordingController>::clone(&controller)),
            bar_width: BarWidth::Bits64,
            waiting: Arc::new(WaitingDevices::new(Arc::new(Event::new().unwrap()))),
        };
        Self::on(host, controller, doorbells)
    }

    /// Returns another device of the same guest.
    pub(super) fn neighbour(&self) -> Self {
        let host = TransportHost {
            memory: self.host.memory.clone(),
            doorbells: self.host.doorbells.clone(),
            interrupts: Arc::clone(&self.host.interrupts),
            bar_width: self.host.bar_width,
            waiting: Arc::clone(&self.host.waiting),
        };
        Self::on(host, self.controller.clone(), self.doorbells.clone())
    }

    /// Returns a guest with a new device on this host.
    fn on(
        host: TransportHost,
        controller: Arc<RecordingController>,
        doorbells: Arc<RecordingDoorbells>,
    ) -> Self {
        let device = Arc::new(TestDevice::default());
        let state = PciTransportState::new(&*device);
        let paused = PausedTransport::new(&host, device.clone(), slot(), &state).unwrap();
        assert_eq!(paused.state().front_end, state.front_end);
        Self {
            host,
            controller,
            doorbells,
            device,
            transport: paused.resume(),
        }
    }

    /// Replaces the device by a new one in this state, as in a new VM without doorbells.
    pub(super) fn restore(&mut self, state: &PciTransportState) {
        self.doorbells = Arc::default();
        self.host.doorbells = Some(self.doorbells.clone());
        self.device = Arc::new(TestDevice::default());
        let device: Arc<dyn Device> = self.device.clone();
        let paused = PausedTransport::new(&self.host, device, slot(), state).unwrap();
        assert_eq!(paused.state(), *state);
        self.transport = paused.resume();
        assert_eq!(self.doorbells.addresses(), [0; 0]);
        self.transport.place_doorbells();
    }

    pub(super) fn read<const SIZE: usize>(&self, offset: u64) -> [u8; SIZE] {
        let mut data = [0xff; SIZE];
        self.transport.read_bar(0, offset, &mut data);
        data
    }

    pub(super) fn write_u16(&self, offset: u64, value: u16) {
        self.transport.write_bar(0, offset, &value.to_le_bytes());
    }

    pub(super) fn write_u32(&self, offset: u64, value: u32) {
        self.transport.write_bar(0, offset, &value.to_le_bytes());
    }

    pub(super) fn status(&self) -> u8 {
        self.read::<1>(STATUS)[0]
    }

    pub(super) fn set_status(&self, status: u8) -> u8 {
        self.transport.write_bar(0, STATUS, &[status]);
        self.status()
    }

    pub(super) fn configuration_u32(&self, offset: usize) -> u32 {
        let mut data = [0xff; 4];
        self.transport.read_configuration(offset, &mut data);
        u32::from_le_bytes(data)
    }

    /// Selects features and returns the resulting device status.
    pub(super) fn accept_features(&self, accepted: u64) -> u8 {
        self.set_status(DRIVER);
        for (half, value) in [(0, accepted), (1, accepted >> 32)] {
            self.write_u32(8, half);
            self.write_u32(12, u32::try_from(value & 0xffff_ffff).unwrap());
        }
        self.set_status(FEATURES_OK)
    }

    /// Enables the BAR and MSI-X, with the vector number in the data of each vector.
    pub(super) fn enable_pci(&self) {
        self.transport.write_configuration(0x04, &[0x06, 0]);
        for vector in 0..3 {
            let entry = 0x8000 + u64::from(vector) * 16;
            self.write_u32(entry, 0xfee0_0000);
            self.write_u32(entry + 8, 0x40 + vector);
            self.write_u32(entry + 12, 0);
        }
        let control = capability(self, 0x11, None) + 2;
        self.transport.write_configuration(control, &[0x02, 0x80]);
    }

    /// Initialises the first queue and sets the device status to ready.
    pub(super) fn start(&self) -> Driver {
        self.start_with_queue(0)
    }

    /// Initialises only this queue and sets the device status to ready.
    pub(super) fn start_with_queue(&self, queue: u16) -> Driver {
        self.enable_pci();
        let accepted = features::VERSION_1 | features::EVENT_INDEX | SPECIAL;
        assert_eq!(self.accept_features(accepted), FEATURES_OK);
        let driver = Driver::new(&self.host.memory, GuestAddress::new(0x1000), 8);
        let layout = driver.queue_state(true).layout;
        self.write_u16(16, 0);
        self.write_u16(QUEUE_SELECT, queue);
        self.write_u16(24, 8);
        self.write_u16(26, 1);
        self.write_u32(32, u32::try_from(layout.descriptors.as_u64()).unwrap());
        self.write_u32(36, 0);
        let available = layout.available.as_u64().to_le_bytes();
        self.transport.write_bar(0, 40, &available);
        self.write_u32(48, u32::try_from(layout.used.as_u64()).unwrap());
        self.write_u16(QUEUE_ENABLE, 1);
        assert_eq!(self.set_status(READY), READY);
        driver
    }

    /// Returns the data of all interrupts since the last call.
    pub(super) fn interrupts(&self) -> Vec<u32> {
        let interrupts = self.controller.take_interrupts();
        interrupts.iter().map(|message| message.data).collect()
    }

    /// Starts the waiting devices again, as the owner of the transports does. Returns whether any
    /// was waiting.
    pub(super) fn start_waiting(&self) -> bool {
        let is_any = self.host.waiting.take();
        if is_any {
            self.transport.start_waiting();
        }
        is_any
    }

    pub(super) fn pause(&self) -> PausedTransport {
        let pausing = self.transport.pause();
        if self.device.is_running() {
            self.device.return_queues();
        }
        pausing.wait(Duration::ZERO).unwrap()
    }
}
