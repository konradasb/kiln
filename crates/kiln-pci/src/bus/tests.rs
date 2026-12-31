//! Tests of the bus, by what a guest does to find devices and to place them.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use kiln_bus::BusDevice;
use proptest::prelude::*;

use super::*;
use crate::{BarWidth, Configuration, ConfigurationPorts, Identity, ShownMemory};

/// A register that makes the configuration space of a [`Numbered`] live.
const MAKE_LIVE: u64 = 0x80;

/// A function whose registers all read as its number.
#[derive(Debug)]
struct Numbered {
    configuration: Mutex<Configuration>,
    number: u8,
    has_live_configuration: AtomicBool,
}

impl Numbered {
    fn new(slot: Slot) -> Arc<Self> {
        let mut configuration = Configuration::new(&Identity {
            vendor: 0x1af4,
            device: 0x1040 + u16::from(slot.number()),
            ..Identity::default()
        });
        configuration.add_bar(slot.first_bar(0x1000), BarWidth::Bits64);
        Arc::new(Self {
            configuration: Mutex::new(configuration),
            number: slot.number(),
            has_live_configuration: AtomicBool::new(false),
        })
    }
}

impl Function for Numbered {
    fn read_configuration(&self, offset: usize, data: &mut [u8]) {
        self.configuration.lock().unwrap().read(offset, data);
    }

    fn write_configuration(&self, offset: usize, data: &[u8]) {
        if u64::try_from(offset) == Ok(MAKE_LIVE) {
            self.has_live_configuration.store(true, Ordering::Relaxed);
        }
        self.configuration.lock().unwrap().write(offset, data);
    }

    fn has_live_configuration(&self) -> bool {
        self.has_live_configuration.load(Ordering::Relaxed)
    }

    fn bars(&self) -> BarRanges {
        let mut bars = [None; BAR_COUNT];
        bars[0] = self.configuration.lock().unwrap().bar();
        bars
    }

    fn read_bar(&self, _bar: usize, _offset: u64, data: &mut [u8]) {
        data.fill(self.number);
    }

    fn write_bar(&self, _bar: usize, _offset: u64, _data: &[u8]) {}
}

/// A bus with two devices, and the ways to it. All bits of what is read are set
/// beforehand, as [`BusDevice::read`] asks for.
struct Fixture {
    bus: Arc<PciBus>,
    shown: Arc<ShownMemory>,
    memory: ConfigurationMemory,
    window: BarWindow,
}

impl Fixture {
    fn new() -> Self {
        let shown = Arc::new(ShownMemory::default());
        let bus = Arc::new(PciBus::new(Some(shown.clone())));
        for slot in Slot::all().take(2) {
            bus.insert(slot, Numbered::new(slot)).unwrap();
        }
        Self {
            shown,
            memory: ConfigurationMemory(Arc::clone(&bus)),
            window: BarWindow::below_4_gib(Arc::clone(&bus)),
            bus,
        }
    }

    /// Returns all that is shown of the space of the device in a slot.
    fn shown(&self, slot: Slot) -> Option<Vec<u8>> {
        self.shown.read(ConfigurationMemory::address_of(slot), 4096)
    }

    /// Returns the same as the device has it.
    fn space(&self, slot: Slot) -> Vec<u8> {
        let mut bytes = vec![0xff; 4096];
        let offset = u64::from(slot.number()) << 15;
        self.memory.read(offset, &mut bytes);
        bytes
    }

    fn read_by_memory(&self, offset: u64) -> u32 {
        let mut value = [0xff; 4];
        self.memory.read(offset, &mut value);
        u32::from_le_bytes(value)
    }

    fn write_by_memory(&self, offset: u64, value: u32) {
        self.memory.write(offset, &value.to_le_bytes());
    }

    fn read_bar(&self, address: u64) -> u8 {
        let mut value = [0xff];
        let offset = address - PciBus::BAR_ADDRESSES.start;
        self.window.read(offset, &mut value);
        value[0]
    }
}

#[test]
fn a_guest_finds_the_devices() {
    let fixture = Fixture::new();
    let identities = [0x0008_1b36, 0x1041_1af4, 0x1042_1af4, u32::MAX];
    for (slot, identity) in (0..).zip(identities) {
        assert_eq!(fixture.read_by_memory(slot << 15), identity);
    }
    // Another function, and another bus.
    for offset in [1 << 15 | 1 << 12, 1 << 20 | 1 << 15] {
        assert_eq!(fixture.read_by_memory(offset), u32::MAX);
    }
    // Half of a register, as Linux reads the class.
    let mut half = [0xff; 2];
    fixture.memory.read(1 << 15 | 2, &mut half);
    assert_eq!(half, [0x41, 0x10]);
}

#[test]
fn a_prepared_slot_is_empty_until_it_has_a_function() {
    let [slot, live, empty] = [11, 12, 13].map(|number| Slot::new(number).unwrap());
    let fixture = Fixture::new();
    fixture.bus.prepare_slots([slot, live, empty]);
    assert!(fixture.shown(Slot::HOST_BRIDGE).is_some());
    for slot in [slot, live, empty] {
        assert_eq!(fixture.shown(slot).unwrap(), [0xff; 4096]);
    }
    fixture.bus.insert(slot, Numbered::new(slot)).unwrap();
    assert_eq!(fixture.shown(slot).unwrap(), fixture.space(slot));
    let function = Numbered::new(live);
    function
        .has_live_configuration
        .store(true, Ordering::Relaxed);
    fixture.bus.insert(live, function).unwrap();
    assert_eq!(fixture.shown(live), None);
    fixture.bus.remove(slot);
    assert_eq!(fixture.shown(slot), None);
    assert_eq!(fixture.shown(empty).unwrap(), fixture.space(empty));
}

#[test]
fn a_booting_guest_has_all_configuration_pages() {
    let [slot, live] = [11, 12].map(|number| Slot::new(number).unwrap());
    let fixture = Fixture::new();
    fixture.bus.insert(slot, Numbered::new(slot)).unwrap();
    let function = Numbered::new(live);
    function
        .has_live_configuration
        .store(true, Ordering::Relaxed);
    fixture.bus.insert(live, function).unwrap();
    // The second call has no effect.
    for _ in 0..2 {
        fixture.bus.map_configuration_pages();
        for slot in [Slot::HOST_BRIDGE, slot] {
            assert_eq!(fixture.shown(slot).unwrap(), fixture.space(slot));
        }
        assert_eq!(fixture.shown(live), None);
    }
}

#[test]
fn a_configuration_is_shown_from_the_first_read_until_it_is_live_or_gone() {
    let fixture = Fixture::new();
    let [first, second] = [1, 2].map(|number| Slot::new(number).unwrap());
    for slot in [Slot::HOST_BRIDGE, first, second] {
        assert_eq!(fixture.shown(slot), None);
        assert_eq!(fixture.space(slot).len(), 4096);
        assert_eq!(fixture.shown(slot).unwrap(), fixture.space(slot));
    }
    fixture.write_by_memory(1 << 15 | MAKE_LIVE, 1);
    assert_eq!(fixture.shown(first), None);
    assert_eq!(fixture.read_by_memory(1 << 15), 0x1041_1af4);
    // Whoever still has the function does not keep it in sight.
    let removed = fixture.bus.remove(second);
    assert!(removed.is_some());
    assert_eq!(fixture.shown(second), None);
    fixture.bus.insert(second, Numbered::new(second)).unwrap();
    assert_eq!(fixture.read_by_memory(2 << 15), 0x1042_1af4);
    assert!(fixture.shown(second).is_some());
}

proptest! {
    #[test]
    fn what_is_shown_is_always_what_is_there(
        writes in prop::collection::vec((0_u64..0x80, any::<u32>(), 0_usize..=4), 0..30),
        first_read in 0_usize..30,
    ) {
        let fixture = Fixture::new();
        let slot = Slot::new(1).unwrap();
        for (index, (offset, value, size)) in writes.into_iter().enumerate() {
            if index == first_read {
                fixture.read_by_memory(1 << 15);
            }
            let offset = 1 << 15 | offset;
            fixture.memory.write(offset, &value.to_le_bytes()[..size]);
            let shown = fixture.shown(slot);
            prop_assert_eq!(shown.is_some(), index >= first_read);
            if let Some(shown) = shown {
                prop_assert_eq!(shown, fixture.space(slot));
            }
        }
    }
}

#[test]
fn registers_are_where_the_guest_puts_them() {
    let fixture = Fixture::new();
    let first = Slot::new(1).unwrap().first_bar(0x1000).start;
    let (command, bar) = (1 << 15 | 0x04, 1 << 15 | 0x10);
    assert_eq!(fixture.read_bar(first), 0xff);
    fixture.write_by_memory(command, 0x2);
    assert_eq!(fixture.read_bar(first), 1);
    fixture.write_by_memory(bar, 0xd000_0000);
    assert_eq!(fixture.read_bar(first), 0xff);
    assert_eq!(fixture.read_bar(0xd000_0fff), 1);
    // Outside of the window, and then back.
    fixture.write_by_memory(bar, 0xe000_0000);
    fixture.write_by_memory(bar + 4, 1);
    assert_eq!(fixture.read_bar(0xd000_0000), 0xff);
    fixture.write_by_memory(bar + 4, 0);
    fixture.write_by_memory(bar, 0xd000_0000);
    assert_eq!(fixture.read_bar(0xd000_0000), 1);
    // On top of the first device, and on after that has gone.
    let second = (2 << 15 | 0x04, 2 << 15 | 0x10);
    fixture.write_by_memory(second.1, 0xd000_0000);
    fixture.write_by_memory(second.0, 0x2);
    assert_eq!(fixture.read_bar(0xd000_0000), 1);
    // They exchange their addresses.
    fixture.write_by_memory(bar, 0xd100_0000);
    assert_eq!(fixture.read_bar(0xd000_0000), 2);
    assert_eq!(fixture.read_bar(0xd100_0000), 1);
    fixture.write_by_memory(bar, 0xd000_0000);
    assert_eq!(fixture.read_bar(0xd000_0000), 2);
    fixture.write_by_memory(second.1, 0xd100_0000);
    assert_eq!(fixture.read_bar(0xd000_0000), 1);
    assert_eq!(fixture.read_bar(0xd100_0000), 2);
    fixture.write_by_memory(second.1, 0xd000_0000);
    assert!(fixture.bus.remove(Slot::new(1).unwrap()).is_some());
    assert_eq!(fixture.read_bar(0xd000_0000), 2);
}

#[test]
fn a_slot_has_one_device() {
    let fixture = Fixture::new();
    let slot = Slot::new(2).unwrap();
    let refused = fixture.bus.insert(slot, Numbered::new(slot));
    assert_eq!(refused, Err(PciError::SlotTaken { slot }));
    assert_eq!((Slot::new(0), Slot::new(32)), (None, None));
    assert_eq!(Slot::all().count(), 31);
}

/// Returns the address that a guest writes to the address port.
fn port_address(slot: Slot, register: u32) -> [u8; 4] {
    (1 << 31 | u32::from(slot.number()) << 11 | register).to_le_bytes()
}

#[test]
fn the_ports_reach_the_same_registers_as_the_memory() {
    let fixture = Fixture::new();
    let slot = Slot::new(2).unwrap();
    let ports = ConfigurationPorts::new(Arc::clone(&fixture.bus), 0);
    let read = |offset| {
        let mut data = [0xff; 4];
        ports.read(offset, &mut data);
        u32::from_le_bytes(data)
    };
    // The address has no enable bit yet.
    assert_eq!(read(4), u32::MAX);
    ports.write(0, &port_address(slot, 0));
    assert_eq!(read(4), 0x1042_1af4);
    let mut device = [0xff; 2];
    ports.read(6, &mut device);
    assert_eq!(device, [0x42, 0x10]);
    // A narrow write does not change the address.
    ports.write(1, &[6]);
    assert_eq!(read(0), u32::from_le_bytes(port_address(slot, 0)));
    // The BAR moves as soon as the guest enables it.
    ports.write(0, &port_address(slot, 0x10));
    ports.write(4, &0xd000_0000_u32.to_le_bytes());
    ports.write(0, &port_address(slot, 0x04));
    ports.write(4, &[0x02, 0x00]);
    assert_eq!(fixture.read_bar(0xd000_0000), 2);
    // There is no second bus.
    ports.write(0, &0x8001_0000_u32.to_le_bytes());
    assert_eq!(read(4), u32::MAX);
    ports.reset();
    assert_eq!(ports.address(), 0);
}

/// A function with two BARs of 4 KiB, which records where they are and what the guest writes to
/// them.
#[derive(Debug, Default)]
struct Pair {
    ranges: Mutex<BarRanges>,
    writes: Mutex<Vec<(usize, u64, Vec<u8>)>>,
    places: Mutex<Vec<(usize, Option<u64>)>>,
}

impl Function for Pair {
    fn read_configuration(&self, _offset: usize, _data: &mut [u8]) {}

    /// Sets the starts of both BARs in units of 4 KiB.
    fn write_configuration(&self, _offset: usize, data: &[u8]) {
        let mut ranges = self.ranges.lock().unwrap();
        for (range, unit) in ranges.iter_mut().zip(data) {
            *range = (*unit > 0).then(|| BusRange {
                start: PciBus::BAR_ADDRESSES.start + u64::from(*unit) * 0x1000,
                size: 0x1000,
            });
        }
    }

    fn has_live_configuration(&self) -> bool {
        true
    }

    fn bars(&self) -> BarRanges {
        *self.ranges.lock().unwrap()
    }

    fn read_bar(&self, bar: usize, _offset: u64, data: &mut [u8]) {
        data.fill(u8::try_from(bar).unwrap());
    }

    fn write_bar(&self, bar: usize, offset: u64, data: &[u8]) {
        let write = (bar, offset, data.to_vec());
        self.writes.lock().unwrap().push(write);
    }

    fn place_bar(&self, bar: usize, start: Option<GuestAddress>) {
        let start = start.map(|start| start.as_u64() - PciBus::BAR_ADDRESSES.start);
        self.places.lock().unwrap().push((bar, start));
    }
}

#[test]
fn a_function_knows_where_its_bars_are() {
    let bus = Arc::new(PciBus::new(None));
    let pair = Arc::new(Pair::default());
    let slot = Slot::new(1).unwrap();
    bus.insert(slot, pair.clone()).unwrap();
    let memory = ConfigurationMemory(Arc::clone(&bus));
    let window = BarWindow::below_4_gib(Arc::clone(&bus));
    let place = |units: [u8; 2]| memory.write(1 << 15, &units);
    let read = |unit: u64| {
        let mut data = [0xff];
        window.read(unit * 0x1000, &mut data);
        data[0]
    };
    let places = || std::mem::take(&mut *pair.places.lock().unwrap());
    place([1, 2]);
    assert_eq!((read(1), read(2)), (0, 1));
    assert_eq!(places(), [(0, Some(0x1000)), (1, Some(0x2000))]);
    window.write(0x2008, &[5, 6]);
    assert_eq!(*pair.writes.lock().unwrap(), [(1, 8, vec![5, 6])]);
    // The BARs exchange their addresses.
    place([2, 1]);
    assert_eq!((read(1), read(2)), (1, 0));
    assert_eq!(
        places(),
        [(0, None), (1, None), (0, Some(0x2000)), (1, Some(0x1000))]
    );
    // A BAR that would overlap another one has no address.
    place([1, 1]);
    assert_eq!((read(1), read(2)), (1, 0xff));
    assert_eq!(places(), [(0, None)]);
    bus.remove(slot).unwrap();
    assert_eq!(read(1), 0xff);
    assert_eq!(places(), [(1, None)]);
}

#[test]
fn a_bar_outside_the_windows_has_no_address() {
    let window = PciBus::BAR_ADDRESSES;
    let end = window.start + window.size;
    // The RAM, the pages at both ends of the window, and an address that overflows.
    let starts = [0, window.start - 0x800, end - 0x800, end, u64::MAX - 0x7ff];
    for start in starts {
        let bus = Arc::new(PciBus::new(None));
        let pair = Arc::new(Pair::default());
        let size = 0x1000;
        pair.ranges.lock().unwrap()[0] = Some(BusRange { start, size });
        bus.insert(Slot::new(1).unwrap(), pair.clone()).unwrap();
        assert_eq!(*pair.places.lock().unwrap(), [], "{start:#x}");
    }
}

#[test]
fn a_large_bar_can_be_above_the_ram() {
    let bus = Arc::new(PciBus::new(None));
    let slot = Slot::new(1).unwrap();
    let mut configuration = Configuration::new(&Identity::default());
    let addresses = BusRange {
        start: 1 << 38,
        size: 1 << 38,
    };
    let bar = BusRange {
        start: 3 << 37,
        size: 1 << 37,
    };
    configuration.add_bar(bar, BarWidth::Bits64);
    let window = BarWindow::above_ram(Arc::clone(&bus), addresses);
    let function = Arc::new(Numbered {
        number: 7,
        configuration: Mutex::new(configuration),
        has_live_configuration: AtomicBool::new(false),
    });
    bus.insert(slot, function).unwrap();
    let memory = ConfigurationMemory(Arc::clone(&bus));
    let place = |start: u64| {
        memory.write(1 << 15 | 4, &[0, 0]);
        memory.write(1 << 15 | 0x10, &start.to_le_bytes()[..4]);
        memory.write(1 << 15 | 0x14, &start.to_le_bytes()[4..]);
        memory.write(1 << 15 | 4, &[2, 0]);
    };
    let read = |address: u64| {
        let mut data = [0xff];
        window.read(address - addresses.start, &mut data);
        data[0]
    };
    place(bar.start);
    assert_eq!((read(3 << 37), read((1 << 39) - 1)), (7, 7));
    assert_eq!(read(1 << 38), 0xff);
    place(1 << 38);
    assert_eq!((read(1 << 38), read(3 << 37)), (7, 0xff));
    // Neither below nor above the window.
    for start in [1 << 37, 1 << 39] {
        place(start);
        assert_eq!((read(1 << 38), read(3 << 37)), (0xff, 0xff));
    }
}

#[test]
fn firmware_recognises_the_host_bridge() {
    let fixture = Fixture::new();
    fixture.bus.prepare_slots([]);
    let before = fixture.shown(Slot::HOST_BRIDGE).unwrap();
    assert_eq!(before[..4], [0x36, 0x1b, 0x08, 0x00]);
    fixture.bus.identify_to_firmware();
    let after = fixture.shown(Slot::HOST_BRIDGE).unwrap();
    assert_eq!(after[..4], [0x86, 0x80, 0x57, 0x0d]);
}
