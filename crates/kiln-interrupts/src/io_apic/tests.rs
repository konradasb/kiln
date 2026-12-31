//! Tests of the I/O APIC through its registers.

use kiln_hypervisor::{Gsi, InterruptMessage};
use proptest::prelude::*;

use super::*;
use crate::RecordingController;

/// An I/O APIC, and the controller that records its interrupts.
struct Fixture {
    io_apic: IoApic,
    controller: Arc<RecordingController>,
}

impl Fixture {
    fn new(state: &IoApicState) -> Self {
        let controller = Arc::new(RecordingController::default());
        let router = InterruptRouter::new(controller.clone());
        Self {
            io_apic: IoApic::new(&router, state).unwrap(),
            controller,
        }
    }

    fn read(&self, register: u8) -> u32 {
        self.io_apic
            .write(SELECT, &u32::from(register).to_le_bytes());
        let mut value = [0xff; 4];
        self.io_apic.read(WINDOW, &mut value);
        u32::from_le_bytes(value)
    }

    fn write(&self, register: u8, value: u32) {
        self.io_apic
            .write(SELECT, &u32::from(register).to_le_bytes());
        self.io_apic.write(WINDOW, &value.to_le_bytes());
    }

    fn raise(&self, line: u32) {
        self.io_apic.signal(line).unwrap().raise();
    }

    fn interrupts(&self) -> Vec<(u64, u32)> {
        let interrupts = self.controller.take_interrupts();
        interrupts
            .iter()
            .map(|InterruptMessage { address, data, .. }| (*address, *data))
            .collect()
    }
}

#[test]
fn it_says_what_it_is() {
    let io_apic = Fixture::new(&IoApicState::default());
    assert_eq!(io_apic.read(VERSION), 0x0007_0011);
    io_apic.write(ID, 0xf300_0000);
    assert_eq!(io_apic.read(ID), 0x0300_0000);
    assert_eq!(io_apic.read(ARBITRATION), 0x0300_0000);
    assert_eq!(io_apic.read(0x0f), 0);
    // The last line, and the first register after the lines.
    assert_eq!(io_apic.read(0x1e), MASKED_LINE);
    assert_eq!(io_apic.read(0x20), 0);
    assert!(io_apic.io_apic.signal(8).is_err());
    let mut selected = [0xff; 4];
    io_apic.io_apic.read(SELECT, &mut selected);
    assert_eq!(selected, [0x20, 0, 0, 0]);
}

#[test]
fn only_a_pc_with_24_lines_has_some_for_pci_devices() {
    let has_lines = |state| Fixture::new(&state).io_apic.has_pci_lines();
    assert!(!has_lines(IoApicState::default()));
    assert!(has_lines(IoApicState::with_pci_lines()));
    assert_eq!(IoApic::FIRST_PCI_LINE + IoApic::PCI_LINES, 24);
}

/// The lower half of a line after a reset.
const MASKED_LINE: u32 = 1 << 16;

#[test]
fn a_line_sends_what_the_guest_made_of_it() {
    let io_apic = Fixture::new(&IoApicState::default());
    // Line 4: vector 0x41 to processor 3.
    io_apic.write(0x19, 0x0300_0000);
    io_apic.write(0x18, 0x41);
    assert_eq!(
        (io_apic.read(0x19), io_apic.read(0x18)),
        (0x0300_0000, 0x41)
    );
    // Line 5: vector 0x52 to the logical destination 0x0f, lowest priority, level-triggered.
    io_apic.write(0x1b, 0x0f00_0000);
    io_apic.write(0x1a, 0x8952);
    io_apic.raise(4);
    io_apic.raise(5);
    assert_eq!(
        io_apic.interrupts(),
        [(0xfee0_3000, 0x41), (0xfee0_f004, 0x8152)]
    );
    assert_eq!(io_apic.interrupts(), []);
}

#[test]
fn an_interrupt_waits_until_its_line_is_unmasked() {
    let io_apic = Fixture::new(&IoApicState::default());
    io_apic.write(0x18, MASKED_LINE | 0x41);
    io_apic.raise(4);
    io_apic.raise(4);
    assert_eq!(io_apic.interrupts(), []);
    io_apic.write(0x18, 0x41);
    assert_eq!(io_apic.interrupts(), [(0xfee0_0000, 0x41)]);
}

#[test]
fn accesses_of_other_sizes_do_nothing() {
    let io_apic = Fixture::new(&IoApicState::default());
    let before = io_apic.io_apic.state();
    for (offset, length) in [(0, 1), (0, 8), (0x10, 2), (0x10, 0), (4, 4), (0x1c, 4)] {
        let mut data = vec![0x5a; length];
        io_apic.io_apic.write(offset, &data);
        io_apic.io_apic.read(offset, &mut data);
        assert_eq!(data, vec![0x5a; length]);
    }
    assert_eq!(io_apic.io_apic.state(), before);
}

#[test]
fn a_reset_forgets_the_last_guest() {
    let io_apic = Fixture::new(&IoApicState::default());
    let new = io_apic.io_apic.state();
    io_apic.write(ID, 0x0300_0000);
    // The first line has a vector, and is not masked.
    io_apic.write(0x10, 0x31);
    io_apic.raise(0);
    assert_eq!(io_apic.interrupts().len(), 1);
    // The second line is masked, so its interrupt remains pending.
    io_apic.raise(1);
    io_apic.io_apic.reset().unwrap();
    assert_eq!(io_apic.io_apic.state(), new);
    io_apic.raise(0);
    assert_eq!(io_apic.interrupts().len(), 0);
}

#[test]
fn a_state_with_other_lines_is_refused() {
    let state = |count| IoApicState {
        lines: vec![LineState::default(); count],
        ..Default::default()
    };
    assert_eq!(state(8), IoApicState::default());
    assert_eq!(state(24), IoApicState::with_pci_lines());
    for count in [0, 7, 9, 23, 25] {
        let router = InterruptRouter::new(Arc::new(RecordingController::default()));
        let refused = IoApic::new(&router, &state(count)).unwrap_err();
        assert!(matches!(refused, InterruptError::WrongState), "{refused}");
    }
}

/// A device with a level-triggered interrupt, which records the calls.
#[derive(Debug, Default)]
struct Source {
    message: Mutex<Option<InterruptMessage>>,
    unmasked: Mutex<u32>,
}

impl LevelSource for Source {
    fn set_message(&self, message: Option<InterruptMessage>) {
        *self.message.lock().unwrap() = message;
    }

    fn unmask(&self) {
        *self.unmasked.lock().unwrap() += 1;
    }
}

#[test]
fn the_end_of_an_interrupt_unmasks_all_devices_of_its_line() {
    let io_apic = Fixture::new(&IoApicState::with_pci_lines());
    assert_eq!(io_apic.read(VERSION), 0x0017_0011);
    let sources: Vec<_> = (0..3).map(|_| Arc::new(Source::default())).collect();
    for (source, line) in sources.iter().zip([18, 18, 19]) {
        let source: Arc<dyn LevelSource> = source.clone();
        io_apic.io_apic.add_source(line, &source).unwrap();
    }
    // Lines 18 and 19 are level-triggered, with the vectors 0x61 and 0x62.
    io_apic.write(0x10 + 2 * 18, 0xa061);
    io_apic.write(0x10 + 2 * 19, 0xa062);
    let messages = || {
        let messages = sources.iter().map(|source| *source.message.lock().unwrap());
        let data = messages.map(|message| message.map(|message| message.data));
        data.collect::<Vec<_>>()
    };
    assert_eq!(messages(), [Some(0x8061), Some(0x8061), Some(0x8062)]);
    // KVM reports the end of an interrupt only if the route of a pin has its vector.
    let routes = [17, 18, 19].map(|pin| io_apic.controller.route(Gsi(pin)));
    let vectors = routes.map(|route| route.map(|message| message.data & 0xff));
    assert_eq!(vectors, [None, Some(0x61), Some(0x62)]);
    let unmasked = || {
        let counts = sources
            .iter()
            .map(|source| *source.unmasked.lock().unwrap());
        counts.collect::<Vec<_>>()
    };
    io_apic.io_apic.end_interrupt(0x61);
    assert_eq!(unmasked(), [1, 1, 0]);
    // A masked line with another destination still has the interrupt.
    io_apic.write(0x10 + 2 * 18, 0x1_a061);
    io_apic.write(0x11 + 2 * 18, 0x0100_0000);
    assert_eq!(unmasked(), [1, 1, 0]);
    // A crash kernel clears the line, and then ends the interrupt. Nothing else ends it.
    io_apic.write(0x10 + 2 * 18, 0x1_0000);
    assert_eq!(unmasked(), [2, 2, 0]);
    // An edge-triggered line has no end of an interrupt.
    io_apic.write(0x10 + 2 * 18, 0x61);
    io_apic.io_apic.end_interrupt(0x61);
    assert_eq!(unmasked(), [2, 2, 0]);
    io_apic.write(0x10 + 2 * 18, 0x1_a061);
    assert_eq!(messages(), [None, None, Some(0x8062)]);
    io_apic.io_apic.reset().unwrap();
    assert_eq!(messages(), [None; 3]);
}

#[test]
fn a_device_without_a_line_is_refused() {
    let io_apic = Fixture::new(&IoApicState::default());
    let source: Arc<dyn LevelSource> = Arc::new(Source::default());
    assert!(matches!(
        io_apic.io_apic.add_source(16, &source),
        Err(InterruptError::NoSuchLine { line: 16 })
    ));
}

proptest! {
    /// Applies arbitrary accesses and signals to an I/O APIC. A copy that is created from its state
    /// must then behave in the same way.
    #[test]
    fn it_goes_on_from_its_state(
        before in prop::collection::vec((0_u8..0x24, any::<u32>(), 0..3), 0..60),
        after in prop::collection::vec((0_u8..0x24, any::<u32>(), 0..3), 0..60),
    ) {
        let act = |io_apic: &Fixture, (register, value, action): (u8, u32, i32)| match action {
            0 => io_apic.read(register),
            1 => {
                io_apic.write(register, value);
                0
            }
            _ => {
                io_apic.raise(u32::from(register % 8));
                0
            }
        };
        let original = Fixture::new(&IoApicState::default());
        for action in before {
            act(&original, action);
        }
        // KVM consumes a signal at once, so the state contains none of these interrupts.
        let _ = original.interrupts();
        let copy = Fixture::new(&original.io_apic.state());
        for action in after {
            prop_assert_eq!(act(&original, action), act(&copy, action));
            prop_assert_eq!(original.interrupts(), copy.interrupts());
        }
        prop_assert_eq!(original.io_apic.state(), copy.io_apic.state());
    }
}
