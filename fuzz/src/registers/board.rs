//! A board with devices, as a guest accesses it.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use kiln_bus::{Bus, BusDevice, BusRange};
use kiln_devices::{
    AcpiTimer, Clock, EjectObserver, InterruptLine, KeyboardController, PanicDevice, PanicListener,
    PowerButton, PowerButtonState, PowerControl, PowerSwitch, PrimeCellClock, ProcessorController,
    ProcessorControllerState, RemovalObserver, ResetLine, Serial, SerialPeer, SerialState,
    SlotController, SlotControllerState,
};
use kiln_entropy::Entropy;
use kiln_event::Event;
use kiln_event_loop::{Step, Worker};
use kiln_interrupts::{InterruptRouter, RecordingController};
use kiln_memory::GuestMemory;
use kiln_pci::{
    BarWidth, BarWindow, ConfigurationMemory, ConfigurationPorts, Function, PciBus, ShownMemory,
    Slot,
};
use kiln_units::{ByteSize, GuestAddress};
use kiln_virtio::{
    Buffer, Device, Driver, PausedTransport, PciTransport, PciTransportState, TransportHost,
    WaitingDevices,
};

use super::doorbells::Doorbells;
use super::interrupt_controller::InterruptController;

/// The number of PCI devices, from slot 1.
pub(super) const DEVICE_COUNT: u8 = 2;

/// The number of possible vCPUs.
pub(super) const VCPU_COUNT: u32 = 8;

/// The size of the RAM, which starts at address zero.
pub(super) const RAM: ByteSize = ByteSize::from_kib(128);

/// The maximum number of worker iterations for one access.
const MAX_TURNS: usize = 10_000;

/// The size of the BAR of a virtio device.
pub(super) const BAR_SIZE: u64 = 0x1_0000;

/// The registers of the clock of an aarch64 machine.
pub(super) const CLOCK: BusRange = PrimeCellClock::at(0x901_0000);

/// The registers of the power button of an aarch64 machine.
pub(super) const POWER_BUTTON: BusRange = PowerButton::at(0x902_0000);

/// Returns the slot of a device.
pub(super) fn slot(number: u8) -> Slot {
    Slot::new(number + 1).unwrap()
}

/// The host side of a serial port, a keyboard controller and other platform devices. All actions do
/// nothing.
#[derive(Debug)]
struct Nothing;

impl SerialPeer for Nothing {
    fn take(&self, _byte: u8) {}

    fn has_room(&self) {}
}

impl InterruptLine for Nothing {
    fn raise(&self) {}
}

impl PanicListener for Nothing {
    fn guest_panicked(&self) {}
}

impl PowerSwitch for Nothing {
    fn turn_off(&self) {}
}

impl RemovalObserver for Nothing {
    fn vcpu_released(&self) {}
}

impl EjectObserver for Nothing {
    fn device_ejected(&self) {}
}

impl ResetLine for Nothing {
    fn reset(&self) {}
}

/// All devices that a guest can access, without a hypervisor.
pub(super) struct Board {
    /// The I/O ports.
    pub(super) ports: Bus,
    /// The addresses outside of the RAM.
    pub(super) addresses: Bus,
    /// The PCI bus.
    pci: Arc<PciBus>,
    /// The shadow copy of the configuration spaces, which the guest reads.
    shown_memory: Arc<ShownMemory>,
    /// The resources that the PCI devices share.
    pub(super) host: TransportHost,
    /// The doorbells of all devices.
    pub(super) doorbells: Arc<Doorbells>,
    /// The serial port.
    pub(super) serial: Arc<Serial>,
    /// The power button of an aarch64 machine.
    pub(super) power_button: Arc<PowerButton>,
    /// The hotplug registers of the PCI slots.
    pub(super) slot_controller: Arc<SlotController>,
    /// The hotplug registers of the vCPUs.
    pub(super) processor_controller: Arc<ProcessorController>,
    /// The interrupt controller.
    interrupt_controller: InterruptController,
    /// The hypervisor, which records the interrupts of the devices.
    hypervisor: Arc<RecordingController>,
    /// The number of interrupts that the guest has received.
    interrupt_count: Cell<usize>,
    /// The worker of the devices.
    worker: Arc<Worker>,
    /// The PCI devices.
    devices: Vec<(Arc<dyn Device>, Arc<PciTransport>)>,
    /// The driver side of the queue of each initialised device.
    drivers: BTreeMap<u8, Driver>,
}

impl Board {
    /// Returns a board with this RAM and two PCI devices.
    pub(super) fn new(memory: GuestMemory) -> Self {
        let doorbells = Arc::new(Doorbells::default());
        let hypervisor = Arc::new(RecordingController::default());
        let host = TransportHost {
            memory,
            doorbells: Some(doorbells.clone()),
            interrupts: InterruptRouter::new(hypervisor.clone()),
            bar_width: BarWidth::Bits64,
            waiting: Arc::new(WaitingDevices::new(Arc::new(Event::new().unwrap()))),
        };
        let shown_memory = Arc::new(ShownMemory::default());
        let pci = Arc::new(PciBus::new(Some(shown_memory.clone())));
        let nothing = SerialState::default();
        let serial = Serial::new(nothing, Box::new(Nothing), Box::new(Nothing));
        let addresses = Bus::default();
        let interrupt_controller = InterruptController::new(&host.interrupts, &addresses);
        let mut board = Self {
            ports: Bus::default(),
            addresses,
            pci: Arc::clone(&pci),
            shown_memory,
            host,
            doorbells,
            serial: Arc::new(serial),
            power_button: Arc::new(PowerButton::new(
                PowerButtonState::default(),
                Box::new(Nothing),
            )),
            slot_controller: Arc::new(SlotController::new(
                SlotControllerState::default(),
                Box::new(Nothing),
                Box::new(Nothing),
            )),
            processor_controller: Arc::new(ProcessorController::new(
                ProcessorControllerState::at_boot(1, VCPU_COUNT),
                Box::new(Nothing),
                Box::new(Nothing),
            )),
            interrupt_controller,
            hypervisor,
            interrupt_count: Cell::new(0),
            worker: Arc::new(Worker::stepped().unwrap()),
            devices: Vec::new(),
            drivers: BTreeMap::new(),
        };
        let serial = Arc::clone(&board.serial);
        let ports: [(BusRange, Arc<dyn BusDevice>); 9] = [
            (Serial::PORTS, serial),
            (
                KeyboardController::PORTS,
                Arc::new(KeyboardController::new(Box::new(Nothing))),
            ),
            (Clock::PORTS, Arc::new(Clock::default())),
            (
                PowerControl::PORTS,
                Arc::new(PowerControl::new(Box::new(Nothing))),
            ),
            (
                PanicDevice::PORTS,
                Arc::new(PanicDevice::new(Box::new(Nothing), false)),
            ),
            (SlotController::PORTS, board.slot_controller.clone()),
            (
                ProcessorController::at(ProcessorController::FIRST_PORT, VCPU_COUNT),
                board.processor_controller.clone(),
            ),
            (
                ConfigurationPorts::PORTS,
                Arc::new(ConfigurationPorts::new(Arc::clone(&pci), 0)),
            ),
            (AcpiTimer::PORTS, Arc::new(AcpiTimer::start())),
        ];
        for (range, device) in ports {
            board.ports.insert(range, device).unwrap();
        }
        let addresses: [(BusRange, Arc<dyn BusDevice>); 4] = [
            (CLOCK, Arc::new(PrimeCellClock::default())),
            (POWER_BUTTON, board.power_button.clone()),
            (
                ConfigurationMemory::ADDRESSES,
                Arc::new(ConfigurationMemory(Arc::clone(&pci))),
            ),
            (PciBus::BAR_ADDRESSES, Arc::new(BarWindow::below_4_gib(pci))),
        ];
        for (range, device) in addresses {
            board.addresses.insert(range, device).unwrap();
        }
        for number in 0..DEVICE_COUNT {
            let device: Arc<dyn Device> = Arc::new(Entropy::new(Arc::clone(&board.worker)));
            let state = PciTransportState::new(&*device);
            board.add(number, device, &state);
        }
        board
    }

    /// Adds a device with this state to its slot.
    fn add(&mut self, number: u8, device: Arc<dyn Device>, state: &PciTransportState) {
        let slot = slot(number);
        let transport = PausedTransport::new(&self.host, Arc::clone(&device), slot, state);
        let transport = transport.unwrap().resume();
        self.pci.insert(slot, transport.clone()).unwrap();
        self.devices.push((device, transport));
    }

    /// Writes to a register of a device through the initial address of its BAR.
    fn write_register(&self, device: u8, offset: u64, bytes: &[u8]) {
        let address = slot(device).first_bar(BAR_SIZE).start + offset;
        self.doorbells.ring(address);
        self.addresses.write(address, bytes);
    }

    /// Initialises a device with a new queue, in the order of the specification.
    pub(super) fn set_up(&mut self, device: u8, queue_size: u16, features: u32) {
        let configuration = ConfigurationMemory::ADDRESSES.start;
        let command = configuration + (u64::from(slot(device).number()) << 15) + 4;
        // Enables memory accesses and bus mastering.
        self.addresses.write(command, &6_u16.to_le_bytes());

        let queue = GuestAddress::new(0x1000 + u64::from(device) * 0x4000);
        let zeros = [0; 0x4000];
        self.host.memory.write_bytes(queue, &zeros).unwrap();
        let driver = Driver::new(&self.host.memory, queue, queue_size);
        let layout = driver.queue_state(false).layout;
        let set_status = |status: u8| {
            self.write_register(device, 20, &[status]);
            self.settle();
        };
        set_status(0);
        set_status(3);
        for (half, features) in [(0_u32, features), (1, 1)] {
            self.write_register(device, 8, &half.to_le_bytes());
            self.write_register(device, 12, &features.to_le_bytes());
        }
        set_status(11);
        self.write_register(device, 22, &0_u16.to_le_bytes());
        self.write_register(device, 24, &queue_size.to_le_bytes());
        self.write_register(device, 26, &0_u16.to_le_bytes());
        for (offset, address) in [
            (32, layout.descriptors),
            (40, layout.available),
            (48, layout.used),
        ] {
            self.write_register(device, offset, &address.as_u64().to_le_bytes());
        }
        self.write_register(device, 28, &1_u16.to_le_bytes());
        set_status(15);
        self.drivers.insert(device, driver);
    }

    /// Enables the interrupts of a device, and sets the message of the first one.
    pub(super) fn enable_interrupts(&self, device: u8) {
        /// The identifier of the MSI-X capability.
        const MSIX: u8 = 0x11;
        let configuration =
            ConfigurationMemory::ADDRESSES.start + (u64::from(slot(device).number()) << 15);
        let read = |offset: u8| {
            let mut byte = [0];
            self.addresses
                .read(configuration + u64::from(offset), &mut byte);
            byte[0]
        };
        // The address, the data, and the mask of the vector, at the start of the table.
        let message = [0xfee0_0000_u32, 0, 0x41, 0].map(u32::to_le_bytes);
        for (offset, bytes) in (0x8000..).step_by(4).zip(message) {
            self.write_register(device, offset, &bytes);
        }
        let mut capability = read(0x34);
        while capability != 0 && read(capability) != MSIX {
            capability = read(capability + 1);
        }
        let control = configuration + u64::from(capability) + 2;
        self.addresses.write(control, &0x8000_u16.to_le_bytes());
    }

    /// Makes a chain with one buffer available to an initialised device.
    pub(super) fn add_chain(&mut self, device: u8, room: u16) {
        let Some(driver) = self.drivers.get_mut(&device) else {
            return;
        };
        let buffer = Buffer {
            address: GuestAddress::new(0x1_0000),
            size: ByteSize::from_bytes(room.into()),
        };
        driver.add(&[], &[buffer]).unwrap();
        self.write_register(device, 0x3000, &0_u16.to_le_bytes());
    }

    /// Returns the registers that a restore must preserve, as a guest reads them.
    fn view(&self) -> Vec<u8> {
        let mut view = Vec::new();
        let mut look = |address: u64| {
            let mut bytes = [0; 4];
            self.addresses.read(address, &mut bytes);
            view.extend(bytes);
        };
        InterruptController::preserved_registers().for_each(&mut look);
        for number in 0..DEVICE_COUNT {
            let slot = u64::from(slot(number).number());
            let configuration = ConfigurationMemory::ADDRESSES.start + (slot << 15);
            (0..64).for_each(|register| look(configuration + register * 4));
        }
        for (_, transport) in &self.devices {
            // The registers of every device, and the MSI-X tables.
            for offset in (0..56).chain(0x8000..0x8020).step_by(4) {
                let mut bytes = [0; 4];
                transport.read_bar(0, offset, &mut bytes);
                view.extend(bytes);
            }
        }
        view
    }

    /// Checks that the shadow copy of the configuration spaces matches the devices.
    pub(super) fn check_shown_memory(&self) {
        for (number, (_, transport)) in (0..).zip(&self.devices) {
            let offset = u64::from(slot(number).number()) << 15;
            let start = GuestAddress::new(ConfigurationMemory::ADDRESSES.start + offset);
            let shown = self.shown_memory.read(start, 4096);
            // A removed shadow copy does not return.
            if let Some(shown) = shown {
                assert!(!transport.has_live_configuration());
                let mut space = vec![0; shown.len()];
                transport.read_configuration(0, &mut space);
                assert!(shown == space, "the shadow configuration space is stale");
            }
        }
    }

    /// Runs the worker until it is idle.
    pub(super) fn settle(&self) {
        let is_settled = (0..MAX_TURNS).any(|_| self.worker.step(Duration::ZERO) == Step::Idle);
        assert!(is_settled, "a device does not become idle");
        // The records would otherwise grow without a limit.
        let new = self.hypervisor.take_interrupts().len() + self.hypervisor.take_pins().len();
        self.interrupt_count.set(self.interrupt_count.get() + new);
    }

    /// Saves the PCI devices and the interrupt controller, and replaces them by restored ones. The
    /// guest cannot detect this.
    pub(super) fn restore(&mut self) {
        // A pending reset completes once the device releases its queues.
        self.settle();
        let before = self.view();
        for (number, (device, transport)) in (0..).zip(std::mem::take(&mut self.devices)) {
            let pausing = transport.pause();
            self.settle();
            let paused = pausing.wait(Duration::ZERO).unwrap();
            let state = paused.state();
            self.pci.remove(slot(number));
            drop((transport, paused));
            let text = serde_json::to_vec(&state).unwrap();
            let state: PciTransportState = serde_json::from_slice(&text).unwrap();
            self.add(number, device, &state);
        }
        self.interrupt_controller
            .restore(&self.host.interrupts, &self.addresses);
        self.settle();
        assert_eq!(self.view(), before);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kept_memory::KeptMemory;

    /// Detects a target whose devices never send an interrupt.
    #[test]
    fn a_device_interrupts_the_guest_once_interrupts_are_enabled() {
        let board = &mut Board::new(KeptMemory::new(RAM).clone());
        board.set_up(1, 4, 0);
        for (is_enabled, count) in [(false, 0), (true, 1)] {
            if is_enabled {
                board.enable_interrupts(1);
            }
            board.add_chain(1, 8);
            board.settle();
            assert_eq!(board.interrupt_count.get(), count);
        }
    }
}
