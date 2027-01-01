//! A model of devices that wait for a resource of the host, checked with loom.
//!
//! The driver does not reset a device that could not start, so the owner of the transports must not
//! forget one: loom reports an owner that sleeps while a device waits as a deadlock. The vCPU
//! threads start the devices. The owner sleeps until a device waits, and then starts all waiting
//! devices again, in the order of the steps in `kiln-vmm`. An attempt also fails while a device
//! waits for its queues after a cancelled pause.
//!
//! ```bash
//! RUSTFLAGS="--cfg loom" cargo test -p kiln-virtio --test waiting_devices_model
//! ```
#![cfg(loom)]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

// `rustfmt` formats this file as a part of the library. From here, it would not find its tests.
#[rustfmt::skip]
#[path = "../src/waiting_devices.rs"]
#[expect(
    dead_code,
    unreachable_pub,
    reason = "the library exports the included file"
)]
mod waiting_devices;

use std::sync::Arc;

use kiln_model_checking::{Exploration, Mistake};
use loom::sync::Mutex;
use loom::thread;

use crate::synchronization::Event;
use crate::waiting_devices::WaitingDevices;

/// The primitives of loom, in place of `src/synchronization.rs`.
mod synchronization {
    pub(crate) use kiln_model_checking::{Event, SwappedBool as AtomicBool};
}

/// The state of a device.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    /// The driver has not started the device.
    Idle,
    /// The device waits for a resource.
    Waiting,
    /// The device serves its queues.
    Running,
}

/// When the owner forgets the reports.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Order {
    /// As in the production code, before the attempts.
    BeforeAttempts,
    /// After the attempts, which is a mistake.
    AfterAttempts,
}

/// Two devices and the host.
struct Model {
    /// The state of each device, like `PciTransport::inner`.
    devices: [Mutex<Phase>; 2],
    /// The number of attempts for which the host still lacks the resource.
    shortages: Mutex<u32>,
    /// The number of running devices. The owner reads it instead of the state of the devices, whose
    /// locks would order it with the reports.
    running: Mutex<usize>,
    /// The record under test.
    waiting: WaitingDevices,
    /// Wakes the owner.
    wakeup: Arc<Event>,
}

impl Model {
    /// Starts a device if the host has the resource, like `FrontEnd::start`.
    fn start(&self, device: &mut Phase) {
        let mut shortages = self.shortages.lock().unwrap();
        if let Some(left) = shortages.checked_sub(1) {
            *shortages = left;
            drop(shortages);
            *device = Phase::Waiting;
            self.waiting.add();
        } else {
            *device = Phase::Running;
            *self.running.lock().unwrap() += 1;
        }
    }

    /// Starts the waiting devices again, like `Board::start_waiting_devices`.
    fn start_waiting(&self, order: Order) {
        if order == Order::BeforeAttempts && !self.waiting.take() {
            return;
        }
        for device in &self.devices {
            let mut device = device.lock().unwrap();
            if *device == Phase::Waiting {
                self.start(&mut device);
            }
        }
        if order == Order::AfterAttempts {
            let _ = self.waiting.take();
        }
    }

    /// Returns whether all devices run.
    fn is_complete(&self) -> bool {
        *self.running.lock().unwrap() == self.devices.len()
    }
}

/// Starts two devices on a host that lacks a resource for two attempts.
fn start_devices(order: Order) {
    let wakeup = Arc::new(Event::new().unwrap());
    let model = Arc::new(Model {
        devices: [Mutex::new(Phase::Idle), Mutex::new(Phase::Idle)],
        shortages: Mutex::new(2),
        running: Mutex::new(0),
        waiting: WaitingDevices::new(Arc::clone(&wakeup)),
        wakeup,
    });
    let vcpus = [0, 1].map(|index| {
        let model = Arc::clone(&model);
        thread::spawn(move || {
            let mut device = model.devices[index].lock().unwrap();
            model.start(&mut device);
            // The owner of a VM does not end with the last device, as that of the model does.
            if *device == Phase::Running {
                model.wakeup.signal_always();
            }
        })
    });
    while !model.is_complete() {
        if model.waiting.is_any() {
            model.start_waiting(order);
        } else {
            model.wakeup.wait();
        }
    }
    for vcpu in vcpus {
        vcpu.join().unwrap();
    }
}

#[test]
fn no_waiting_device_is_forgotten() {
    let all = Exploration::with_preemptions(3);
    assert!(!all.can_deadlock(|| start_devices(Order::BeforeAttempts)));
    assert!(all.can_deadlock(|| start_devices(Order::AfterAttempts)));
    let silent = all.with(Mistake::NoWakeups);
    assert!(silent.can_deadlock(|| start_devices(Order::BeforeAttempts)));
}
