//! Tests of a device whose session cannot start, because the host lacks a resource.

use super::*;

/// The error of a host without memory for an epoll entry.
const SHORTAGE: Option<io::ErrorKind> = Some(io::ErrorKind::OutOfMemory);

/// Offset of the doorbell of the first queue.
const DOORBELL: u64 = 0x3000;

/// Starts the waiting devices again, as the owner of the transports does. Returns whether any was
/// waiting.
fn start_waiting(guest: &Guest) -> bool {
    let is_any = guest.host.waiting.take();
    if is_any {
        guest.transport.start_waiting();
    }
    is_any
}

#[test]
fn a_device_resumes_as_soon_as_the_host_has_the_resources() {
    let guest = Guest::new();
    let mut driver = guest.start();
    add_chain(&mut driver);
    assert_eq!(guest.device.serve(0), 1);
    let paused = guest.pause();
    assert!(!guest.host.waiting.is_any());
    guest.device.fail_starts(SHORTAGE);
    let transport = paused.resume();
    transport.place_doorbells();

    // The driver does not have to reset the device, and its notifications are not lost.
    assert!(guest.host.waiting.is_any());
    assert_eq!(guest.status(), READY);
    assert_eq!(guest.doorbells.addresses().len(), 1);
    add_chain(&mut driver);
    guest.write_u16(DOORBELL, 0);
    assert!(start_waiting(&guest));
    assert!(guest.host.waiting.is_any());
    assert!(!guest.device.is_running());

    guest.device.fail_starts(None);
    assert!(start_waiting(&guest));
    assert!(!guest.host.waiting.is_any());
    assert_eq!(guest.status(), READY);
    assert!(guest.device.was_notified(0));
    assert_eq!(guest.device.serve(0), 1);
    assert_eq!(driver.take_used().unwrap().len(), 2);

    // Another attempt does not disturb the session.
    guest.transport.start_waiting();
    assert!(guest.device.is_running());
}

#[test]
fn a_waiting_device_can_be_saved_and_resumed() {
    let mut guest = Guest::new();
    guest.device.fail_starts(SHORTAGE);
    let mut driver = guest.start();
    add_chain(&mut driver);
    // The transport does not ask the device for queues that it does not have.
    let paused = guest.transport.pause().wait(Duration::ZERO).unwrap();
    let state = paused.state();
    guest.device.fail_starts(None);
    let _ = paused.resume();
    assert_eq!(guest.device.serve(0), 1);

    guest.restore(&state);
    assert_eq!(guest.status(), READY);
    assert!(guest.device.is_running());
}

#[test]
fn a_cancelled_pause_starts_a_waiting_device() {
    let guest = Guest::new();
    guest.device.fail_starts(SHORTAGE);
    let mut driver = guest.start();
    add_chain(&mut driver);
    guest.device.fail_starts(None);
    let _ = guest.transport.pause().cancel();
    assert_eq!(guest.device.serve(0), 1);
}

#[test]
fn a_driver_can_reset_a_waiting_device() {
    let guest = Guest::new();
    guest.device.fail_starts(SHORTAGE);
    guest.start();
    assert_eq!(guest.set_status(0), 0);
    guest.device.fail_starts(None);
    // Nothing starts the device for a driver that has gone.
    assert!(start_waiting(&guest));
    assert!(!guest.device.is_running());
    guest.start();
    assert!(guest.device.is_running());
}

#[test]
fn any_other_error_needs_a_reset() {
    let guest = Guest::new();
    guest
        .device
        .fail_starts(Some(io::ErrorKind::PermissionDenied));
    guest.enable_pci();
    assert_eq!(guest.accept_features(features::VERSION_1), FEATURES_OK);
    assert_eq!(guest.set_status(READY), READY | NEEDS_RESET);
    assert!(!guest.host.waiting.is_any());
    assert_eq!(guest.set_status(0), 0);
}
