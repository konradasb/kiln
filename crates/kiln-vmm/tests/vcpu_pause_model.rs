//! Models of the pause of a vCPU, checked with loom.
//!
//! A snapshot reads the memory of the guest while all vCPUs are paused, so no vCPU may run between
//! the report of its pause and its next resumption. Loom fails if the guest can write its memory
//! during such a read. No pause may wait forever for a running vCPU, which loom reports as a
//! deadlock.
//!
//! The models run the production code of both sides of the requests to a vCPU thread. Their vCPU is
//! interrupted like one of KVM: an interruption before the entry into the guest stays pending, and
//! the exit from the guest removes it.
//!
//! ```bash
//! RUSTFLAGS="--cfg loom" cargo test -p kiln-vmm --test vcpu_pause_model
//! ```
#![cfg(loom)]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]
#![expect(
    clippy::arc_with_non_send_sync,
    reason = "loom checks the accesses of its threads to the memory"
)]

#[path = "../src/vcpus/thread/requests.rs"]
#[expect(dead_code, reason = "the models request only pauses")]
mod requests;
#[path = "../src/vcpus/thread/running.rs"]
mod running;

use std::sync::Arc;
use std::time::{Duration, Instant};

use kiln_hypervisor::{HypervisorError, VcpuInterrupter, VcpuStop};
use kiln_model_checking::{Event, Exploration, Mistake};
use loom::cell::UnsafeCell;
use loom::thread;

use crate::requests::{Request, Requests};
use crate::running::{Pause, Requested};
use crate::synchronization::{Receiver, Sender, channel};
use crate::vcpus::VcpuEventKind;

/// The primitives of loom, in place of `src/synchronization.rs`.
mod synchronization {
    pub(crate) use kiln_model_checking::{Receiver, Sender, channel};
}

/// The parent module of the files under test, in place of `src/vcpus.rs`.
mod vcpus {
    use std::time::Duration;

    use kiln_hypervisor::{HypervisorError, Vcpu};
    pub(crate) use kiln_vmm::VcpuEventKind;

    /// Loom has no time, so nothing polls.
    pub(crate) const PAUSE_POLL_TIME: Duration = Duration::ZERO;

    /// Any time but zero, which the channels of the models never exceed.
    pub(crate) const PAUSE_DELAY: Duration = Duration::from_secs(1);

    /// A preparation of a vCPU, which the models do not request.
    pub(crate) type Preparation = Box<dyn FnOnce(&dyn Vcpu) -> Result<(), HypervisorError> + Send>;

    /// A visit of a vCPU, which the models do not request.
    pub(crate) type Visit = Box<dyn FnOnce(&dyn Vcpu) + Send>;
}

/// A vCPU and the memory of its guest.
#[derive(Debug)]
struct Guest {
    /// Stops the vCPU.
    interruption: Event,
    /// The memory. Loom fails if an access is concurrent with a write.
    memory: UnsafeCell<()>,
}

impl Guest {
    /// Runs the vCPU until an interruption. The guest writes to its memory.
    fn run(&self) -> VcpuStop {
        self.memory.with_mut(|_| ());
        self.interruption.wait();
        VcpuStop::Interrupted
    }

    /// Runs the vCPU until the guest requests a reset.
    fn run_until_reset(&self) -> VcpuStop {
        self.memory.with_mut(|_| ());
        VcpuStop::Reset
    }
}

/// Starts the thread of a vCPU, like `vcpu_loop.rs`. The guest requests a reset in the first
/// `resets` runs. The receiver returns the events of the vCPU.
fn start(
    resets: usize,
) -> (
    Requests,
    Arc<Guest>,
    Receiver<VcpuEventKind>,
    thread::JoinHandle<()>,
) {
    let (mut requests, requested) = Requests::new();
    let guest = Arc::new(Guest {
        interruption: Event::new().unwrap(),
        memory: UnsafeCell::new(()),
    });
    let interruption = guest.interruption.try_clone().unwrap();
    requests.set_interrupter(Box::new(Interrupter(interruption)));
    let (sender, events) = channel();
    let handle = thread::spawn({
        let guest = Arc::clone(&guest);
        move || process_requests(&requested, &guest, resets, &sender)
    });
    (requests, guest, events, handle)
}

/// Processes requests until no more are possible.
fn process_requests(
    requested: &Requested,
    guest: &Guest,
    mut resets: usize,
    events: &Sender<VcpuEventKind>,
) {
    while let Some(request) = requested.next() {
        let pause = match request {
            Request::Resume => requested.run_until_pause(|| {
                let Some(left) = resets.checked_sub(1) else {
                    return Ok(guest.run());
                };
                resets = left;
                Ok(guest.run_until_reset())
            }),
            Request::Exclude => Pause::Excluded,
            _ => Pause::Requested(Ok(())),
        };
        if !requested.end(pause, |event| events.send(event).unwrap()) {
            return;
        }
    }
}

/// Interrupts a vCPU.
#[derive(Debug)]
struct Interrupter(Event);

impl VcpuInterrupter for Interrupter {
    fn interrupt(&self) -> Result<(), HypervisorError> {
        self.0.signal();
        Ok(())
    }
}

/// Pauses the vCPU, and reads the memory of the guest.
fn pause_and_save(requests: &mut Requests, guest: &Guest) {
    requests.interrupt_for(Request::Pause).unwrap().unwrap();
    wait_and_save(requests, guest);
}

/// Waits for the requested pause, and reads the memory of the guest.
fn wait_and_save(requests: &mut Requests, guest: &Guest) {
    let deadline = Instant::now() + Duration::from_secs(3600);
    assert!(requests.wait_until_paused(deadline, || ()));
    assert!(!requests.is_resumed());
    guest.memory.with(|_| ());
}

/// Ends the thread like the drop of its handle.
fn end(mut requests: Requests, thread: thread::JoinHandle<()>) {
    requests.close();
    requests.interrupt().unwrap();
    thread.join().unwrap();
}

/// Saves the guest twice. The vCPU runs before each.
fn pause_twice() {
    let (mut requests, guest, _events, thread) = start(0);
    for _ in 0..2 {
        assert!(requests.resume());
        pause_and_save(&mut requests, &guest);
    }
    end(requests, thread);
}

/// Ends the thread of a running vCPU.
fn end_while_running() {
    let (mut requests, _, _events, thread) = start(0);
    assert!(requests.resume());
    end(requests, thread);
}

/// The guest requests a reset while another thread pauses its vCPU. The interruption can arrive
/// after the vCPU has stopped, and then affects its next run.
fn pause_during_reset() {
    let (mut requests, guest, _events, thread) = start(1);
    for _ in 0..2 {
        assert!(requests.resume());
        pause_and_save(&mut requests, &guest);
    }
    end(requests, thread);
}

/// Begins a pause, and looks for its end without a wait before the one that completes it. Then
/// saves the guest again: a pause with two responses would end the next one too early.
fn begin_pause() {
    let (mut requests, guest, _events, thread) = start(0);
    assert!(requests.resume());
    requests.interrupt_for(Request::Pause).unwrap().unwrap();
    if !requests.is_pausing_after(Instant::now()) {
        guest.memory.with(|_| ());
    }
    // The second request of a pause has no effect.
    pause_and_save(&mut requests, &guest);
    assert!(requests.resume());
    pause_and_save(&mut requests, &guest);
    end(requests, thread);
}

/// Withdraws a vCPU from the guest. Its event must arrive after the response.
fn exclude() {
    let (mut requests, guest, events, thread) = start(0);
    assert!(requests.resume());
    requests.interrupt_for(Request::Exclude).unwrap().unwrap();
    assert!(matches!(events.recv().unwrap(), VcpuEventKind::Excluded));
    assert!(!requests.is_pausing_after(Instant::now()));
    guest.memory.with(|_| ());
    end(requests, thread);
}

#[test]
fn a_paused_vcpu_does_not_run() {
    for run in [
        pause_twice,
        pause_during_reset,
        begin_pause,
        exclude,
        end_while_running,
    ] {
        // All executions take 11 s, and find the same mistakes.
        let executions = Exploration::with_preemptions(3);
        assert!(!executions.can_deadlock(run));
        assert!(executions.with(Mistake::NoWakeups).can_deadlock(run));
    }
}
