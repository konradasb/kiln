//! Tests of pauses, and of the saved state of a device.

use std::sync::mpsc::channel;
use std::thread;

use super::*;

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

    // A reset still waits for the device.
    assert_eq!(guest.set_status(0), READY);
    let _ = guest.transport.pause().cancel();
    assert_eq!(guest.status(), READY);
    guest.device.return_queues();
    assert_eq!(guest.status(), 0);
}

/// Takes the queues from the device, like a device without requests in flight whose worker waits
/// for missing memory on behalf of another device. The returned function lets the worker go on. It
/// does so by itself after a few seconds, so that a transport that waits for it does not hang.
fn hold_queues(guest: &Guest) -> impl FnOnce() + use<> {
    let session = guest.device.session.lock().unwrap().take().unwrap();
    let sender = guest.device.stopping.lock().unwrap().take().unwrap();
    let (go_on, wait) = channel();
    let worker = thread::spawn(move || {
        let _ = wait.recv_timeout(Duration::from_secs(5));
        sender.send(session.queues).unwrap();
    });
    move || {
        go_on.send(()).unwrap();
        worker.join().unwrap();
    }
}

#[test]
fn a_cancelled_pause_does_not_wait_for_the_workers() {
    let guest = Guest::new();
    let mut driver = guest.start();
    let pausing = guest.transport.pause();
    let return_queues = hold_queues(&guest);
    let _ = pausing.cancel();
    assert!(!guest.device.is_running());
    // The guest continues, and its notifications are kept.
    assert_eq!(guest.doorbells.addresses().len(), 1);
    add_chain(&mut driver);
    assert!(guest.start_waiting());
    assert!(!guest.device.is_running());

    // A second pause waits for the same queues, and can be cancelled too.
    let pausing = guest.transport.pause().wait(Duration::ZERO).unwrap_err();
    let _ = pausing.cancel();
    return_queues();
    assert!(guest.start_waiting());
    assert_eq!(guest.device.serve(0), 1);
    assert!(!guest.start_waiting());
}

#[test]
fn queues_that_arrive_late_can_be_saved_or_reset() {
    let mut guest = Guest::new();
    let mut driver = guest.start();
    add_chain(&mut driver);
    assert_eq!(guest.device.serve(0), 1);
    let pausing = guest.transport.pause();
    let return_queues = hold_queues(&guest);
    let _ = pausing.cancel();
    return_queues();
    // The state has the position of the returned queue.
    let state = guest.pause().state();
    guest.restore(&state);
    assert_eq!(guest.device.serve(0), 0);
    add_chain(&mut driver);
    assert_eq!(guest.device.serve(0), 1);

    let pausing = guest.transport.pause();
    let return_queues = hold_queues(&guest);
    let _ = pausing.cancel();
    assert_eq!(guest.set_status(0), READY);
    assert!(guest.start_waiting());
    assert_eq!(guest.status(), READY);
    return_queues();
    assert_eq!(guest.status(), 0);
    assert!(!guest.device.is_running());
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
