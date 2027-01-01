//! The commands to a worker, and the handles with which other threads control its tasks.

use std::sync::Arc;

use super::event_loop::{ErasedTask, TaskWithOutput};
use crate::Task;
use crate::sources::TaskId;
use crate::synchronization::{Event, Receiver, Sender, channel};

/// A command from another thread to a worker.
pub(super) enum Command {
    /// Run a new task.
    Run(TaskId, Box<dyn ErasedTask>),
    /// Stop a task.
    Stop(TaskId),
    /// Cancel the stop of a task.
    GoOn(TaskId),
    /// Run a task, which then checks all its sources.
    Wake(TaskId),
    /// End the thread.
    Quit,
}

/// The channel for commands to a worker.
#[derive(Debug)]
pub(super) struct Commands {
    /// The queue of commands.
    sender: Sender<Command>,
    /// The event that wakes up the worker after each command.
    event: Arc<Event>,
}

impl Commands {
    /// Returns the channel with this sender. The event must wake up the worker.
    pub(super) fn new(sender: Sender<Command>, event: Arc<Event>) -> Self {
        Self { sender, event }
    }

    /// Sends a command. It has no effect if the thread has ended.
    pub(super) fn send(&self, command: Command) {
        // The worker checks for commands only after the event.
        if self.sender.send(command).is_ok() {
            self.event.signal();
        }
    }
}

/// A task that has registered its sources, and does not run yet.
#[derive(Debug)]
#[must_use = "the task does not run yet"]
pub struct PreparedTask<T> {
    /// The identifier of the task.
    id: TaskId,
    /// The task.
    task: T,
    /// The channel to its worker.
    commands: Arc<Commands>,
}

impl<T: Task> PreparedTask<T> {
    /// Returns a task that has registered its sources with this identifier.
    pub(super) fn new(id: TaskId, task: T, commands: Arc<Commands>) -> Self {
        Self { id, task, commands }
    }

    /// Passes the task to its worker.
    pub fn run(self) -> RunningTask<T::Output> {
        let Self { id, task, commands } = self;
        let (sender, output) = channel();
        let task = Box::new(TaskWithOutput::new(task, sender));
        commands.send(Command::Run(id, task));
        let stop = StopWhenDropped { id, commands };
        RunningTask { stop, output }
    }

    /// Ends the task, which has never run, and returns its output.
    pub fn finish(self) -> T::Output {
        self.task.finish()
    }
}

/// A handle to a running task, which stops when this is dropped.
#[derive(Debug)]
#[must_use = "the task stops when this is dropped"]
pub struct RunningTask<Output> {
    /// Stops the task on drop.
    stop: StopWhenDropped,
    /// Receives the output.
    output: Receiver<Output>,
}

impl<Output> RunningTask<Output> {
    /// Makes the task check all its sources soon, even during a pause.
    pub fn wake(&self) {
        self.waker().wake();
    }

    /// Returns a handle that wakes the task, for other threads and tasks.
    #[must_use]
    pub fn waker(&self) -> TaskWaker {
        TaskWaker {
            id: self.stop.id,
            commands: Arc::clone(&self.stop.commands),
        }
    }

    /// Asks the task to stop. The returned channel receives its output once no operation is in
    /// flight, or is disconnected if the worker ends earlier.
    #[must_use = "the output arrives later"]
    pub fn stop(self) -> Receiver<Output> {
        self.begin_stop().1
    }

    /// Asks the task to stop as [`Self::stop`] does, and also returns a handle to cancel that.
    #[must_use = "the output arrives later"]
    pub fn begin_stop(self) -> (StoppingTask, Receiver<Output>) {
        let Self { stop, output } = self;
        let stopping = StoppingTask {
            id: stop.id,
            commands: Arc::clone(&stop.commands),
        };
        drop(stop);
        (stopping, output)
    }
}

/// A handle that wakes a task. It does not keep the task running.
#[derive(Debug)]
pub struct TaskWaker {
    /// The identifier of the task.
    id: TaskId,
    /// The channel to its worker.
    commands: Arc<Commands>,
}

impl TaskWaker {
    /// Makes the task check all its sources soon, even during a pause. If the task is stopping, its
    /// worker also checks whether the task is idle. This has no effect if the task has ended.
    pub fn wake(&self) {
        self.commands.send(Command::Wake(self.id));
    }
}

/// A handle to a stopping task, which may still have operations in flight.
#[derive(Debug)]
pub struct StoppingTask {
    /// The identifier of the task.
    id: TaskId,
    /// The channel to its worker.
    commands: Arc<Commands>,
}

impl StoppingTask {
    /// Cancels the stop, without waiting for the worker, which another task may block.
    ///
    /// This has no effect if the task has already stopped. The next stop then returns its output. A
    /// caller that must know this has to agree with the task on the end, as
    /// [`Task::is_idle`] allows.
    pub fn go_on<Output>(self, output: Receiver<Output>) -> RunningTask<Output> {
        let Self { id, commands } = self;
        commands.send(Command::GoOn(id));
        let stop = StopWhenDropped { id, commands };
        RunningTask { stop, output }
    }
}

/// Stops a task on drop.
#[derive(Debug)]
struct StopWhenDropped {
    /// The identifier of the task.
    id: TaskId,
    /// The channel to its worker.
    commands: Arc<Commands>,
}

impl Drop for StopWhenDropped {
    fn drop(&mut self) {
        self.commands.send(Command::Stop(self.id));
    }
}
