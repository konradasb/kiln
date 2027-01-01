//! All registers that a guest can access.

use arbitrary::Arbitrary;
use kiln_bus::Bus;
use kiln_devices::{
    AcpiTimer, Clock, KeyboardController, PanicDevice, PowerControl, ProcessorController, Serial,
    SlotController,
};
use kiln_pci::{ConfigurationMemory, ConfigurationPorts};
use kiln_units::GuestAddress;

mod board;
mod doorbells;
mod interrupt_controller;

use crate::kept_memory::KeptMemory;
use board::{BAR_SIZE, Board, CLOCK, DEVICE_COUNT, POWER_BUTTON, RAM, VCPU_COUNT, slot};

/// An action of a guest or its host.
#[derive(Arbitrary, Debug)]
enum Action {
    /// Accesses an I/O port.
    Port {
        /// The device.
        device: PortDevice,
        /// The offset from the first port of the device.
        offset: u8,
        /// The access.
        access: Access,
    },
    /// Accesses an address outside of the RAM.
    Memory {
        /// The device.
        device: MemoryDevice,
        /// The offset from the first address of the device.
        offset: u16,
        /// The access.
        access: Access,
    },
    /// Writes to RAM, which contains the queues.
    Ram {
        /// The address.
        address: u16,
        /// The bytes.
        bytes: [u8; 8],
    },
    /// Initialises a PCI device as a driver does, if its BAR is at the initial address.
    SetUp {
        /// The device. The highest bit enables its interrupts.
        device: u8,
        /// The queue size, as a power of two.
        queue_size: u8,
        /// The optional features that the driver accepts.
        features: u32,
    },
    /// Makes a chain with one buffer available to a device.
    AddChain {
        /// The device.
        device: u8,
        /// The size of the buffer.
        room: u16,
    },
    /// Presses the power button.
    PressPowerButton,
    /// Sends host input to the serial port.
    Receive(Vec<u8>),
    /// Saves the interrupt controller and the devices, and restores them in new ones.
    Restore,
    /// Reports a new device in a slot, and requests its removal.
    ReportSlot(u8),
    /// Requests a number of vCPUs, minus one.
    RequestVcpus(u8),
}

/// The position of an I/O port.
#[derive(Arbitrary, Clone, Copy, Debug)]
enum PortDevice {
    /// The serial port.
    Serial,
    /// The keyboard controller.
    KeyboardController,
    /// The RTC.
    Clock,
    /// The power control registers.
    PowerControl,
    /// The pvpanic register.
    PanicDevice,
    /// An arbitrary port.
    Any(u16),
    /// The hotplug registers of the PCI slots.
    SlotController,
    /// The hotplug registers of the vCPUs.
    ProcessorController,
    /// The PCI configuration ports.
    ConfigurationPorts,
    /// The ACPI timer.
    AcpiTimer,
}

/// The position of an address.
#[derive(Arbitrary, Clone, Copy, Debug)]
enum MemoryDevice {
    /// The interrupt controller.
    InterruptController,
    /// The real-time clock of an aarch64 machine.
    Clock,
    /// The power button of an aarch64 machine.
    PowerButton,
    /// The configuration space of the device in a slot.
    Configuration(u8),
    /// The initial address of the BAR of the device in a slot.
    Bar(u8),
    /// An arbitrary address.
    Any(u64),
}

/// An access to a register.
#[derive(Arbitrary, Clone, Copy, Debug)]
struct Access {
    /// The width in bytes, as a power of two.
    width: u8,
    /// The written value, or `None` for a read.
    value: Option<u64>,
}

/// Accesses arbitrary ports and addresses with any width. Initialised queues are served, and the
/// devices are saved and restored at arbitrary times. The shadow copy of the configuration spaces,
/// which the guest reads, must match the devices.
pub fn registers(data: &[u8]) {
    let Some(actions) = crate::input::<Vec<Action>>(data) else {
        return;
    };
    let memory = KeptMemory::new(RAM);
    let mut board = Board::new(memory.clone());
    for action in actions {
        match action {
            Action::Port {
                device,
                offset,
                access,
            } => {
                let address = device.start() + u64::from(offset);
                access.make(&board.ports, address);
            }
            Action::Memory {
                device,
                offset,
                access,
            } => {
                let address = device.start().wrapping_add(offset.into());
                if access.value.is_some() {
                    board.doorbells.ring(address);
                }
                access.make(&board.addresses, address);
            }
            Action::Ram { address, bytes } => {
                let address = GuestAddress::new(address.into());
                board.host.memory.write_bytes(address, &bytes).unwrap();
            }
            Action::SetUp {
                device,
                queue_size,
                features,
            } => {
                let number = device % DEVICE_COUNT;
                board.set_up(number, 1 << (queue_size % 9), features);
                if device >= 0x80 {
                    board.enable_interrupts(number);
                }
            }
            Action::AddChain { device, room } => board.add_chain(device % DEVICE_COUNT, room),
            Action::PressPowerButton => board.power_button.press(),
            Action::Receive(bytes) => {
                board.serial.receive(&bytes);
            }
            Action::Restore => board.restore(),
            Action::ReportSlot(slot) => {
                board.slot_controller.report_insertion(slot);
                board.slot_controller.request_removal(slot);
            }
            Action::RequestVcpus(number) => {
                let count = u32::from(number) % VCPU_COUNT + 1;
                board
                    .processor_controller
                    .request(count.try_into().unwrap());
            }
        }
        board.settle();
        board.check_shown_memory();
        assert!(board.processor_controller.is_usable(0));
    }
}

impl PortDevice {
    /// Returns the first port of the device.
    fn start(self) -> u64 {
        match self {
            Self::Serial => Serial::PORTS.start,
            Self::KeyboardController => KeyboardController::PORTS.start,
            Self::Clock => Clock::PORTS.start,
            Self::PowerControl => PowerControl::PORTS.start,
            Self::PanicDevice => PanicDevice::PORTS.start,
            Self::Any(port) => port.into(),
            Self::SlotController => SlotController::PORTS.start,
            Self::ProcessorController => ProcessorController::FIRST_PORT,
            Self::ConfigurationPorts => ConfigurationPorts::PORTS.start,
            Self::AcpiTimer => AcpiTimer::PORTS.start,
        }
    }
}

impl MemoryDevice {
    /// Returns the first address of the device.
    fn start(self) -> u64 {
        match self {
            Self::InterruptController => interrupt_controller::START,
            Self::Clock => CLOCK.start,
            Self::PowerButton => POWER_BUTTON.start,
            Self::Configuration(number) => {
                let slot = u64::from(number % (DEVICE_COUNT + 2));
                ConfigurationMemory::ADDRESSES.start + (slot << 15)
            }
            Self::Bar(number) => slot(number % DEVICE_COUNT).first_bar(BAR_SIZE).start,
            Self::Any(address) => address,
        }
    }
}

impl Access {
    /// Performs the access.
    fn make(self, bus: &Bus, address: u64) {
        let width = 1 << (self.width % 4);
        let mut bytes = self.value.unwrap_or(0).to_le_bytes();
        let bytes = &mut bytes[..width];
        match self.value {
            Some(_) => bus.write(address, bytes),
            None => bus.read(address, bytes),
        }
    }
}
