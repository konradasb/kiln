//! Tests of the transport from the perspective of a driver, through the PCI interface only.

use std::sync::atomic::Ordering;

use kiln_units::{ByteSize, GuestAddress};
use proptest::prelude::*;

use super::*;
use crate::{Buffer, Driver, features};

mod guest;

use guest::{Guest, SPECIAL, slot};

/// Offsets of the status and of queue registers.
const STATUS: u64 = 20;
const QUEUE_SELECT: u64 = 22;
const QUEUE_ENABLE: u64 = 28;

/// Status values during the initialisation by a driver.
const DRIVER: u8 = 1 | 2;
const FEATURES_OK: u8 = DRIVER | 8;
const READY: u8 = FEATURES_OK | 4;
const NEEDS_RESET: u8 = 64;

/// Finds a capability in the linked list. Virtio capabilities also have a `cfg_type`.
fn capability(guest: &Guest, id: u32, kind: Option<u32>) -> usize {
    let mut offset = guest.configuration_u32(0x34) & 0xff;
    while offset != 0 {
        let start = usize::try_from(offset).unwrap();
        let first = guest.configuration_u32(start);
        if first & 0xff == id && kind.is_none_or(|kind| first >> 24 == kind) {
            return start;
        }
        offset = first >> 8 & 0xff;
    }
    panic!("capability {id:#x} of type {kind:?} not found");
}

fn add_chain(driver: &mut Driver) {
    let buffer = Buffer {
        address: GuestAddress::new(0x4000),
        size: ByteSize::from_bytes(1),
    };
    driver.add(&[buffer], &[]).unwrap();
}

#[test]
fn capabilities_describe_the_register_layout() {
    let guest = Guest::new();
    assert_eq!(guest.configuration_u32(0), 0x1044_1af4);
    let expected = [
        (1, 0x0000, 56),
        (2, 0x3000, 0x1000),
        (3, 0x1000, 1),
        (4, 0x2000, 0x1000),
    ];
    for (kind, offset, length) in expected {
        let start = capability(&guest, 0x09, Some(kind));
        assert_eq!(guest.configuration_u32(start + 4), 0);
        assert_eq!(guest.configuration_u32(start + 8), offset);
        assert_eq!(guest.configuration_u32(start + 12), length);
    }
    let doorbells = capability(&guest, 0x09, Some(2));
    assert_eq!(guest.configuration_u32(doorbells + 16), 4);
    let msix = capability(&guest, 0x11, None);
    // The register contains the number of vectors minus one.
    assert_eq!(guest.configuration_u32(msix) >> 16, 2);
    assert_eq!(guest.configuration_u32(msix + 4), 0x8000);
    assert_eq!(guest.configuration_u32(msix + 8), 0x4000);
    assert_eq!(guest.read(0x2000), [0x77, 0]);
}

#[test]
fn a_driver_initialises_and_uses_the_device() {
    let guest = Guest::new();
    // Two queues with 8 and 16 entries.
    assert_eq!(guest.read(18), [2, 0]);
    guest.write_u16(QUEUE_SELECT, 1);
    assert_eq!(guest.read(24), [16, 0]);
    guest.write_u16(QUEUE_SELECT, 2);
    assert_eq!(guest.read(24), [0, 0]);

    let mut driver = guest.start();
    let session_features = features::VERSION_1 | features::EVENT_INDEX | SPECIAL;
    {
        let session = guest.device.session.lock().unwrap();
        let session = session.as_ref().unwrap();
        assert_eq!(session.features, session_features);
        // The driver did not enable the second queue.
        assert_eq!(session.queues.len(), 1);
    }
    let bar = slot().first_bar(BAR_SIZE).start;
    assert_eq!(guest.doorbells.addresses(), [bar + 0x3000]);
    add_chain(&mut driver);
    guest.write_u16(0x3000, 0);
    assert!(guest.device.was_notified(0));
    // A notification of the disabled queue has no effect.
    guest.write_u16(0x3004, 1);
    assert_eq!(guest.device.serve(0), 1);
    assert_eq!(guest.interrupts(), [0x41]);
    assert_eq!(driver.take_used().unwrap().len(), 1);
}

#[test]
fn unsupported_feature_selections_are_rejected() {
    let guest = Guest::new();
    // Without `VIRTIO_F_VERSION_1`, and then with a feature that the device does not offer.
    for wrong in [SPECIAL, features::VERSION_1 | 1 << 6] {
        assert_eq!(guest.accept_features(wrong), DRIVER);
        assert_eq!(guest.set_status(READY), DRIVER);
        assert!(!guest.device.is_running());
        assert_eq!(guest.set_status(0), 0);
    }
    assert_eq!(guest.accept_features(features::VERSION_1), FEATURES_OK);
    // After `FEATURES_OK`, features cannot change and status bits cannot be cleared.
    guest.write_u32(12, 0);
    assert_eq!(guest.read(12), 1_u32.to_le_bytes());
    assert_eq!(guest.set_status(DRIVER), FEATURES_OK);
}

#[test]
fn a_driver_can_accept_fewer_features_after_a_reset() {
    let guest = Guest::new();
    let accepted = features::VERSION_1 | SPECIAL;
    assert_eq!(guest.accept_features(accepted), FEATURES_OK);
    assert_eq!(guest.set_status(0), 0);
    assert_eq!(guest.accept_features(features::VERSION_1), FEATURES_OK);
    assert_eq!(guest.set_status(READY), READY);
    let session = guest.device.session.lock().unwrap();
    assert_eq!(session.as_ref().unwrap().features, features::VERSION_1);
}

#[test]
fn msix_can_be_enabled_with_any_access_width() {
    let control = |guest: &Guest| capability(guest, 0x11, None) + 2;
    let read = |guest: &Guest| {
        let mut value = [0; 2];
        guest
            .transport
            .read_configuration(control(guest), &mut value);
        value
    };
    let original = read(&Guest::new());
    // One byte, two bytes, and the whole register including the capability ID.
    for (offset, bytes) in [(1, &[0x80][..]), (0, &[0, 0x80]), (-2, &[0, 0, 0, 0x80])] {
        let guest = Guest::new();
        let start = control(&guest).checked_add_signed(offset).unwrap();
        guest.transport.write_configuration(start, bytes);
        assert_eq!(read(&guest), [original[0], original[1] | 0x80], "{offset}");
        assert_eq!(control(&guest), control(&Guest::new()));
    }
}

#[test]
fn a_reset_completes_when_the_device_returns_its_queues() {
    let guest = Guest::new();
    let mut driver = guest.start();
    add_chain(&mut driver);
    guest.device.serve(0);
    assert_eq!(guest.set_status(0), READY);
    // Before the reset is complete, the device gets no notifications and cannot be initialised.
    assert_eq!(guest.doorbells.addresses(), [0; 0]);
    assert_eq!(guest.set_status(READY), READY);
    assert_eq!(guest.set_status(0), READY);
    let forgotten = guest.device.forgotten.load(Ordering::Relaxed);
    guest.device.return_queues();
    assert_eq!(guest.status(), 0);
    assert_eq!(
        guest.device.forgotten.load(Ordering::Relaxed),
        forgotten + 1
    );
    assert_eq!(guest.read(QUEUE_ENABLE), [0, 0]);
    assert_eq!(guest.read(26), [0xff, 0xff]);

    // The device starts from the beginning of the queue.
    let zeros = [0; 0x1000];
    let memory = &guest.host.memory;
    memory
        .write_bytes(GuestAddress::new(0x1000), &zeros)
        .unwrap();
    let mut driver = guest.start();
    add_chain(&mut driver);
    assert_eq!(guest.device.serve(0), 1);
}

#[test]
fn doorbells_follow_the_bar() {
    let guest = Guest::new();
    let _driver = guest.start();
    let first = guest.doorbells.addresses();
    guest
        .transport
        .write_configuration(0x10, &0xd000_0000_u32.to_le_bytes());
    assert_eq!(guest.doorbells.addresses(), [0xd000_3000]);
    guest.transport.write_configuration(0x04, &[0, 0]);
    assert_eq!(guest.doorbells.addresses(), [0; 0]);
    guest.transport.write_configuration(0x04, &[2, 0]);
    assert_eq!(guest.doorbells.addresses(), [0xd000_3000]);
    assert_ne!(first, guest.doorbells.addresses());
    let doorbells = Arc::clone(&guest.doorbells);
    drop(guest);
    assert_eq!(doorbells.addresses(), [0; 0]);
}

#[test]
fn a_device_at_the_address_of_another_works_without_a_doorbell() {
    let guest = Guest::new();
    let _driver = guest.start();
    let doorbells = guest.doorbells.addresses();
    // The neighbour has the same slot, and therefore the same address.
    let neighbour = guest.neighbour();
    let _driver = neighbour.start();
    assert_eq!(guest.doorbells.addresses(), doorbells);
    neighbour.write_u16(0x3000, 0);
    assert!(neighbour.device.was_notified(0));
    assert!(!guest.device.was_notified(0));
    // The end of the neighbour does not remove the doorbell of the other device.
    drop(neighbour);
    assert_eq!(guest.doorbells.addresses(), doorbells);
}

#[test]
fn a_hypervisor_without_doorbells_passes_the_writes_to_the_device() {
    let mut guest = Guest::new();
    guest.host.doorbells = None;
    let guest = guest.neighbour();
    let _driver = guest.start();
    guest.write_u16(0x3000, 0);
    assert!(guest.device.was_notified(0));
}

#[test]
fn a_running_driver_cannot_change_its_queues() {
    let guest = Guest::new();
    guest.write_u16(QUEUE_SELECT, 0);
    // Only the upper half of an address is at this offset.
    guest.transport.write_bar(0, 36, &[0xff; 8]);
    assert_eq!(guest.read(32), [0; 8]);

    let mut driver = guest.start();
    let addresses: [u8; 8] = guest.read(32);
    for offset in [32, 40, 48] {
        guest.transport.write_bar(0, offset, &[0xff; 8]);
    }
    guest.write_u16(24, 2);
    assert_eq!(guest.read(32), addresses);
    assert_eq!(guest.read(24), [8, 0]);
    add_chain(&mut driver);
    assert_eq!(guest.device.serve(0), 1);
}

#[test]
fn a_status_read_waits_for_the_end_of_a_reset() {
    let guest = Guest::new();
    let _driver = guest.start();
    guest.transport.write_bar(0, STATUS, &[0]);
    let device = Arc::clone(&guest.device);
    let returning = std::thread::spawn(move || device.return_queues());
    // A loaded host can delay the thread beyond the limit of one read.
    let mut reads = 1;
    while guest.status() != 0 {
        reads += 1;
        assert!(reads < 60_000, "the reset does not end");
    }
    returning.join().unwrap();
}

#[test]
fn an_invalid_queue_size_sets_needs_reset() {
    let guest = Guest::new();
    guest.enable_pci();
    guest.accept_features(features::VERSION_1);
    guest.write_u16(16, 0);
    guest.write_u16(QUEUE_SELECT, 0);
    // A size above the maximum is ignored. The size 3 is accepted, but is not a power of two.
    guest.write_u16(24, 9);
    assert_eq!(guest.read(24), [8, 0]);
    guest.write_u16(24, 3);
    guest.write_u16(QUEUE_ENABLE, 1);
    assert_eq!(guest.set_status(READY), READY | NEEDS_RESET);
    assert!(!guest.device.is_running());
    assert_eq!(guest.interrupts(), [0x40]);
    assert_eq!(guest.set_status(0), 0);
}

#[test]
fn configuration_changes_and_errors_interrupt_the_driver() {
    let guest = Guest::new();
    let signal = Arc::clone(guest.transport.signal());
    // A change before the driver is ready is reported once it is.
    signal.configuration_changed();
    assert_eq!(guest.read(21), [1]);
    let _driver = guest.start();
    assert_eq!(guest.interrupts(), [0x40]);
    signal.configuration_changed();
    assert_eq!(guest.read(21), [2]);
    assert_eq!(guest.interrupts(), [0x40]);
    signal.report_broken();
    assert_eq!(guest.status(), READY | NEEDS_RESET);
    assert_eq!(guest.interrupts(), [0x40]);
}

#[test]
fn the_isr_status_reports_configuration_changes_until_read() {
    /// Offset of the ISR status.
    const INTERRUPT_STATUS: u64 = 0x1000;
    let mut guest = Guest::new();
    let mut driver = guest.start();
    let signal = Arc::clone(guest.transport.signal());
    add_chain(&mut driver);
    guest.device.serve(0);
    assert_eq!(guest.read(INTERRUPT_STATUS), [0]);
    signal.configuration_changed();
    // Only the first byte of the region is a register.
    assert_eq!(guest.read(INTERRUPT_STATUS + 1), [0]);
    assert_eq!(guest.read(INTERRUPT_STATUS), [2, 0]);
    assert_eq!(guest.read(INTERRUPT_STATUS), [0]);

    signal.configuration_changed();
    let state = guest.pause().state();
    guest.restore(&state);
    assert_eq!(guest.read(INTERRUPT_STATUS), [2]);

    guest.transport.signal().report_broken();
    guest.set_status(0);
    guest.device.return_queues();
    assert_eq!(guest.status(), 0);
    assert_eq!(guest.read(INTERRUPT_STATUS), [0]);
}

#[test]
fn a_restored_device_continues_at_the_saved_position() {
    let mut guest = Guest::new();
    let mut driver = guest.start();
    for _ in 0..3 {
        add_chain(&mut driver);
    }
    assert_eq!(guest.device.serve(0), 3);
    assert_eq!(guest.interrupts(), [0x41]);

    // The device still has the queues.
    let pausing = guest.transport.pause();
    let pausing = pausing.wait(Duration::from_millis(1)).unwrap_err();
    // The driver adds a chain without a notification.
    add_chain(&mut driver);
    guest.device.return_queues();
    let paused = pausing.wait(Duration::ZERO).unwrap();
    // The doorbell remains registered during the pause.
    assert_eq!(guest.doorbells.addresses().len(), 1);
    guest.transport.signal().configuration_changed();
    let state = paused.state();
    let saved = serde_json::to_string(&state).unwrap();
    let restored = serde_json::from_str(&saved).unwrap();
    assert_eq!(state, restored);

    guest.restore(&restored);
    assert_eq!(guest.doorbells.addresses().len(), 1);
    // One interrupt for the configuration change, and one in case the last queue interrupt was
    // lost.
    assert_eq!(guest.interrupts(), [0x40, 0x41]);
    assert_eq!(guest.device.serve(0), 1);
    assert_eq!(driver.take_used().unwrap().len(), 4);

    // The same without a restore.
    let transport = guest.pause().resume();
    assert!(Arc::ptr_eq(&transport, &guest.transport));
    add_chain(&mut driver);
    assert_eq!(guest.device.serve(0), 1);
}

#[test]
fn a_pause_can_be_cancelled() {
    let guest = Guest::new();
    let mut driver = guest.start();
    // The device has not stopped, and continues the same session.
    let pausing = guest.transport.pause();
    let pausing = pausing.wait(Duration::ZERO).unwrap_err();
    add_chain(&mut driver);
    let transport = pausing.cancel();
    assert!(Arc::ptr_eq(&transport, &guest.transport));
    assert_eq!(guest.doorbells.addresses().len(), 1);
    assert_eq!(guest.device.serve(0), 1);
    assert_eq!(guest.interrupts(), [0x41]);

    // The device returns the queues just before the cancellation, and gets them again.
    let pausing = guest.transport.pause();
    guest.device.return_queues();
    let _ = pausing.cancel();
    assert_eq!(guest.doorbells.addresses().len(), 1);
    add_chain(&mut driver);
    assert_eq!(guest.device.serve(0), 1);

    // The device has no requests in flight, but its thread has not returned the queues yet. It can
    // wait longer, for example for a page of a restored guest.
    let pausing = guest.transport.pause();
    let sender = guest.device.stopping.lock().unwrap().take().unwrap();
    let session = guest.device.session.lock().unwrap().take().unwrap();
    let returning = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1100));
        sender.send(session.queues).unwrap();
    });
    let _ = pausing.cancel();
    returning.join().unwrap();
    add_chain(&mut driver);
    assert_eq!(guest.device.serve(0), 1);

    // A reset still waits for the device.
    assert_eq!(guest.set_status(0), READY);
    let _ = guest.transport.pause().cancel();
    assert_eq!(guest.status(), READY);
    guest.device.return_queues();
    assert_eq!(guest.status(), 0);
}

#[test]
fn a_pause_completes_a_reset() {
    let guest = Guest::new();
    let _driver = guest.start();
    assert_eq!(guest.set_status(0), READY);
    let paused = guest.pause();
    assert_eq!(paused.state().front_end, FrontEndState::new(&*guest.device));
    let _ = paused.resume();
    assert!(!guest.device.is_running());
    assert_eq!(guest.status(), 0);
}

#[test]
fn a_moved_bar_keeps_its_doorbells_after_a_pause() {
    let mut guest = Guest::new();
    let mut driver = guest.start();
    let base = 0xd000_0000_u32.to_le_bytes();
    guest.transport.write_configuration(0x10, &base);
    let _ = guest.transport.pause().cancel();
    assert_eq!(guest.doorbells.addresses(), [0xd000_3000]);
    let state = guest.pause().state();
    guest.restore(&state);
    assert_eq!(guest.doorbells.addresses(), [0xd000_3000]);

    // The driver has disabled the BAR at the time of the pause.
    guest.transport.write_configuration(0x04, &[0, 0]);
    let state = guest.pause().state();
    guest.restore(&state);
    assert_eq!(guest.doorbells.addresses(), [0; 0]);
    guest.transport.write_configuration(0x04, &[6, 0]);
    assert_eq!(guest.doorbells.addresses(), [0xd000_3000]);
    add_chain(&mut driver);
    assert_eq!(guest.device.serve(0), 1);
}

#[test]
fn a_driver_can_use_another_queue_after_a_cancelled_pause() {
    let mut guest = Guest::new();
    let mut driver = guest.start();
    for _ in 0..2 {
        add_chain(&mut driver);
    }
    assert_eq!(guest.device.serve(0), 2);
    let _ = guest.transport.pause().cancel();
    assert_eq!(guest.set_status(0), READY);
    guest.device.return_queues();
    assert_eq!(guest.status(), 0);

    let start = GuestAddress::new(0x1000);
    guest.host.memory.write_bytes(start, &[0; 0x1000]).unwrap();
    let mut driver = guest.start_with_queue(1);
    let doorbell = slot().first_bar(BAR_SIZE).start + 0x3004;
    assert_eq!(guest.doorbells.addresses(), [doorbell]);
    add_chain(&mut driver);
    assert_eq!(guest.device.serve(0), 1);

    // The state has the queue and the position of the second driver only.
    let state = guest.pause().state();
    guest.restore(&state);
    assert_eq!(guest.doorbells.addresses(), [doorbell]);
    let session = guest.device.session.lock().unwrap();
    let indexes = session.as_ref().unwrap().queues.iter();
    let indexes: Vec<_> = indexes.map(|queue| queue.index).collect();
    drop(session);
    assert_eq!(indexes, [1]);
    assert_eq!(guest.device.serve(0), 0);
    add_chain(&mut driver);
    assert_eq!(guest.device.serve(0), 1);
}

#[test]
fn lost_queues_set_needs_reset() {
    let guest = Guest::new();
    let _driver = guest.start();
    let pausing = guest.transport.pause();
    // The thread that owned the queues has ended.
    guest.device.stopping.lock().unwrap().take();
    guest.device.session.lock().unwrap().take();
    let _ = pausing.wait(Duration::ZERO).unwrap().resume();
    assert!(!guest.device.is_running());
    assert_eq!(guest.status(), READY | NEEDS_RESET);
}

/// Found by fuzzing: the feature registers can contain any value before `FEATURES_OK`.
#[test]
fn rejected_features_do_not_prevent_a_restore() {
    let mut guest = Guest::new();
    let wrong = features::VERSION_1 | 1 << 6;
    assert_eq!(guest.accept_features(wrong), DRIVER);
    let state = guest.pause().state();
    guest.restore(&state);
    // The device still rejects the features.
    assert_eq!(guest.set_status(FEATURES_OK), DRIVER);
    assert_eq!(guest.accept_features(features::VERSION_1), FEATURES_OK);
}

#[test]
fn the_state_of_another_device_is_refused() {
    let guest = Guest::new();
    let good = PciTransportState::new(&*guest.device);
    let text = serde_json::to_string(&good).unwrap();
    let with_features = |status: u8| {
        text.replace("\"features\":0", "\"features\":64")
            .replace("\"status\":0", &format!("\"status\":{status}"))
    };
    let wrong = [
        text.replace("\"size\":8", "\"size\":32"),
        // `DRIVER_OK` requires `FEATURES_OK`.
        with_features(DRIVER | 4),
    ];
    for text in wrong {
        let state = serde_json::from_str(&text).unwrap();
        assert_ne!(good, state);
        let device: Arc<dyn Device> = guest.device.clone();
        let refused = PausedTransport::new(&guest.host, device, slot(), &state).unwrap_err();
        assert!(matches!(refused, TransportError::WrongState), "{refused}");
    }
    let state = serde_json::from_str(&with_features(FEATURES_OK)).unwrap();
    let device: Arc<dyn Device> = guest.device.clone();
    let refused = PausedTransport::new(&guest.host, device, slot(), &state).unwrap_err();
    assert!(
        matches!(refused, TransportError::MissingFeatures { features: 64 }),
        "{refused}"
    );
}

#[test]
fn changed_device_registers_are_refused() {
    let guest = Guest::new();
    let mut state = serde_json::to_value(guest.pause().state()).unwrap();
    let registers = state["device_registers"].as_str().unwrap();
    assert!(registers.starts_with("7700"), "{registers}");
    state["device_registers"] = registers.replacen("77", "78", 1).into();
    let state = serde_json::from_value(state).unwrap();
    let device: Arc<dyn Device> = guest.device.clone();
    let refused = PausedTransport::new(&guest.host, device, slot(), &state).unwrap_err();
    assert!(
        matches!(refused, TransportError::OtherRegisters),
        "{refused}"
    );
}

#[test]
fn registers_of_a_feature_may_differ_without_the_feature() {
    let result_with = |accepted| {
        let guest = Guest::new();
        guest.accept_features(accepted);
        let mut state = serde_json::to_value(guest.pause().state()).unwrap();
        let registers = state["device_registers"].as_str().unwrap();
        state["device_registers"] = registers.replacen("7700", "7701", 1).into();
        let state = serde_json::from_value(state).unwrap();
        let device: Arc<dyn Device> = guest.device.clone();
        PausedTransport::new(&guest.host, device, slot(), &state)
    };
    assert!(result_with(features::VERSION_1).is_ok());
    let refused = result_with(features::VERSION_1 | SPECIAL).unwrap_err();
    assert!(
        matches!(refused, TransportError::OtherRegisters),
        "{refused}"
    );
}

#[test]
fn the_configuration_and_vectors_of_another_device_are_refused() {
    let guest = Guest::new();
    let good = serde_json::to_value(guest.pause().state()).unwrap();
    let mut other_device = good.clone();
    let configuration = good["configuration"].as_str().unwrap();
    other_device["configuration"] = configuration.replacen("f41a4410", "f41a4210", 1).into();
    // The device ID and the class code are read-only, so the guest would not notice a difference.
    let mut other_class = good.clone();
    let digits = format!("{}7f{}", &configuration[..22], &configuration[24..]);
    other_class["configuration"] = digits.into();
    let mut cut_off = good.clone();
    cut_off["configuration"] = configuration[..128].into();
    let mut fewer_vectors = good.clone();
    fewer_vectors["msix"]["vectors"]
        .as_array_mut()
        .unwrap()
        .pop();
    for wrong in [other_device, other_class, cut_off, fewer_vectors] {
        assert_ne!(wrong, good);
        let state = serde_json::from_value(wrong).unwrap();
        let device: Arc<dyn Device> = guest.device.clone();
        let refused = PausedTransport::new(&guest.host, device, slot(), &state).unwrap_err();
        assert!(matches!(refused, TransportError::WrongState), "{refused}");
    }
}

#[test]
fn the_configuration_window_accesses_the_registers() {
    let guest = Guest::new();
    let window = capability(&guest, 0x09, Some(5));
    let choose = |offset: u32, length: u32| {
        let transport = &guest.transport;
        transport.write_configuration(window + 8, &offset.to_le_bytes());
        transport.write_configuration(window + 12, &length.to_le_bytes());
    };
    choose(20, 1);
    guest.transport.write_configuration(window + 16, &[DRIVER]);
    assert_eq!(guest.status(), DRIVER);
    let mut status = [0];
    guest.transport.read_configuration(window + 16, &mut status);
    assert_eq!(status, [DRIVER]);
    // An access whose length differs from the selected length has no effect.
    guest.transport.write_configuration(window + 16, &[0, 0]);
    assert_eq!(guest.status(), DRIVER);
}

#[test]
fn a_device_starts_through_the_configuration_window() {
    let guest = Guest::new();
    assert_eq!(guest.accept_features(features::VERSION_1), FEATURES_OK);
    let window = capability(&guest, 0x09, Some(5));
    guest
        .transport
        .write_configuration(window + 8, &20_u32.to_le_bytes());
    guest
        .transport
        .write_configuration(window + 12, &1_u32.to_le_bytes());
    guest.transport.write_configuration(window + 16, &[READY]);
    assert_eq!(guest.status(), READY);
    assert!(guest.device.is_running());
}

proptest! {
    /// Performs random driver accesses, biased towards valid initialisation steps. Doorbells may
    /// exist only while the device runs.
    #[test]
    fn random_accesses_never_break_the_transport(
        steps in prop::collection::vec(
            (
                prop_oneof![0_u64..64, Just(STATUS), Just(12), 0_u64..0x1_0010],
                prop::sample::select(vec![1_usize, 2, 4, 8]),
                prop_oneof![
                    any::<u64>(),
                    0_u64..32,
                    prop::sample::select(vec![0x1000, 0x2000, 1 << 32, 15, 11, 3]),
                ],
                prop::sample::select(vec!["read", "write", "write", "configure", "let go"]),
            ),
            0..200,
        ),
    ) {
        let guest = Guest::new();
        for (offset, length, value, action) in steps {
            let mut data = value.to_le_bytes()[..length].to_vec();
            match action {
                "read" => guest.transport.read_bar(0, offset, &mut data),
                "write" => guest.transport.write_bar(0, offset, &data),
                "configure" => {
                    let offset = usize::try_from(offset)?;
                    guest.transport.write_configuration(offset, &data);
                    guest.transport.read_configuration(offset, &mut data);
                }
                _ => {
                    if guest.device.stopping.lock().unwrap().is_some() {
                        guest.device.return_queues();
                    }
                }
            }
            let count = guest.doorbells.addresses().len();
            prop_assert!(count == 0 || guest.device.is_running());
        }
    }
}
