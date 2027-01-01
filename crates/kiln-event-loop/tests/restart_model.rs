//! Models of the stop and the restart of a task, checked with loom.
//!
//! A device returns its queues for a snapshot, a reset or a new session. The queues must arrive
//! after the last operation in flight, and no command to the worker may be lost: loom reports the
//! endless wait for its effect as a deadlock. After a cancelled stop, the task must also find the
//! work that arrived in the meantime.
//!
//! The models run the production code of the event loop and of the handles to its tasks. Like an
//! edge-triggered `epoll`, their poller reports each signal once.
//!
//! ```bash
//! RUSTFLAGS="--cfg loom" cargo test -p kiln-event-loop --test restart_model
//! ```
#![cfg(loom)]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

#[path = "../src/worker/event_loop.rs"]
mod event_loop;
#[path = "../src/worker/handles.rs"]
#[expect(
    dead_code,
    unreachable_pub,
    reason = "the library exports the included file"
)]
mod handles;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use kiln_event_loop::{Progress, Task, Token, Wakeup};
use kiln_model_checking::{AtomicBool, Exploration, Mistake, Sender, channel};
use loom::thread;

use crate::event_loop::EventLoop;
use crate::handles::{Command, Commands, PreparedTask, RunningTask};
use crate::sources::TaskId;
use crate::synchronization::Event;
use crate::system::Poller;

/// The primitives of loom, in place of `src/synchronization.rs`.
mod synchronization {
    use std::sync::Arc;

    pub(crate) use kiln_model_checking::{Receiver, Sender, channel};

    use crate::sources::TaskId;
    use crate::system::Poller;

    /// An event that a poller watches.
    #[derive(Debug)]
    pub(crate) struct Event {
        /// The poller.
        pub(crate) poller: Arc<Poller>,
        /// The task that the event wakes up.
        pub(crate) task: TaskId,
    }

    impl Event {
        pub(crate) fn signal(&self) {
            self.poller.report(self.task);
        }
    }
}

/// The identifiers of tasks, in place of `src/sources.rs`. Each task has one source.
mod sources {
    use kiln_event_loop::Token;

    /// The identifier of a task.
    #[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
    pub(crate) struct TaskId(pub(crate) u64);

    impl TaskId {
        /// The worker itself.
        pub(crate) const WORKER: Self = Self(0);

        /// Returns the task of a report.
        pub(crate) fn from_event_data(data: u64) -> (Self, Token) {
            (Self(data), Token(0))
        }
    }
}

/// The wait for events, in place of `src/epoll.rs`.
mod system {
    use std::collections::BTreeSet;
    use std::io;
    use std::mem::take;
    use std::time::Duration;

    use loom::sync::Mutex;

    use crate::sources::TaskId;

    /// The signals that the event loop has not received yet.
    #[derive(Debug)]
    pub(crate) struct Poller {
        /// The tasks with a signal.
        signalled: Mutex<BTreeSet<u64>>,
        /// Wakes the event loop.
        wakeup: kiln_model_checking::Event,
    }

    /// The signals of the last wait.
    #[derive(Debug)]
    pub(crate) struct Reports(BTreeSet<u64>);

    impl Poller {
        /// Returns a poller without signals.
        pub(crate) fn new() -> Self {
            Self {
                signalled: Mutex::new(BTreeSet::new()),
                wakeup: kiln_model_checking::Event::new().unwrap(),
            }
        }

        /// Reports the event of this task.
        pub(crate) fn report(&self, task: TaskId) {
            self.signalled.lock().unwrap().insert(task.0);
            self.wakeup.signal();
        }

        /// Waits for a signal, without an end unless the timeout is zero.
        pub(crate) fn wait(
            &self,
            timeout: Option<Duration>,
            reports: &mut Reports,
        ) -> io::Result<()> {
            loop {
                reports.0 = take(&mut *self.signalled.lock().unwrap());
                if !reports.0.is_empty() || timeout == Some(Duration::ZERO) {
                    return Ok(());
                }
                self.wakeup.wait();
            }
        }
    }

    impl Reports {
        /// Returns no signals.
        pub(crate) fn new() -> Self {
            Self(BTreeSet::new())
        }

        /// Returns whether there are no signals.
        pub(crate) fn is_empty(&self) -> bool {
            self.0.is_empty()
        }

        /// Returns the tasks with a signal.
        pub(crate) fn sources(&self) -> impl Iterator<Item = u64> {
            self.0.iter().copied()
        }
    }
}

/// A registered source, in place of that in `src/sources.rs`.
struct Source<Of>(Of);

/// A worker.
struct Worker {
    /// The files that it watches.
    poller: Arc<Poller>,
    /// The channel for its commands.
    commands: Arc<Commands>,
    /// Its thread.
    thread: thread::JoinHandle<()>,
}

impl Worker {
    /// Starts a worker.
    fn start() -> Self {
        let poller = Arc::new(Poller::new());
        let event = Arc::new(event(&poller, TaskId::WORKER));
        let (sender, receiver) = channel();
        let wakeups = Source(Arc::clone(&event));
        let event_loop = EventLoop::new(Arc::clone(&poller), receiver, wakeups);
        Self {
            poller,
            commands: Arc::new(Commands::new(sender, event)),
            thread: thread::spawn(move || event_loop.run()),
        }
    }

    /// Runs a task with this identifier.
    fn run<T: Task>(&self, id: TaskId, task: T) -> RunningTask<T::Output> {
        PreparedTask::new(id, task, Arc::clone(&self.commands)).run()
    }

    /// Ends the worker like its drop.
    fn end(self) {
        self.commands.send(Command::Quit);
        self.thread.join().unwrap();
    }
}

/// Returns the event of a task.
fn event(poller: &Arc<Poller>, task: TaskId) -> Event {
    Event {
        poller: Arc::clone(poller),
        task,
    }
}

/// A task with one request, which the storage completes.
struct RequestInFlight {
    /// Whether the storage has completed the request.
    is_complete: Arc<AtomicBool>,
    /// Whether the task has found the completion.
    is_idle: bool,
}

impl Task for RequestInFlight {
    type Output = ();

    fn run(&mut self, _wakeup: Wakeup) -> Progress {
        self.is_idle = self.is_complete.load(Ordering::Acquire);
        Progress::Waiting
    }

    fn is_idle(&self) -> bool {
        self.is_idle
    }

    fn finish(self) {}
}

/// Stops a task with a request in flight, and then runs the task of the next session.
fn restart() {
    let worker = Worker::start();
    let is_complete = Arc::new(AtomicBool::new(false));
    let first = worker.run(
        TaskId(1),
        RequestInFlight {
            is_complete: Arc::clone(&is_complete),
            is_idle: false,
        },
    );
    let storage = {
        let (event, is_complete) = (event(&worker.poller, TaskId(1)), Arc::clone(&is_complete));
        thread::spawn(move || {
            is_complete.store(true, Ordering::Release);
            event.signal();
        })
    };
    first.stop().recv().unwrap();
    assert!(
        is_complete.load(Ordering::Relaxed),
        "a request is in flight"
    );
    let second = worker.run(
        TaskId(2),
        RequestInFlight {
            is_complete,
            is_idle: false,
        },
    );
    second.stop().recv().unwrap();
    storage.join().unwrap();
    worker.end();
}

/// A task that answers a request, but not while it is stopping.
struct Answering {
    /// Whether the driver has sent the request.
    is_requested: Arc<AtomicBool>,
    /// Receives the answer. It is `None` after the answer.
    answer: Option<Sender<()>>,
    /// Whether the task is stopping.
    is_stopping: bool,
}

impl Task for Answering {
    type Output = ();

    fn run(&mut self, _wakeup: Wakeup) -> Progress {
        if !self.is_stopping
            && self.is_requested.load(Ordering::Acquire)
            && let Some(answer) = self.answer.take()
        {
            answer.send(()).unwrap();
        }
        Progress::Waiting
    }

    fn begin_stop(&mut self) {
        self.is_stopping = true;
    }

    fn cancel_stop(&mut self) {
        self.is_stopping = false;
    }

    /// Another request is in flight until the answer, so the stop can be cancelled.
    fn is_idle(&self) -> bool {
        self.answer.is_none()
    }

    fn finish(self) {}
}

/// Cancels a stop while the driver sends a request.
fn cancel_stop() {
    let worker = Worker::start();
    let is_requested = Arc::new(AtomicBool::new(false));
    let (answer, answers) = channel();
    let task = worker.run(
        TaskId(1),
        Answering {
            is_requested: Arc::clone(&is_requested),
            answer: Some(answer),
            is_stopping: false,
        },
    );
    let driver = {
        let event = event(&worker.poller, TaskId(1));
        thread::spawn(move || {
            is_requested.store(true, Ordering::Release);
            event.signal();
        })
    };
    let (stopping, output) = task.begin_stop();
    let task = stopping.go_on(output);
    answers.recv().unwrap();
    task.stop().recv().unwrap();
    driver.join().unwrap();
    worker.end();
}

#[test]
fn no_command_to_a_worker_is_lost() {
    for run in [restart, cancel_stop] {
        // These executions suffice for commands that are lost or reordered. Those with a third
        // preemption take 8 s.
        let executions = Exploration::with_preemptions(2);
        assert!(!executions.can_deadlock(run));
        assert!(executions.with(Mistake::NoWakeups).can_deadlock(run));
    }
}
