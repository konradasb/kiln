//! Models of the joint flushes of a raw disk, checked with loom.
//!
//! In each model, the host has lost data before the first request, and reports this to one sync.
//! No flush may succeed that the driver has submitted before it could learn of the failure. In
//! addition, no two syncs may be in flight, each request has one result, and no task may sleep
//! while it has work: loom reports that as a deadlock.
//!
//! The models run the production code of the flushes: this crate includes `joint_flushes.rs`,
//! `durable_requests.rs` and `task/flushes.rs`. The other modules replace the rest of the device.
//!
//! ```bash
//! RUSTFLAGS="--cfg loom" cargo test -p kiln-block --test joint_flushes_model
//! ```
#![cfg(loom)]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

mod disk;
#[path = "../../src/durable_requests.rs"]
mod durable_requests;
#[path = "../../src/joint_flushes.rs"]
mod joint_flushes;
mod request;
mod system_calls;
mod task;

use std::io::ErrorKind;
use std::sync::Arc;

use kiln_model_checking::{Exploration, Mistake};
use loom::thread;

use crate::disk::Disk;
use crate::joint_flushes::SharedFlushes;
use crate::request::Status;
use crate::task::served_queue::{DriverQueue, Durability, FailedAnswers, ServedQueue};

/// The primitives of loom, in place of `src/synchronization.rs`.
mod synchronization {
    pub(crate) use kiln_model_checking::{AtomicU64, Event};
    pub(crate) use loom::sync::{Mutex, MutexGuard};
}

/// The device and its driver.
#[derive(Clone)]
struct Model {
    /// The disk.
    disk: Arc<Disk>,
    /// The flushes of all queues.
    shared: Arc<SharedFlushes>,
    /// The queues of the driver.
    queues: Vec<Arc<DriverQueue>>,
    /// How the driver makes its data durable.
    durability: Durability,
    /// When the driver receives the answers to requests that fail together.
    failed_answers: FailedAnswers,
}

impl Model {
    /// Returns a device with `count` empty queues, whose next syncs have these errors. The driver
    /// uses flushes.
    fn new(count: usize, errors: &[ErrorKind]) -> Self {
        Self {
            disk: Arc::new(Disk::new(errors)),
            shared: Arc::new(SharedFlushes::for_queues(count)),
            queues: (0..count).map(|_| Arc::new(DriverQueue::new())).collect(),
            durability: Durability::Flushes,
            failed_answers: FailedAnswers::First,
        }
    }

    /// Submits a request.
    fn submit(&self, queue: usize) {
        self.queues[queue].submit(&self.disk);
    }

    /// Returns the task of a queue.
    fn task(&self, queue: usize) -> ServedQueue {
        ServedQueue::new(
            queue,
            &self.queues,
            &self.shared,
            &self.disk,
            self.durability,
            self.failed_answers,
        )
    }

    /// Runs the task of a queue on a thread, which returns the queue at the end.
    fn start(
        &self,
        queue: usize,
        serve: impl FnOnce(&mut ServedQueue) + 'static,
    ) -> thread::JoinHandle<ServedQueue> {
        let mut task = self.task(queue);
        thread::spawn(move || {
            serve(&mut task);
            task
        })
    }
}

/// Two or more queues with a request each. The driver submits the last one at any time, and the
/// others before the tasks start. Returns whether a success was wrong.
fn has_wrong_success(count: usize, durability: Durability, failed_answers: FailedAnswers) -> bool {
    let model = Model {
        durability,
        failed_answers,
        ..Model::new(count, &[ErrorKind::Other])
    };
    (1..count).for_each(|queue| model.submit(queue - 1));
    let serve = |task: &mut ServedQueue| task.serve_requests(1);
    let tasks: Vec<_> = (0..count).map(|queue| model.start(queue, serve)).collect();
    model.submit(count - 1);
    let mut tasks: Vec<_> = tasks.into_iter().map(|task| task.join().unwrap()).collect();
    for (queue, task) in tasks.iter_mut().enumerate() {
        assert_eq!(task.results.len(), 1);
        // The driver has learned of the failure, so it can write the data again.
        task.serve_all();
        model.submit(queue);
        task.serve_requests(2);
        assert_eq!(task.results[1], Status::Done);
    }
    tasks.iter().any(|task| task.has_wrong_success)
}

/// Like [`has_wrong_success`], but the first queue begins a sync and then stops for a violation of
/// the protocol. The next syncs have these errors.
fn has_wrong_success_after_violation(count: usize, errors: &[ErrorKind]) -> bool {
    let model = Model::new(count, errors);
    (1..count).for_each(|queue| model.submit(queue - 1));
    let broken = model.start(0, ServedQueue::serve_until_violation);
    let serve = |task: &mut ServedQueue| task.serve_requests(1);
    let others: Vec<_> = (1..count).map(|queue| model.start(queue, serve)).collect();
    model.submit(count - 1);
    broken.join().unwrap();
    let mut others = others.into_iter();
    others.any(|task| task.join().unwrap().has_wrong_success)
}

/// Two queues whose device stops at any time, and then continues, with the failures of the first
/// session unless `forgets` is true. Returns whether a success was wrong.
fn has_wrong_success_after_stop(forgets: bool) -> bool {
    let model = Model::new(2, &[ErrorKind::Other]);
    let results = stop_during_requests(&model);
    model.queues.iter().for_each(|queue| queue.end_stop());
    if forgets {
        model.shared.begin_driver();
    }
    let mut has_wrong_success = false;
    for (queue, results) in results.into_iter().enumerate() {
        let mut task = model.task(queue);
        task.serve_requests(1 - results.len());
        has_wrong_success |= task.has_wrong_success;
    }
    has_wrong_success
}

/// Submits a request to each of two queues, and stops the device. Returns the results of each
/// queue. The other requests are still in the queues.
fn stop_during_requests(model: &Model) -> Vec<Vec<Status>> {
    model.submit(0);
    let serve = |task: &mut ServedQueue| task.serve_until_stop();
    let tasks: Vec<_> = (0..2).map(|queue| model.start(queue, serve)).collect();
    model.submit(1);
    model.queues.iter().for_each(|queue| queue.begin_stop());
    let tasks = tasks.into_iter().map(|task| task.join().unwrap());
    tasks
        .map(|task| {
            assert!(!task.has_wrong_success);
            task.results
        })
        .collect()
}

/// Queues with a request each, whose disk is in a passed file that the VMM syncs at the same time.
/// Returns whether a success was wrong.
fn has_wrong_success_during_sync_by_vmm(count: usize) -> bool {
    let model = Model::new(count, &[ErrorKind::Other]);
    (0..count).for_each(|queue| model.submit(queue));
    let serve = |task: &mut ServedQueue| task.serve_requests(1);
    let tasks: Vec<_> = (0..count).map(|queue| model.start(queue, serve)).collect();
    model.disk.sync_by_vmm();
    let mut tasks = tasks.into_iter();
    tasks.any(|task| task.join().unwrap().has_wrong_success)
}

/// All executions of a model of two queues with at most three preemptions.
fn two_queues() -> Exploration {
    Exploration::with_preemptions(3)
}

#[test]
fn no_request_from_before_a_failure_succeeds() {
    for durability in [Durability::Flushes, Durability::Writes] {
        let run = |answers| move || has_wrong_success(2, durability, answers);
        assert!(!two_queues().can_happen(run(FailedAnswers::First)));
        assert!(two_queues().can_happen(run(FailedAnswers::Last)));
        let relaxed = two_queues().with(Mistake::RelaxedOrderings);
        assert!(relaxed.can_happen(run(FailedAnswers::First)));
    }
}

/// The executions of a model with a stop, which has many more steps. All mistakes that were tried
/// need at most two preemptions.
fn two_queues_during_stop() -> Exploration {
    Exploration::with_preemptions(2)
}

/// Three queues have too many executions for three preemptions.
#[test]
fn a_failure_reaches_three_queues() {
    let three_queues = Exploration::with_preemptions(2);
    assert!(
        !three_queues
            .can_happen(|| { has_wrong_success(3, Durability::Flushes, FailedAnswers::First) })
    );
    let errors = &[ErrorKind::Interrupted, ErrorKind::Other];
    assert!(!three_queues.can_happen(|| has_wrong_success_after_violation(3, errors)));
}

#[test]
fn the_end_of_a_sync_wakes_the_waiting_queues() {
    let run = || _ = has_wrong_success(2, Durability::Flushes, FailedAnswers::First);
    assert!(!two_queues().can_deadlock(run));
    assert!(two_queues().with(Mistake::NoWakeups).can_deadlock(run));
}

#[test]
fn a_flush_waits_for_a_sync_by_the_vmm() {
    for count in [1, 2] {
        assert!(!two_queues().can_happen(move || has_wrong_success_during_sync_by_vmm(count)));
    }
    let without_wakeups = two_queues().with(Mistake::NoWakeups);
    assert!(without_wakeups.can_deadlock(|| _ = has_wrong_success_during_sync_by_vmm(1)));
}

#[test]
fn another_queue_repeats_the_sync_of_a_broken_queue() {
    // After a temporary error, the host still has to report the lost data.
    let all_errors: [&[_]; 2] = [
        &[ErrorKind::Other],
        &[ErrorKind::Interrupted, ErrorKind::Other],
    ];
    for errors in all_errors {
        let run = || has_wrong_success_after_violation(2, errors);
        assert!(!two_queues().can_happen(run));
        let without_wakeups = two_queues().with(Mistake::NoWakeups);
        assert!(without_wakeups.can_deadlock(move || _ = run()));
    }
}

#[test]
fn a_failure_affects_requests_that_stay_in_a_queue_during_a_stop() {
    assert!(!two_queues_during_stop().can_happen(|| has_wrong_success_after_stop(false)));
    assert!(two_queues_during_stop().can_happen(|| has_wrong_success_after_stop(true)));
}

#[test]
fn a_failure_does_not_affect_the_next_driver() {
    assert!(!two_queues_during_stop().can_happen(|| {
        let model = Model::new(2, &[ErrorKind::Other]);
        let results = stop_during_requests(&model);
        for queue in &model.queues {
            queue.clear();
            queue.end_stop();
        }
        model.shared.begin_driver();
        model.submit(1);
        let mut task = model.task(1);
        task.serve_requests(1);
        // Without a request in the first session, the host still has to report the lost data.
        let has_failed = results.iter().any(|results| !results.is_empty());
        has_failed && task.results != [Status::Done]
    }));
}
