//! Models of the events of a machine, checked with loom.
//!
//! The owner of a machine waits for a signal after it has found no event. No event may arrive
//! without a signal, and a request that the guest repeats after the owner has received it must
//! arrive again.
//!
//! ```bash
//! RUSTFLAGS="--cfg loom" cargo test -p kiln-vmm --test events_model
//! ```
#![cfg(loom)]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

// `rustfmt` formats this file as a part of the library. From here, it would not find its tests.
#[rustfmt::skip]
#[path = "../src/events.rs"]
#[expect(
    dead_code,
    unreachable_pub,
    reason = "the library exports the included file"
)]
mod events;

use std::mem::ManuallyDrop;
use std::sync::Arc;

use kiln_model_checking::{Exploration, Mistake};
use loom::thread;

use crate::events::{EventSender, MachineEvent, MachineEvents};

/// The primitives of loom, in place of `src/synchronization.rs`.
mod synchronization {
    use std::io;
    use std::os::fd::{AsFd, BorrowedFd};

    pub(crate) use kiln_model_checking::AtomicBool;
    use loom::sync::Mutex;
    pub(crate) use loom::sync::mpsc::{Receiver, Sender, channel};

    /// An event that its owner can also reset without a wait.
    #[derive(Debug)]
    pub(crate) struct Event {
        /// Whether the event is signalled.
        is_signalled: Mutex<bool>,
        /// Wakes the owner after a signal.
        wakeup: kiln_model_checking::Event,
    }

    impl Event {
        pub(crate) fn new() -> io::Result<Self> {
            Ok(Self {
                is_signalled: Mutex::new(false),
                wakeup: kiln_model_checking::Event::new()?,
            })
        }

        pub(crate) fn signal(&self) {
            *self.is_signalled.lock().unwrap() = true;
            self.wakeup.signal();
        }

        pub(crate) fn take(&self) -> bool {
            std::mem::take(&mut self.is_signalled.lock().unwrap())
        }

        /// Waits until the event is signalled, and does not reset it, like `poll`.
        pub(crate) fn wait(&self) {
            while !*self.is_signalled.lock().unwrap() {
                self.wakeup.wait();
            }
        }
    }

    impl AsFd for Event {
        fn as_fd(&self) -> BorrowedFd<'_> {
            unreachable!("the model has no files")
        }
    }
}

// The types of the contents of some events, none of which the models send.

/// The result of a snapshot.
#[derive(Debug)]
pub struct Saved;

/// The error of a snapshot.
#[derive(Debug)]
pub struct SnapshotError;

/// The progress of a snapshot.
#[derive(Debug)]
pub struct SnapshotProgress;

mod migration {
    /// A VM that the destination of a migration has not taken over yet.
    #[derive(Debug)]
    pub(crate) struct UnreleasedVm;
}

/// Returns a connected sender and receiver. The drop of the receiver waits for its channel, which
/// loom does not permit during the panic for a deadlock.
fn machine_events() -> (EventSender, ManuallyDrop<MachineEvents>) {
    let (sender, events) = events::machine_events().unwrap();
    (sender, ManuallyDrop::new(events))
}

/// Waits for the next event like the owner of a machine.
fn next(events: &MachineEvents, signal: &synchronization::Event) -> MachineEvent {
    loop {
        if let Some(event) = events.take() {
            return event;
        }
        signal.wait();
    }
}

/// Two threads send events, and the owner waits for both.
fn receive_from_two_threads() {
    let (sender, events) = machine_events();
    let signal = sender.signal();
    let others = [MachineEvent::Reset, MachineEvent::EndKey].map(|event| {
        let sender = sender.clone();
        thread::spawn(move || sender.send(event))
    });
    let received = [(); 2].map(|()| next(&events, &signal));
    let is_end_key = |event: &MachineEvent| matches!(event, MachineEvent::EndKey);
    assert_eq!(received.iter().filter(|event| is_end_key(event)).count(), 1);
    for other in others {
        other.join().unwrap();
    }
    assert!(events.take().is_none());
}

/// The guest requests a reset again after the owner has received the first request.
fn receive_repeated_request() {
    let (sender, events) = machine_events();
    let signal = sender.signal();
    let has_reset = Arc::new(synchronization::Event::new().unwrap());
    let vcpu = {
        let has_reset = Arc::clone(&has_reset);
        thread::spawn(move || {
            sender.send(MachineEvent::Reset);
            has_reset.wait();
            // The second of these has no effect if the owner has not received the first one.
            sender.send(MachineEvent::Reset);
            sender.send(MachineEvent::Reset);
            sender.send(MachineEvent::PowerOff);
        })
    };
    assert!(matches!(next(&events, &signal), MachineEvent::Reset));
    has_reset.signal();
    assert!(matches!(next(&events, &signal), MachineEvent::Reset));
    while !matches!(next(&events, &signal), MachineEvent::PowerOff) {}
    vcpu.join().unwrap();
    assert!(events.take().is_none());
}

#[test]
fn the_owner_never_sleeps_while_there_is_an_event() {
    for run in [receive_from_two_threads, receive_repeated_request] {
        let executions = Exploration::with_preemptions(3);
        assert!(!executions.can_deadlock(run));
        assert!(executions.with(Mistake::NoWakeups).can_deadlock(run));
    }
}
