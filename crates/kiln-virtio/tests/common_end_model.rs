//! Models of the end of a session with several tasks, checked with loom.
//!
//! A cancelled stop must find either all tasks or none. In both cases, no worker may sleep while a
//! task can end: loom reports that as a deadlock.
//!
//! The models run the production code of the common end. Their workers follow the order of the
//! steps in `kiln-event-loop`.
//!
//! ```bash
//! RUSTFLAGS="--cfg loom" cargo test -p kiln-virtio --test common_end_model
//! ```
#![cfg(loom)]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

#[path = "../src/session_runner/common_end.rs"]
mod common_end;

use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::sync::Arc;
use std::sync::atomic::{self, Ordering};

use kiln_event_loop::{Progress, Task, Wakeup};
use kiln_model_checking::{Event, Exploration, Mistake};
use loom::sync::Mutex;
use loom::sync::atomic::AtomicBool;
use loom::thread;

use crate::common_end::{CommonEnd, Member};
use crate::synchronization::TaskWaker;

/// The primitives of loom, in place of `src/synchronization.rs`.
mod synchronization {
    use std::sync::Arc;

    pub(crate) use loom::sync::{Mutex, MutexGuard};

    use crate::{Command, Commands};

    /// The handle to a task of the model.
    #[derive(Debug)]
    pub(crate) struct TaskWaker(pub(crate) Arc<Commands>);

    impl TaskWaker {
        pub(crate) fn wake(&self) {
            self.0.add(Command::Wake);
            self.0.event.signal();
        }
    }
}

/// A command to a worker.
#[derive(Clone, Copy, Debug)]
enum Command {
    /// Stop the task.
    Stop,
    /// Cancel the stop.
    GoOn,
    /// Check whether the task can end.
    Wake,
}

/// The commands to the worker of a task.
#[derive(Debug)]
struct Commands {
    /// The commands.
    queue: Mutex<VecDeque<Command>>,
    /// Wakes the worker.
    event: Event,
}

impl Commands {
    /// Returns an empty queue.
    fn new() -> Self {
        Self {
            queue: Mutex::new(VecDeque::new()),
            event: Event::new().unwrap(),
        }
    }

    /// Adds a command without a signal.
    fn add(&self, command: Command) {
        self.queue.lock().unwrap().push_back(command);
    }

    /// Sends a command from the owner of the session.
    fn send(&self, command: Command) {
        self.add(command);
        self.event.signal_always();
    }
}

/// A task that can have a request in flight.
struct RequestInFlight {
    /// The number of runs until the request is complete.
    remaining: usize,
    /// Whether the storage completes requests.
    storage_responds: Arc<AtomicBool>,
    /// Whether the task is stopping, and begins no request.
    is_stopping: bool,
    /// Whether the driver has sent another request, which the task begins after a cancelled stop.
    has_next: bool,
}

impl Task for RequestInFlight {
    type Output = ();

    fn run(&mut self, _wakeup: Wakeup) -> Progress {
        if self.storage_responds.load(Ordering::Acquire) {
            self.remaining = self.remaining.saturating_sub(1);
        }
        if self.has_next && !self.is_stopping {
            self.has_next = false;
            self.remaining = 1;
        }
        Progress::Waiting
    }

    fn begin_stop(&mut self) {
        self.is_stopping = true;
    }

    fn cancel_stop(&mut self) {
        self.is_stopping = false;
    }

    fn is_idle(&self) -> bool {
        self.remaining == 0
    }

    fn finish(self) {}
}

/// A session with one task in each worker.
struct Session {
    /// The common end of the tasks.
    end: Arc<CommonEnd>,
    /// The commands to each worker.
    workers: Vec<Arc<Commands>>,
    /// Whether the storage completes requests.
    storage_responds: Arc<AtomicBool>,
    /// Whether a task has ended. This atomic of the standard library adds no executions.
    has_ended: Arc<atomic::AtomicBool>,
    /// The threads of the workers.
    threads: Vec<thread::JoinHandle<()>>,
}

impl Session {
    /// Starts a task for each of these numbers of runs until its request is complete.
    fn start<const COUNT: usize>(run_counts: [usize; COUNT]) -> Self {
        Self::start_with(run_counts, None)
    }

    /// Like [`Self::start`], with another request for the task at index `next`.
    fn start_with<const COUNT: usize>(run_counts: [usize; COUNT], next: Option<usize>) -> Self {
        let end = Arc::new(CommonEnd::default());
        let storage_responds = Arc::new(AtomicBool::new(true));
        let tasks = run_counts.into_iter().enumerate();
        let tasks = tasks.map(|(index, remaining)| {
            end.add(RequestInFlight {
                remaining,
                storage_responds: Arc::clone(&storage_responds),
                is_stopping: false,
                has_next: next == Some(index),
            })
        });
        let tasks: Vec<_> = tasks.collect();
        let workers = run_counts.map(|_| Arc::new(Commands::new()));
        let wakers = workers.iter().map(|worker| TaskWaker(Arc::clone(worker)));
        end.set_wakers(wakers.collect());
        let has_ended = Arc::new(atomic::AtomicBool::new(false));
        let threads = tasks.into_iter().zip(&workers).map(|(task, commands)| {
            let (commands, has_ended) = (Arc::clone(commands), Arc::clone(&has_ended));
            thread::spawn(move || {
                work(task, &commands);
                has_ended.store(true, Ordering::SeqCst);
            })
        });
        Self {
            threads: threads.collect(),
            end,
            workers: workers.into(),
            storage_responds,
            has_ended,
        }
    }

    /// Stops all tasks, like `SessionRunner::stop`.
    fn stop(&self) {
        self.end.begin();
        for worker in &self.workers {
            worker.send(Command::Stop);
        }
    }

    /// Cancels the stop like `SessionRunner::cancel_stop`. Returns whether the tasks go on.
    fn cancel_stop(&self) -> bool {
        let goes_on = self.end.cancel();
        if goes_on {
            for worker in &self.workers {
                worker.send(Command::GoOn);
            }
        }
        goes_on
    }

    /// Waits for the end of all tasks.
    fn join(self) {
        for thread in self.threads {
            thread.join().unwrap();
        }
    }
}

/// Runs a task until it ends, like the event loop of a worker.
fn work(task: Member<RequestInFlight>, commands: &Commands) {
    // The drop of a task takes a lock, which loom does not permit during the panic for a deadlock.
    let mut task = ManuallyDrop::new(task);
    let (mut is_stopping, mut must_run) = (false, false);
    loop {
        if must_run {
            must_run = false;
            let _ = task.run(Wakeup::Continue);
        }
        loop {
            let next = commands.queue.lock().unwrap().pop_front();
            match next {
                Some(Command::Stop) => {
                    task.begin_stop();
                    is_stopping = true;
                    must_run |= !task.is_idle();
                }
                Some(Command::GoOn) => {
                    task.cancel_stop();
                    is_stopping = false;
                    must_run = true;
                }
                Some(Command::Wake) => must_run = true,
                None => break,
            }
        }
        if is_stopping && task.is_idle() {
            ManuallyDrop::into_inner(task).finish();
            return;
        }
        if !must_run {
            commands.event.wait();
        }
    }
}

/// Stops a session, cancels the stop at any time, and stops it again.
fn stop_twice<const COUNT: usize>(run_counts: [usize; COUNT]) {
    let session = Session::start(run_counts);
    session.stop();
    if session.cancel_stop() {
        assert!(!session.has_ended.load(Ordering::SeqCst), "a task is lost");
        session.stop();
    }
    session.join();
}

#[test]
fn a_cancelled_stop_finds_all_tasks_or_none() {
    let executions = Exploration::with_preemptions(2);
    for run_counts in [[0, 0], [0, 1]] {
        assert!(!executions.can_deadlock(move || stop_twice(run_counts)));
    }
}

/// Three tasks have too many executions for two preemptions.
#[test]
fn a_cancelled_stop_of_three_tasks_finds_all_or_none() {
    let executions = Exploration::with_preemptions(1);
    assert!(!executions.can_deadlock(|| stop_twice([0, 1, 0])));
}

/// A cancelled stop is followed by another one, maybe before a task has noticed the first. In the
/// meantime, a task can begin a request that the storage does not complete. If the second stop
/// cannot be cancelled, all tasks must end without this request.
#[test]
fn a_second_stop_does_not_count_the_idle_tasks_of_the_first() {
    let stop_again = || {
        let session = Session::start_with([0, 0], Some(1));
        session.storage_responds.store(false, Ordering::Release);
        session.stop();
        if session.cancel_stop() {
            session.stop();
            if session.cancel_stop() {
                session.storage_responds.store(true, Ordering::Release);
                session.stop();
            }
        }
        session.join();
    };
    let executions = Exploration::with_preemptions(2);
    assert!(!executions.can_deadlock(stop_again));
}

#[test]
fn the_last_idle_task_wakes_the_others() {
    let stop = || {
        let session = Session::start([0, 1]);
        session.stop();
        session.join();
    };
    let executions = Exploration::with_preemptions(3);
    assert!(!executions.can_deadlock(stop));
    assert!(executions.with(Mistake::NoWakeups).can_deadlock(stop));
}

#[test]
fn a_released_task_does_not_wait_for_a_request_of_another() {
    let release = || {
        let mut session = Session::start([0, 1]);
        session.storage_responds.store(false, Ordering::Release);
        session.stop();
        session.end.release();
        session.threads.remove(0).join().unwrap();
        session.storage_responds.store(true, Ordering::Release);
        session.workers[1].send(Command::Wake);
        session.join();
    };
    let executions = Exploration::with_preemptions(2);
    assert!(!executions.can_deadlock(release));
    assert!(executions.with(Mistake::NoWakeups).can_deadlock(release));
}
