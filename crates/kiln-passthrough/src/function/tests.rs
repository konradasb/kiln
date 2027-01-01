//! Tests of a function on the bus, by what the driver in a guest does.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

use kiln_bus::{BusDevice, BusRange};
use kiln_hypervisor::{HypervisorError, InterruptMessage};
use kiln_interrupts::{InterruptError, LevelInterruptController, LevelSource, RecordingController};
use kiln_pci::{BarWindow, ConfigurationMemory, PciBus};

use super::*;
use crate::host_function::InterruptKind;
use crate::model::Model;

/// The registers that are mapped into the guest.
#[derive(Debug, Default)]
struct Mapped {
    /// The sizes of the registers by address.
    sizes: Mutex<BTreeMap<u64, u64>>,
    /// Whether the hypervisor refuses to remove registers.
    refuses_removal: AtomicBool,
}

impl DeviceMemoryController for Mapped {
    fn add_device_memory(
        &self,
        start: GuestAddress,
        memory: &Arc<DeviceMemory>,
    ) -> Result<(), HypervisorError> {
        let size = memory.size().as_u64();
        let previous = self.sizes.lock().unwrap().insert(start.as_u64(), size);
        assert_eq!(previous, None);
        Ok(())
    }

    fn remove_device_memory(&self, start: GuestAddress) -> Result<(), HypervisorError> {
        if self.refuses_removal.load(Ordering::Relaxed) {
            return Err(HypervisorError::Refused {
                action: "remove memory",
                source: std::io::ErrorKind::OutOfMemory.into(),
            });
        }
        let previous = self.sizes.lock().unwrap().remove(&start.as_u64());
        assert!(previous.is_some());
        Ok(())
    }
}

/// An interrupt controller, whose lines have at most one device each.
#[derive(Debug, Default)]
struct Lines(Mutex<BTreeMap<u32, Arc<dyn LevelSource>>>);

impl Lines {
    /// Returns the device of the only line in use.
    fn source(&self) -> Arc<dyn LevelSource> {
        Arc::clone(&self.0.lock().unwrap()[&19])
    }
}

impl LevelInterruptController for Lines {
    fn add_source(&self, line: u32, source: &Arc<dyn LevelSource>) -> Result<(), InterruptError> {
        self.0.lock().unwrap().insert(line, Arc::clone(source));
        Ok(())
    }

    fn end_interrupt(&self, _vector: u8) {
        self.source().unmask();
    }
}

/// A guest with a passed-through network card.
struct Guest {
    model: Arc<Model>,
    mapped: Arc<Mapped>,
    controller: Arc<Lines>,
    interrupts: Arc<RecordingController>,
    function: Arc<PassedThroughFunction>,
    bus: Arc<PciBus>,
    space: BarSpace,
}

/// The address range for the initial addresses.
const SPACE: BusRange = BusRange {
    start: 0xc200_0000,
    size: 0x1e00_0000,
};

impl Guest {
    fn new(model: Model) -> Self {
        let model = Arc::new(model);
        let mapped = Arc::new(Mapped::default());
        let interrupts = Arc::new(RecordingController::default());
        let controller = Arc::new(Lines::default());
        let side = GuestSide {
            memory: mapped.clone(),
            interrupts: InterruptRouter::new(interrupts.clone()),
            bar_width: BarWidth::Bits64,
            pin: Some(PinConnection {
                controller: controller.clone(),
                line: 19,
            }),
        };
        let mut space = BarSpace::new(SPACE, None);
        let slot = Slot::new(3).unwrap();
        let address = "01:00.0".parse().unwrap();
        let function =
            PassedThroughFunction::new(address, model.clone(), slot, &side, &mut space).unwrap();
        let function = Arc::new(function);
        let bus = Arc::new(PciBus::new(None));
        bus.insert(slot, function.clone()).unwrap();
        Self {
            model,
            mapped,
            controller,
            interrupts,
            function,
            bus,
            space,
        }
    }

    /// Writes to the configuration space.
    fn configure(&self, offset: u64, data: &[u8]) {
        ConfigurationMemory(Arc::clone(&self.bus)).write((3 << 15) + offset, data);
    }

    /// Writes to memory.
    fn write(&self, address: u64, value: u32) {
        let offset = address - PciBus::BAR_ADDRESSES.start;
        BarWindow::below_4_gib(Arc::clone(&self.bus)).write(offset, &value.to_le_bytes());
    }

    /// Reads from memory.
    fn read(&self, address: u64) -> u32 {
        let mut data = [0xff; 4];
        let offset = address - PciBus::BAR_ADDRESSES.start;
        BarWindow::below_4_gib(Arc::clone(&self.bus)).read(offset, &mut data);
        u32::from_le_bytes(data)
    }

    /// Returns the mapped registers.
    fn mapped(&self) -> Vec<(u64, u64)> {
        let mapped = self.mapped.sizes.lock().unwrap();
        mapped.iter().map(|(start, size)| (*start, *size)).collect()
    }
}

/// The initial address of BAR 2, and that of BAR 4.
const REGISTERS: u64 = 0xc200_0000;
const TABLE: u64 = 0xc201_0000;

#[test]
fn registers_are_mapped_while_the_guest_can_access_them() {
    let guest = Guest::new(Model::network_card());
    assert_eq!(guest.mapped(), []);
    guest.configure(4, &[0x06, 0x00]);
    // The page with the MSI-X table is not mapped.
    let all = [(REGISTERS, 0x1_0000), (TABLE + 0x1000, 0x3000)];
    assert_eq!(guest.mapped(), all);
    guest.configure(4, &[0x04, 0x00]);
    assert_eq!(guest.mapped(), []);
    guest.configure(4, &[0x06, 0x00]);
    assert_eq!(guest.mapped(), all);
    // Two BARs exchange their places while they are enabled.
    guest.configure(0x18, &0xd000_0000_u32.to_le_bytes());
    assert_eq!(
        guest.mapped(),
        [(TABLE + 0x1000, 0x3000), (0xd000_0000, 0x1_0000)]
    );
    // Other registers in the page of the table are those of the function.
    guest.write(TABLE + 0xc00, 0x1234_5678);
    assert_eq!(guest.read(TABLE + 0xc00), 0x1234_5678);
    guest.bus.remove(Slot::new(3).unwrap()).unwrap();
    assert_eq!(guest.mapped(), []);
}

#[test]
fn registers_that_cannot_be_unmapped_are_unmapped_later() {
    let guest = Guest::new(Model::network_card());
    guest.configure(4, &[0x06, 0x00]);
    let all = guest.mapped();
    let refuse = |refuses| {
        let refuses_removal = &guest.mapped.refuses_removal;
        refuses_removal.store(refuses, Ordering::Relaxed);
    };
    refuse(true);
    guest.configure(4, &[0x04, 0x00]);
    // The registers are not mapped a second time, neither there nor at another address.
    guest.configure(4, &[0x06, 0x00]);
    guest.configure(0x18, &0xd000_0000_u32.to_le_bytes());
    assert_eq!(guest.mapped(), all);
    refuse(false);
    guest.configure(4, &[0x04, 0x00]);
    assert_eq!(guest.mapped(), []);
    guest.configure(4, &[0x06, 0x00]);
    assert_eq!(
        guest.mapped(),
        [(TABLE + 0x1000, 0x3000), (0xd000_0000, 0x1_0000)]
    );
}

#[test]
fn msix_interrupts_reach_the_guest() {
    let guest = Guest::new(Model::network_card());
    guest.configure(4, &[0x06, 0x00]);
    // The driver enables MSI-X with all vectors masked, and then writes the table.
    guest.configure(0xb2, &[0x00, 0xc0]);
    assert_eq!(guest.model.enabled_interrupts(), 32);
    for (offset, value) in [(0x10, 0xfee0_1000), (0x14, 0), (0x18, 0x41), (0x1c, 0)] {
        guest.write(TABLE + offset, value);
    }
    assert_eq!(guest.read(TABLE + 0x18), 0x41);
    let raise = |vector: usize| {
        let events = guest.model.events.lock().unwrap();
        events.as_ref().unwrap().1[vector].signal();
    };
    // An interrupt of a masked vector remains pending.
    raise(1);
    assert_eq!(guest.read(TABLE + 0x800), 1 << 1);
    guest.configure(0xb2, &[0x00, 0x80]);
    let message = InterruptMessage {
        address: 0xfee0_1000,
        data: 0x41,
        device_id: 3 << 3,
    };
    assert_eq!(guest.interrupts.take_interrupts(), [message]);
    raise(1);
    assert_eq!(guest.interrupts.take_interrupts(), [message]);
    guest.configure(0xb2, &[0x00, 0x00]);
    assert_eq!(guest.model.enabled_interrupts(), 0);
}

#[test]
fn an_msi_interrupt_reaches_the_guest() {
    let model = Model::network_card();
    model.space.lock().unwrap()[0x71] = 0xd0;
    let guest = Guest::new(model);
    guest.configure(0x54, &0xfee0_2000_u32.to_le_bytes());
    guest.configure(0x5c, &[0x52, 0x00]);
    assert_eq!(guest.model.enabled_interrupts(), 0);
    guest.configure(0x52, &[0x81, 0x00]);
    assert_eq!(guest.model.enabled_interrupts(), 1);
    guest.model.events.lock().unwrap().as_ref().unwrap().1[0].signal();
    let message = InterruptMessage {
        address: 0xfee0_2000,
        data: 0x52,
        device_id: 3 << 3,
    };
    assert_eq!(guest.interrupts.take_interrupts(), [message]);
}

/// The message of a level-triggered line with the vector 0x61.
const PIN_MESSAGE: InterruptMessage = InterruptMessage {
    address: 0xfee0_0000,
    data: 0x8061,
    device_id: 0,
};

#[test]
fn a_pin_interrupts_the_guest_until_it_enables_messages() {
    let guest = Guest::new(Model::network_card());
    let mut line_and_pin = [0; 2];
    ConfigurationMemory(Arc::clone(&guest.bus)).read((3 << 15) + 0x3c, &mut line_and_pin);
    assert_eq!(line_and_pin, [19, 1]);
    // The host signals nothing before the guest unmasks the line.
    assert_eq!(guest.model.enabled_interrupts(), 0);
    let pin = guest.controller.source();
    pin.set_message(Some(PIN_MESSAGE));
    let raise = || {
        let events = guest.model.events.lock().unwrap();
        let (kind, events) = events.as_ref().unwrap();
        assert_eq!(*kind, InterruptKind::Pin);
        events[0].signal();
    };
    raise();
    assert_eq!(guest.interrupts.take_interrupts(), [PIN_MESSAGE]);
    guest.controller.end_interrupt(0x61);
    assert_eq!(*guest.model.unmasked.lock().unwrap(), 1);
    // A masked line keeps the interrupt.
    pin.set_message(None);
    raise();
    assert_eq!(guest.interrupts.take_interrupts(), []);
    pin.set_message(Some(PIN_MESSAGE));
    assert_eq!(guest.interrupts.take_interrupts(), [PIN_MESSAGE]);
    // Messages replace the pin, which has no effect until the guest disables them.
    guest.configure(0xb2, &[0x00, 0x80]);
    assert_eq!(guest.model.enabled_interrupts(), 32);
    guest.controller.end_interrupt(0x61);
    assert_eq!(*guest.model.unmasked.lock().unwrap(), 1);
    guest.configure(0xb2, &[0x00, 0x00]);
    assert_eq!(guest.model.enabled_interrupts(), 1);
    guest.function.stop();
    assert_eq!(guest.model.enabled_interrupts(), 0);
}

#[test]
fn a_function_without_a_pin_has_no_line() {
    let model = Model::network_card();
    model.space.lock().unwrap()[0x3d] = 0;
    let guest = Guest::new(model);
    assert!(guest.controller.0.lock().unwrap().is_empty());
}

#[test]
fn a_stopped_function_is_reset_and_releases_its_addresses() {
    let mut guest = Guest::new(Model::network_card());
    guest.configure(4, &[0x06, 0x00]);
    guest.configure(0xb2, &[0x00, 0x80]);
    guest.function.stop();
    assert_eq!(guest.mapped(), []);
    assert_eq!(guest.model.enabled_interrupts(), 0);
    assert_eq!(*guest.model.resets.lock().unwrap(), 1);
    // The reset of the model changes no registers, like that of a function without a reset.
    assert_eq!(guest.model.register(4) & 0x04, 0);
    assert_eq!(
        guest.space.take(0x1_0000, BarWidth::Bits64),
        Some(TABLE + 0x1_0000)
    );
    guest.function.release_addresses(&mut guest.space);
    assert_eq!(
        guest.space.take(0x1_0000, BarWidth::Bits64),
        Some(REGISTERS)
    );
}

#[test]
fn a_range_loses_the_pages_of_a_table() {
    for (range, hole, remaining) in [
        (
            0..0x4000,
            0x1200..0x1300,
            vec![(0, 0x1000), (0x2000, 0x4000)],
        ),
        (0..0x1000, 0..0x10, vec![]),
        (0x2000..0x3000, 0..0x10, vec![(0x2000, 0x3000)]),
        (0..0x2000, 0x3000..0x3010, vec![(0, 0x2000)]),
    ] {
        let parts = without(&range, &hole).map(|part| (part.start, part.end));
        assert_eq!(parts.collect::<Vec<_>>(), remaining);
    }
}
