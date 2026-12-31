//! Tests of MSI-X, by its registers.

use kiln_interrupts::RecordingController;
use proptest::prelude::*;

use super::*;

/// The MSI-X of a device, and where its interrupts go.
struct Fixture {
    msix: Msix,
    controller: Arc<RecordingController>,
}

impl Fixture {
    fn new(state: &MsixState) -> Self {
        let controller = Arc::new(RecordingController::default());
        let router = InterruptRouter::new(controller.clone());
        Self {
            msix: Msix::new(&router, Slot::new(3).unwrap(), state).unwrap(),
            controller,
        }
    }

    /// Writes a vector as Linux does: masked first.
    fn program(&self, vector: u64, address: u64, data: u32) {
        let offset = vector * 16;
        self.msix.write_table(offset + 12, &1_u32.to_le_bytes());
        self.msix.write_table(offset, &address.to_le_bytes());
        self.msix.write_table(offset + 8, &data.to_le_bytes());
        self.msix.write_table(offset + 12, &0_u32.to_le_bytes());
    }

    fn signal(&self, vector: usize) {
        self.msix.signal(vector).unwrap().raise();
    }

    /// Returns the data of the interrupts that came.
    fn interrupts(&self) -> Vec<u32> {
        let interrupts = self.controller.take_interrupts();
        interrupts.iter().map(|message| message.data).collect()
    }

    fn pending(&self) -> u64 {
        let mut bits = [0xff; 8];
        self.msix.read_pending(0, &mut bits);
        u64::from_le_bytes(bits)
    }
}

#[test]
fn a_vector_sends_its_message() {
    let device = Fixture::new(&MsixState::new(3));
    assert_eq!(device.msix.control(), 2);
    device.msix.set_control(ENABLED);
    assert_eq!(device.msix.control(), ENABLED | 2);
    device.program(1, 0xfee0_1000, 0x41);
    device.signal(1);
    let expected = InterruptMessage {
        address: 0xfee0_1000,
        data: 0x41,
        device_id: 3 << 3,
    };
    assert_eq!(device.controller.take_interrupts(), [expected]);
    assert!(device.msix.signal(3).is_none());
}

#[test]
fn the_halves_of_an_address_can_be_written_separately() {
    let device = Fixture::new(&MsixState::new(1));
    device.program(0, 0x1_fee0_1000, 0x41);
    let address = || {
        let mut address = [0; 8];
        device.msix.read_table(0, &mut address);
        u64::from_le_bytes(address)
    };
    device.msix.write_table(0, &0xfed0_2000_u32.to_le_bytes());
    assert_eq!(address(), 0x1_fed0_2000);
    device.msix.write_table(4, &2_u32.to_le_bytes());
    assert_eq!(address(), 0x2_fed0_2000);
}

#[test]
fn a_disabled_device_sends_no_messages() {
    let device = Fixture::new(&MsixState::new(1));
    device.msix.set_control(ENABLED);
    device.program(0, 0xfee0_1000, 0x41);
    device.msix.set_control(0);
    assert_eq!(device.msix.control(), 0);
    device.signal(0);
    assert_eq!(device.interrupts(), Vec::<u32>::new());
}

#[test]
fn the_number_of_vectors_is_limited() {
    let count = |count| MsixState::new(count).vector_count();
    assert_eq!([0, 5, 4096].map(count), [1, 5, MsixState::MAX_VECTORS]);
}

#[test]
fn a_guest_writes_the_vector_count_back_without_effect() {
    let device = Fixture::new(&MsixState::new(4));
    device.msix.set_control(ENABLED | 3);
    assert_eq!(device.msix.control(), ENABLED | 3);
    device.msix.set_control(ENABLED | ALL_MASKED);
    assert_eq!(device.msix.control(), ENABLED | ALL_MASKED | 3);
}

#[test]
fn the_capability_leads_to_the_table_and_the_pending_bits() {
    let device = Fixture::new(&MsixState::new(4));
    let body = device.msix.capability(0x8000, 0xc000);
    assert_eq!(body, [3, 0, 0, 0x80, 0, 0, 0, 0xc0, 0, 0]);
}

#[test]
fn vectors_that_are_enabled_together_change_the_routes_once() {
    let device = Fixture::new(&MsixState::new(3));
    let signals = [0, 1, 2].map(|vector| device.msix.signal(vector).unwrap());
    InterruptSignal::use_events(&signals).unwrap();
    for vector in 0..3 {
        device.program(vector, 0xfee0_0000, 0x40 + u32::try_from(vector).unwrap());
    }
    assert_eq!(device.controller.route_changes(), 0);
    device.msix.set_control(ENABLED);
    assert_eq!(device.controller.route_changes(), 1);
    device.signal(1);
    assert_eq!(device.interrupts(), [0x41]);

    let restored = Fixture::new(&device.msix.state());
    // A vector has no route unless a back end needs its event.
    assert_eq!(restored.controller.route_changes(), 0);
    for vector in 0..3 {
        restored.signal(vector);
    }
    assert_eq!(restored.interrupts(), [0x40, 0x41, 0x42]);
}

#[test]
fn a_masked_vector_is_pending_until_it_is_unmasked() {
    let device = Fixture::new(&MsixState::new(70));
    device.msix.set_control(ENABLED);
    for vector in [2, 9, 65] {
        device.program(vector, 0xfee0_0000, 0x40 + u32::try_from(vector).unwrap());
    }
    device.msix.write_table(9 * 16 + 12, &[1, 0, 0, 0]);
    device.signal(9);
    assert_eq!((device.interrupts(), device.pending()), (vec![], 1 << 9));
    // All vectors can also be masked at once.
    device.msix.set_control(ENABLED | ALL_MASKED);
    device.signal(2);
    device.signal(65);
    assert_eq!(device.pending(), 1 << 9 | 1 << 2);
    // The array ends within the second register.
    let mut register = [0xff; 8];
    device.msix.read_pending(8, &mut register);
    assert_eq!(register, [1 << 1, 0, 0, 0, 0, 0, 0, 0]);
    device.msix.set_control(ENABLED);
    assert_eq!(device.interrupts(), [0x42, 0x81]);
    device.msix.write_table(9 * 16 + 12, &[0, 0, 0, 0]);
    assert_eq!((device.interrupts(), device.pending()), (vec![0x49], 0));
}

#[test]
fn what_came_before_msix_was_on_is_forgotten() {
    let device = Fixture::new(&MsixState::new(1));
    device.program(0, 0xfee0_0000, 0x41);
    device.signal(0);
    device.msix.set_control(ENABLED);
    assert_eq!(device.interrupts(), Vec::<u32>::new());
}

#[test]
fn only_whole_registers_can_be_used() {
    let device = Fixture::new(&MsixState::new(1));
    device.program(0, 0x1_fee0_1003, 0x41);
    let before = device.msix.state();
    for (offset, length) in [
        (0, 1),
        (2, 4),
        (4, 2),
        (0, 16),
        (0, 0),
        (16, 4),
        (u64::MAX, 4),
    ] {
        device.msix.write_table(offset, &vec![0x55; length]);
        let mut data = vec![0xff; length];
        device.msix.read_table(offset, &mut data);
        assert_eq!(data, vec![0xff; length]);
    }
    assert_eq!(device.msix.state(), before);
    let mut address = [0; 8];
    device.msix.read_table(0, &mut address);
    // The last two bits of an address are always zero.
    assert_eq!(u64::from_le_bytes(address), 0x1_fee0_1000);
    // An access that is partly in the table does its part.
    let mut end = [0xff; 8];
    device.msix.read_table(12, &mut end);
    assert_eq!(end, [0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff]);
}

proptest! {
    /// Does anything in any order. A copy made from the state must then behave
    /// as the original does.
    #[test]
    fn it_goes_on_from_its_state(
        before in prop::collection::vec((0_u64..72, any::<u32>(), 0..4), 0..60),
        after in prop::collection::vec((0_u64..72, any::<u32>(), 0..4), 0..60),
    ) {
        let act = |device: &Fixture, (offset, value, action): (u64, u32, i32)| {
            let mut data = [0xff; 4];
            match action {
                0 => device.msix.read_table(offset, &mut data),
                1 => device.msix.write_table(offset / 4 * 4, &value.to_le_bytes()),
                2 => device.msix.set_control(u16::try_from(value >> 16).unwrap()),
                _ => device.signal(usize::try_from(offset % 4).unwrap()),
            }
            (data, device.msix.control(), device.pending())
        };
        let original = Fixture::new(&MsixState::new(4));
        for action in before {
            act(&original, action);
        }
        // KVM takes an event at once, so none of these is in the state.
        let _ = original.interrupts();
        let copy = Fixture::new(&original.msix.state());
        for action in after {
            prop_assert_eq!(act(&original, action), act(&copy, action));
            prop_assert_eq!(original.interrupts(), copy.interrupts());
        }
        prop_assert_eq!(original.msix.state(), copy.msix.state());
    }
}
