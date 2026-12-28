//! Models of the notifications between the two sides of a virtqueue, checked with loom.
//!
//! Before a side sleeps, it requests a notification and then checks the ring again. The other side
//! writes the ring and then checks whether a notification was requested. Without a full memory
//! barrier between the two steps on both sides, each side can miss the write of the other. Both then
//! sleep forever.
//!
//! The race is too short for a stress test. Loom instead runs a model once for each order of the
//! memory accesses and for each value that a load may return under the C11 memory model. Loom does
//! not explore load buffering, on which this protocol does not depend.
//!
//! The models run the production code of the queue and the driver for tests: this crate includes
//! their files, and only [`memory`] differs. The driver supports only event indexes, so the models
//! contain its part of the protocol with flags.
//!
//! ```bash
//! RUSTFLAGS="--cfg loom" cargo test -p kiln-virtio --test notification_model
//! ```
#![cfg(loom)]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]
#![expect(
    dead_code,
    unreachable_pub,
    reason = "the models use only a part of the included files"
)]

// `rustfmt` formats these files as a part of the library. From here, it would not find their unit
// tests and proofs.
#[rustfmt::skip]
#[path = "../../src/chain.rs"]
mod chain;
#[path = "../../src/descriptor.rs"]
mod descriptor;
#[path = "../../src/driver.rs"]
mod driver;
#[rustfmt::skip]
#[path = "../../src/layout.rs"]
mod layout;
mod memory;
#[rustfmt::skip]
#[path = "../../src/queue.rs"]
mod queue;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use kiln_units::{ByteSize, GuestAddress};
use loom::model::Builder;
use loom::sync::Notify;
use loom::thread;

use crate::chain::{Buffer, Chain};
use crate::descriptor::Descriptor;
use crate::driver::Driver;
use crate::layout::QueueLayout;
use crate::memory::{GuestMemory, fence, omit_fences};
use crate::queue::{Queue, QueueError, QueueState};

/// The number of bytes that the device reports for each chain.
const WRITTEN: u32 = 7;

/// How a side requests notifications.
#[derive(Clone, Copy, Debug)]
enum Request {
    /// With the position of the chain, `VIRTIO_F_EVENT_IDX`.
    EventIndex,
    /// With a flag for all chains.
    Flag,
}

/// A side of the queue.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Side {
    /// The driver.
    Driver,
    /// The device.
    Device,
}

/// All ways to request notifications.
const REQUESTS: [Request; 2] = [Request::EventIndex, Request::Flag];

/// Returns both sides of an empty queue with two entries, after one chain. No side has requested a
/// notification for the second chain.
fn queue_after_one_chain(request: Request) -> (Driver, Queue) {
    // The parts of the queue end at byte 70.
    let memory = GuestMemory::new(ByteSize::from_bytes(80));
    let mut driver = Driver::new(&memory, GuestAddress::new(0), 2);
    let state = driver.queue_state(matches!(request, Request::EventIndex));
    let mut queue = Queue::new(memory, &state).unwrap();
    // This disables all notifications with flags. The event indexes remain zero, so they select only
    // the first chain.
    driver.set_wants_interrupts(false).unwrap();
    queue.pause_notifications().unwrap();
    add_chain(&mut driver);
    assert!(serve_chain(&mut queue));
    let _ = queue.publish().unwrap();
    assert_eq!(driver.take_used().unwrap(), [(0, WRITTEN)]);
    (driver, queue)
}

/// Makes a chain of one buffer available.
fn add_chain(driver: &mut Driver) {
    let buffer = Buffer {
        address: GuestAddress::new(0x1000),
        size: ByteSize::from_bytes(1),
    };
    driver.add(&[], &[buffer]).unwrap();
}

/// Completes the next chain. Returns whether there was one.
fn serve_chain(queue: &mut Queue) -> bool {
    let Some(chain) = queue.pop().unwrap() else {
        return false;
    };
    // An old descriptor would have no buffer.
    assert_eq!(chain.writable().size(), ByteSize::from_bytes(1));
    queue.complete(chain, WRITTEN).unwrap();
    true
}

/// Returns whether the device requested a notification of the chain that the driver has just added.
fn must_notify(driver: &Driver, request: Request) -> bool {
    match request {
        Request::EventIndex => driver.must_notify().unwrap(),
        Request::Flag => {
            fence(Ordering::SeqCst);
            driver.device_wants().unwrap().0 == 0
        }
    }
}

/// Requests an interrupt for the next used chain. Returns the chains that are already there, for
/// which no interrupt may arrive.
fn ask_for_interrupt(driver: &mut Driver, request: Request) -> Vec<(u32, u32)> {
    match request {
        Request::EventIndex => {
            if !driver.ask_for_interrupt().unwrap() {
                return Vec::new();
            }
        }
        Request::Flag => {
            driver.set_wants_interrupts(true).unwrap();
            fence(Ordering::SeqCst);
        }
    }
    driver.take_used().unwrap()
}

/// Returns whether the driver can sleep without an interrupt while the device returns a chain.
/// `without_fences` is the side whose memory barriers are removed.
fn can_lose_interrupt(request: Request, without_fences: Option<Side>) -> bool {
    can_happen(move || {
        let (mut driver, mut queue) = queue_after_one_chain(request);
        add_chain(&mut driver);
        let device = thread::spawn(move || {
            if without_fences == Some(Side::Device) {
                omit_fences();
            }
            assert!(serve_chain(&mut queue));
            queue.publish().unwrap()
        });
        if without_fences == Some(Side::Driver) {
            omit_fences();
        }
        let used = ask_for_interrupt(&mut driver, request);
        let is_interrupted = device.join().unwrap();
        assert!(used.is_empty() || used == [(1, WRITTEN)]);
        used.is_empty() && !is_interrupted
    })
}

/// Returns whether the device can sleep without a notification while the driver adds a chain.
/// `without_fences` is the side whose memory barriers are removed.
fn can_lose_notification(request: Request, without_fences: Option<Side>) -> bool {
    can_happen(move || {
        let (mut driver, mut queue) = queue_after_one_chain(request);
        let device = thread::spawn(move || {
            if without_fences == Some(Side::Device) {
                omit_fences();
            }
            let has_chain = queue.resume_notifications().unwrap();
            assert!(!has_chain || serve_chain(&mut queue));
            has_chain
        });
        if without_fences == Some(Side::Driver) {
            omit_fences();
        }
        add_chain(&mut driver);
        let is_notified = must_notify(&driver, request);
        let has_chain = device.join().unwrap();
        !has_chain && !is_notified
    })
}

/// Returns whether `model` returns `true` in any execution.
fn can_happen(model: impl Fn() -> bool + Send + Sync + 'static) -> bool {
    // Not an atomic of loom, because the value outlives the single execution.
    let has_happened = Arc::new(AtomicBool::new(false));
    let result = Arc::clone(&has_happened);
    loom::model(move || {
        if model() {
            result.store(true, Ordering::Relaxed);
        }
    });
    has_happened.load(Ordering::Relaxed)
}

#[test]
fn the_barriers_of_both_sides_prevent_a_lost_interrupt() {
    for request in REQUESTS {
        assert!(!can_lose_interrupt(request, None), "{request:?}");
        for side in [Side::Driver, Side::Device] {
            let is_lost = can_lose_interrupt(request, Some(side));
            assert!(is_lost, "{request:?} without the barrier of the {side:?}");
        }
    }
}

#[test]
fn the_barriers_of_both_sides_prevent_a_lost_notification() {
    for request in REQUESTS {
        assert!(!can_lose_notification(request, None), "{request:?}");
        for side in [Side::Driver, Side::Device] {
            let is_lost = can_lose_notification(request, Some(side));
            assert!(is_lost, "{request:?} without the barrier of the {side:?}");
        }
    }
}

/// Two rounds in which both sides may sleep, with every race that three preemptions can cause. The
/// models above need no such bound. If both sides sleep at the same time, loom reports a deadlock.
#[test]
fn no_notification_is_lost_between_driver_and_device() {
    const COUNT: usize = 2;
    let mut bounded = Builder::new();
    bounded.preemption_bound = Some(3);
    for request in REQUESTS {
        bounded.check(move || {
            let (mut driver, mut queue) = queue_after_one_chain(request);
            let doorbell = Arc::new(Notify::new());
            let interrupt = Arc::new(Notify::new());
            let (notifications, interrupts) = (Arc::clone(&doorbell), Arc::clone(&interrupt));
            let device = thread::spawn(move || {
                let mut served = 0;
                while served < COUNT {
                    while serve_chain(&mut queue) {
                        served += 1;
                    }
                    if queue.publish().unwrap() {
                        interrupt.notify();
                    }
                    if served < COUNT && !queue.resume_notifications().unwrap() {
                        notifications.wait();
                    }
                }
            });
            for _ in 0..COUNT {
                add_chain(&mut driver);
                if must_notify(&driver, request) {
                    doorbell.notify();
                }
                while ask_for_interrupt(&mut driver, request).is_empty() {
                    interrupts.wait();
                }
            }
            device.join().unwrap();
        });
    }
}
