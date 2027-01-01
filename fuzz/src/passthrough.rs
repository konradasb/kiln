//! A PCI device of the host, which both the guest and the device itself can attack.

use std::fs::File;
use std::io;
use std::ops::Range;
use std::sync::Arc;

use arbitrary::{Arbitrary, Unstructured};
use kiln_bus::{Bus, BusDevice, BusRange};
use kiln_interrupts::{InterruptRouter, RecordingController};
use kiln_passthrough::{
    BarSpace, GuestSide, HostFunction, PassedThroughFunction, PassthroughError, PinConnection,
};
use kiln_pci::{BarRanges, BarWidth, BarWindow, ConfigurationMemory, Function, PciBus, Slot};

mod guest;
mod hardware;

use crate::Rest;
use crate::reached::reached;
use guest::{Line, MappedRegisters};
use hardware::{Description, Hardware};

/// The device, and the actions of its guest.
#[derive(Arbitrary, Debug)]
struct Input {
    /// The device.
    device: Description,
    /// Whether the BARs can have 64 bits.
    has_wide_bars: bool,
    /// Whether the guest has addresses for BARs above the RAM.
    has_high_space: bool,
    /// Whether the guest has lines for interrupt pins.
    has_pins: bool,
    /// The actions.
    actions: Rest<Action>,
}

/// An action of the guest or the device.
#[derive(Debug)]
enum Action {
    /// Accesses the configuration space.
    Configuration {
        /// The offset.
        offset: u16,
        /// The access.
        access: Access,
    },
    /// Writes the command register, which enables the BARs.
    Command(u8),
    /// Writes the control register of a capability, which enables the interrupts of MSI and MSI-X.
    Control {
        /// The index of the capability.
        capability: u8,
        /// The value.
        value: u16,
    },
    /// Accesses the registers behind a BAR, or the addresses after it.
    Bar {
        /// The BAR.
        bar: u8,
        /// The offset in the BAR.
        offset: u32,
        /// The access.
        access: Access,
    },
    /// Accesses any address.
    Memory {
        /// The address.
        address: u64,
        /// The access.
        access: Access,
    },
    /// Lets the device signal an interrupt.
    Signal(u16),
    /// Changes the message of the line for the pin, or masks it.
    SetLine(Option<u8>),
    /// Reports the end of the interrupt of the line.
    EndInterrupt,
    /// Reboots the guest, which gets the device again.
    Reboot,
}

impl Arbitrary<'_> for Action {
    /// Chooses an action with one byte. The derived implementation takes four, and libFuzzer then
    /// needs much longer for a sequence of useful actions.
    fn arbitrary(input: &mut Unstructured<'_>) -> arbitrary::Result<Self> {
        Ok(match input.int_in_range(0..=15)? {
            0 | 1 => Self::Configuration {
                offset: input.arbitrary()?,
                access: input.arbitrary()?,
            },
            2 => Self::Command(input.arbitrary()?),
            3 | 4 => Self::Control {
                capability: input.arbitrary()?,
                value: input.arbitrary()?,
            },
            5..=8 => Self::Bar {
                bar: input.arbitrary()?,
                // The tables of MSI-X and the directly accessible pages are at the start.
                offset: input.arbitrary::<u16>()?.into(),
                access: input.arbitrary()?,
            },
            9 => Self::Bar {
                bar: input.arbitrary()?,
                offset: input.arbitrary()?,
                access: input.arbitrary()?,
            },
            10 => Self::Memory {
                address: input.arbitrary()?,
                access: input.arbitrary()?,
            },
            11 | 12 => Self::Signal(input.arbitrary()?),
            13 => Self::SetLine(input.arbitrary()?),
            14 => Self::EndInterrupt,
            _ => Self::Reboot,
        })
    }
}

/// An access to a register.
#[derive(Arbitrary, Clone, Copy, Debug)]
struct Access {
    /// The width in bytes, as a power of two.
    width: u8,
    /// The written value, or `None` for a read.
    value: Option<u64>,
}

impl Access {
    /// Performs the access on a bus.
    fn make_on(self, bus: &Bus, address: u64) {
        let width = 1 << (self.width % 4);
        let mut bytes = self.value.unwrap_or(0).to_le_bytes();
        let bytes = &mut bytes[..width];
        match self.value {
            Some(_) => bus.write(address, bytes),
            None => bus.read(address, bytes),
        }
    }
}

/// The addresses for the BARs below 4 GiB, as in a VM.
const LOW_SPACE: BusRange = BusRange {
    start: 0xc200_0000,
    size: 0x1e00_0000,
};

/// The addresses for the BARs above the RAM, as in a VM with physical addresses of 39 bits.
const HIGH_SPACE: BusRange = BusRange {
    start: 1 << 38,
    size: 1 << 38,
};

/// A guest with the device.
struct Guest {
    /// The device.
    hardware: Arc<Hardware>,
    /// The registers that are mapped into the guest.
    mapped: Arc<MappedRegisters>,
    /// The line for the pin.
    line: Arc<Line>,
    /// The interrupts.
    interrupts: Arc<RecordingController>,
    /// The other parts of the VM.
    side: GuestSide,
    /// The slot of the device.
    slot: Slot,
    /// The PCI bus.
    bus: Arc<PciBus>,
    /// The memory bus with the windows for BARs.
    memory: Bus,
    /// The free addresses.
    space: BarSpace,
    /// The device on the bus.
    function: Arc<PassedThroughFunction>,
    /// The initial BARs, after they are enabled.
    initial_bars: BarRanges,
}

impl Guest {
    /// Creates a guest with a device, or returns the reason why the device is refused.
    fn new(input: &Input) -> Result<Self, PassthroughError> {
        let mapped = Arc::new(MappedRegisters::default());
        let hardware = Arc::new(Hardware::new(&input.device, &mapped));
        let interrupts = Arc::new(RecordingController::default());
        let line = Arc::new(Line::default());
        let side = GuestSide {
            memory: mapped.clone(),
            interrupts: InterruptRouter::new(interrupts.clone()),
            bar_width: if input.has_wide_bars {
                BarWidth::Bits64
            } else {
                BarWidth::Bits32
            },
            pin: input.has_pins.then(|| PinConnection {
                controller: line.clone(),
                line: 19,
            }),
        };
        let slot = Slot::new(3).unwrap();
        let mut space = BarSpace::new(LOW_SPACE, input.has_high_space.then_some(HIGH_SPACE));
        let function = connect(&hardware, slot, &side, &mut space)?;
        let bus = Arc::new(PciBus::new(None));
        let memory = Bus::default();
        let low = BarWindow::below_4_gib(Arc::clone(&bus));
        memory.insert(PciBus::BAR_ADDRESSES, Arc::new(low)).unwrap();
        memory
            .insert(
                ConfigurationMemory::ADDRESSES,
                Arc::new(ConfigurationMemory(Arc::clone(&bus))),
            )
            .unwrap();
        if input.has_high_space {
            let high = BarWindow::above_ram(Arc::clone(&bus), HIGH_SPACE);
            memory.insert(HIGH_SPACE, Arc::new(high)).unwrap();
        }
        bus.insert(slot, function.clone()).unwrap();
        let mut guest = Self {
            hardware,
            mapped,
            line,
            interrupts,
            side,
            slot,
            bus,
            memory,
            space,
            function,
            initial_bars: BarRanges::default(),
        };
        guest.initial_bars = guest.enabled_bars();
        Ok(guest)
    }

    /// Enables the BARs, and returns their addresses.
    fn enabled_bars(&self) -> BarRanges {
        self.configure(4, &[0x06, 0]);
        self.function.bars()
    }

    /// Writes to the configuration space.
    fn configure(&self, offset: u64, data: &[u8]) {
        ConfigurationMemory(Arc::clone(&self.bus)).write(self.configuration(offset), data);
    }

    /// Returns the position of a register in the configuration spaces of the bus.
    fn configuration(&self, offset: u64) -> u64 {
        (u64::from(self.slot.number()) << 15) + offset
    }

    /// Performs an action.
    fn act(&mut self, action: &Action) {
        match *action {
            Action::Configuration { offset, access } => {
                let offset = self.configuration(u64::from(offset % 0x1000));
                let address = ConfigurationMemory::ADDRESSES.start + offset;
                access.make_on(&self.memory, address);
            }
            Action::Command(value) => self.configure(4, &[value]),
            Action::Control { capability, value } => {
                let offset = hardware::control_register(capability);
                self.configure(offset, &value.to_le_bytes());
            }
            Action::Bar {
                bar,
                offset,
                access,
            } => {
                let bars = self.function.bars();
                let bar = bars[usize::from(bar) % bars.len()];
                let address = bar.and_then(|bar| bar.start.checked_add(offset.into()));
                if let Some(address) = address {
                    access.make_on(&self.memory, address);
                }
            }
            Action::Memory { address, access } => access.make_on(&self.memory, address),
            Action::Signal(vector) => self.hardware.signal(vector.into()),
            Action::SetLine(vector) => self.line.set_message(vector),
            Action::EndInterrupt => self.line.unmask(),
            Action::Reboot => self.reboot(),
        }
        let _ = self.interrupts.take_interrupts();
    }

    /// Takes the device from the guest, and gives it to the next one in the same VM. The reset
    /// gives the device its original state, so the next guest must see the same device.
    fn reboot(&mut self) {
        self.function.stop();
        self.mapped.expect_none();
        drop(self.bus.remove(self.slot));
        self.function.release_addresses(&mut self.space);
        self.function = connect(&self.hardware, self.slot, &self.side, &mut self.space).unwrap();
        self.bus.insert(self.slot, self.function.clone()).unwrap();
        assert_eq!(self.enabled_bars(), self.initial_bars);
        if self.initial_bars.iter().any(Option::is_some) {
            reached("a reboot with BARs");
        }
    }
}

/// Prepares the device for a guest.
fn connect(
    hardware: &Arc<Hardware>,
    slot: Slot,
    side: &GuestSide,
    space: &mut BarSpace,
) -> Result<Arc<PassedThroughFunction>, PassthroughError> {
    let address = "0000:01:00.0".parse().unwrap();
    let host: Arc<dyn HostFunction> = hardware.clone();
    PassedThroughFunction::new(address, host, slot, side, space).map(Arc::new)
}

/// Gives a guest a device with an arbitrary configuration space and arbitrary BARs, and lets the
/// guest access all of its registers. The host must never see a write to a register that Kiln
/// provides, and the guest must have no mapping of registers that the device has disabled.
pub fn passthrough(data: &[u8]) {
    let Some(input) = crate::input::<Input>(data) else {
        return;
    };
    // A refusal is a valid result.
    let Ok(mut guest) = Guest::new(&input) else {
        return;
    };
    reached("a device in a guest");
    for action in &input.actions.0 {
        guest.act(action);
    }
    let mapped = guest.mapped.clone();
    drop(guest);
    mapped.expect_none();
}

/// Returns a mapping of the registers in a range of a file.
fn map(file: &File, range: &Range<u64>) -> io::Result<kiln_memory::DeviceMemory> {
    use std::os::fd::AsFd;
    let size = kiln_units::ByteSize::from_bytes(range.end - range.start);
    kiln_memory::DeviceMemory::map(file.as_fd(), range.start, size)
}
