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
#[expect(dead_code, reason = "the models have only one event for each task")]
mod joint_flushes;
mod request;
mod synchronization;
mod system_calls;
mod task;

use std::io::ErrorKind;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use loom::model::Builder;
use loom::thread;

use crate::disk::Disk;
use crate::joint_flushes::SharedFlushes;
use crate::request::Status;
use crate::synchronization::{Mistake, make};
use crate::task::served_queue::{DriverQueue, Durability, ServedQueue};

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
    /// The mistake in all threads.
    mistake: Option<Mistake>,
}

impl Model {
    /// Returns a device with `count` empty queues, whose next syncs have these errors.
    fn new(
        count: usize,
        errors: &[ErrorKind],
        durability: Durability,
        mistake: Option<Mistake>,
    ) -> Self {
        make(mistake);
        Self {
            disk: Arc::new(Disk::new(errors)),
            shared: Arc::new(SharedFlushes::for_queues(count)),
            queues: (0..count).map(|_| Arc::new(DriverQueue::new())).collect(),
            durability,
            mistake,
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
        )
    }

    /// Runs the task of a queue on a thread, which returns the queue at the end.
    fn start(
        &self,
        queue: usize,
        serve: impl FnOnce(&mut ServedQueue) + 'static,
    ) -> thread::JoinHandle<ServedQueue> {
        let (mut task, mistake) = (self.task(queue), self.mistake);
        thread::spawn(move || {
            make(mistake);
            serve(&mut task);
            task
        })
    }
}

/// Two or more queues with a request each. The driver submits the last one at any time, and the
/// others before the tasks start. Returns whether a success was wrong.
fn has_wrong_success(count: usize, durability: Durability, mistake: Option<Mistake>) -> bool {
    let model = Model::new(count, &[ErrorKind::Other], durability, mistake);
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
fn has_wrong_success_after_violation(
    count: usize,
    errors: &[ErrorKind],
    mistake: Option<Mistake>,
) -> bool {
    let model = Model::new(count, errors, Durability::Flushes, mistake);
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
    let model = Model::new(2, &[ErrorKind::Other], Durability::Flushes, None);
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

/// Returns whether `model` returns `true` in any execution with up to `preemptions` preemptions.
fn can_happen(preemptions: usize, model: impl Fn() -> bool + Send + Sync + 'static) -> bool {
    let has_happened = Arc::new(AtomicBool::new(false));
    let result = Arc::clone(&has_happened);
    let mut builder = Builder::new();
    builder.preemption_bound = Some(preemptions);
    builder.check(move || {
        if model() {
            result.store(true, Ordering::Relaxed);
        }
    });
    has_happened.load(Ordering::Relaxed)
}

/// Returns whether all tasks of `model` can sleep at the same time.
fn can_sleep_forever(model: impl Fn() + Send + Sync + 'static) -> bool {
    let result = catch_unwind(AssertUnwindSafe(|| {
        can_happen(3, move || {
            model();
            false
        })
    }));
    let Err(panic) = result else {
        return false;
    };
    let message = panic.downcast_ref::<String>();
    assert!(message.is_some_and(|message| message.contains("deadlock")));
    true
}

#[test]
fn no_request_from_before_a_failure_succeeds() {
    for durability in [Durability::Flushes, Durability::Writes] {
        let check = |mistake| can_happen(3, move || has_wrong_success(2, durability, mistake));
        assert!(!check(None), "{durability:?}");
        for mistake in [Mistake::RelaxedFailures, Mistake::LateAnswers] {
            assert!(check(Some(mistake)), "{durability:?} with {mistake:?}");
        }
    }
}

/// Three tasks have too many executions for three preemptions.
#[test]
fn a_failure_reaches_three_queues() {
    assert!(!can_happen(2, || {
        has_wrong_success(3, Durability::Flushes, None)
    }));
    let errors = &[ErrorKind::Interrupted, ErrorKind::Other];
    assert!(!can_happen(2, || {
        has_wrong_success_after_violation(3, errors, None)
    }));
}

#[test]
fn the_end_of_a_sync_wakes_the_waiting_queues() {
    let run = |mistake| move || _ = has_wrong_success(2, Durability::Flushes, mistake);
    assert!(!can_sleep_forever(run(None)));
    assert!(can_sleep_forever(run(Some(Mistake::NoWakeup))));
}

#[test]
fn another_queue_repeats_the_sync_of_a_broken_queue() {
    // After a temporary error, the host still has to report the lost data.
    let all_errors: [&[_]; 2] = [
        &[ErrorKind::Other],
        &[ErrorKind::Interrupted, ErrorKind::Other],
    ];
    for errors in all_errors {
        assert!(!can_happen(3, || has_wrong_success_after_violation(
            2, errors, None
        )));
        let sleeps = can_sleep_forever(|| {
            has_wrong_success_after_violation(2, errors, Some(Mistake::NoWakeup));
        });
        assert!(sleeps, "{errors:?}");
    }
}

#[test]
fn a_failure_affects_requests_that_stay_in_a_queue_during_a_stop() {
    assert!(!can_happen(3, || has_wrong_success_after_stop(false)));
    assert!(can_happen(3, || has_wrong_success_after_stop(true)));
}

#[test]
fn a_failure_does_not_affect_the_next_driver() {
    assert!(!can_happen(3, || {
        let model = Model::new(2, &[ErrorKind::Other], Durability::Flushes, None);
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
