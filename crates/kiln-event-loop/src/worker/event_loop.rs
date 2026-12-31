//! The event loop that the thread of a worker runs.

use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use kiln_event::Event;

use super::Command;
use crate::sources::TaskId;
use crate::system::{Poller, Reports};
use crate::{Progress, Source, Task, Token, Wakeup};

/// Runs tasks, and reports the events of their sources to them.
pub(super) struct EventLoop {
    /// The files that the loop watches.
    poller: Arc<Poller>,
    /// The commands from other threads. Each is followed by a signal of the event below.
    commands: Receiver<Command>,
    /// The event for commands. The field keeps it registered.
    _wakeups: Source<Arc<Event>>,
    /// The tasks.
    tasks: BTreeMap<TaskId, RunState>,
    /// The reports of the last wait.
    reports: Reports,
}

/// The result of one turn of the loop.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Turn {
    /// The timeout passed without any work.
    Idle,
    /// The loop did some work, and may have more.
    Busy,
    /// The loop received the command to quit.
    Over,
}

/// A task with its state in the loop.
struct RunState {
    /// The task.
    task: Box<dyn ErasedTask>,
    /// The result of its last run.
    progress: Progress,
    /// Whether the task has been asked to stop.
    is_stopping: bool,
}

impl RunState {
    /// Runs the task for an event of a source. A task that already had more work keeps that state.
    fn wake(&mut self, token: Token) {
        let progress = self.task.run(Wakeup::Ready(token));
        if self.progress != Progress::More {
            self.progress = progress;
        }
    }

    /// Asks the task to stop. If the task is not idle then, it runs again, because the request may
    /// have created new work, such as a new connection.
    fn stop(&mut self) {
        self.task.begin_stop();
        self.is_stopping = true;
        if !self.task.is_idle() {
            self.progress = Progress::More;
        }
    }

    /// Cancels the stop of the task.
    fn cancel_stop(&mut self) {
        self.task.cancel_stop();
        self.is_stopping = false;
        // The task may have ignored events of its sources while it was stopping.
        self.progress = Progress::More;
    }

    /// Returns the time until the task can continue without an event, or `None` if it needs one.
    fn time_left(&self) -> Option<Duration> {
        match self.progress {
            Progress::More => Some(Duration::ZERO),
            Progress::Paused(end) => Some(end.saturating_duration_since(Instant::now())),
            Progress::Waiting => None,
        }
    }

    /// Runs the task to continue its remaining work.
    fn go_on(&mut self) {
        self.progress = self.task.run(Wakeup::Continue);
    }
}

impl EventLoop {
    /// Returns a loop without tasks.
    pub(super) fn new(
        poller: Arc<Poller>,
        commands: Receiver<Command>,
        wakeups: Source<Arc<Event>>,
    ) -> Self {
        Self {
            poller,
            commands,
            _wakeups: wakeups,
            tasks: BTreeMap::new(),
            reports: Reports::new(),
        }
    }

    /// Runs until the command to quit.
    pub(super) fn run(mut self) {
        while self.turn(None) != Turn::Over {}
    }

    /// Waits for work, for at most this timeout if there is one, and does some of it.
    pub(super) fn turn(&mut self, timeout: Option<Duration>) -> Turn {
        let time_left = self.tasks.values().filter_map(RunState::time_left).min();
        let timeout = [time_left, timeout].into_iter().flatten().min();
        // After an interrupted wait, there is no report.
        if let Err(error) = self.poller.wait(timeout, &mut self.reports)
            && error.kind() != io::ErrorKind::Interrupted
        {
            // The remaining errors are caused by invalid arguments, and these are valid.
            log::error!("a worker cannot wait for events: {error}");
            return Turn::Over;
        }
        let mut has_commands = false;
        for source in self.reports.sources() {
            let (id, token) = TaskId::from_event_data(source);
            has_commands |= id == TaskId::WORKER;
            // A task that has finished can still have an event in the list.
            if let Some(state) = self.tasks.get_mut(&id) {
                state.wake(token);
            }
        }
        let mut has_more = false;
        // A command can stop a task too.
        let mut is_any_stopping = has_commands;
        for state in self.tasks.values_mut() {
            is_any_stopping |= state.is_stopping;
            if state.time_left() == Some(Duration::ZERO) {
                state.go_on();
                has_more = true;
            }
        }
        // The commands and the stopping tasks are checked only if there can be any. This code runs
        // on each wakeup, often with a cold instruction cache.
        if has_commands && self.follow_commands().is_none() {
            // Idle tasks are finished and return their output. The others are dropped, because the
            // thread does not wait for operations in flight.
            for state in self.tasks.values_mut() {
                state.stop();
            }
            self.finish_stopped_tasks();
            return Turn::Over;
        }
        if is_any_stopping {
            self.finish_stopped_tasks();
        }
        if has_more || !self.reports.is_empty() {
            Turn::Busy
        } else {
            Turn::Idle
        }
    }

    /// Executes the pending commands. Returns `None` for the command to quit.
    fn follow_commands(&mut self) -> Option<()> {
        while let Ok(command) = self.commands.try_recv() {
            match command {
                Command::Run(id, task) => {
                    let state = RunState {
                        task,
                        progress: Progress::More,
                        is_stopping: false,
                    };
                    self.tasks.insert(id, state);
                }
                Command::Stop(id) => {
                    if let Some(state) = self.tasks.get_mut(&id) {
                        state.stop();
                    }
                }
                Command::GoOn(id, is_there) => {
                    let state = self.tasks.get_mut(&id);
                    // The receiver exists, because the sender of the command waits for this.
                    let _ = is_there.send(state.is_some());
                    if let Some(state) = state {
                        state.cancel_stop();
                    }
                }
                Command::Wake(id) => {
                    if let Some(state) = self.tasks.get_mut(&id) {
                        state.progress = Progress::More;
                    }
                }
                Command::Quit => return None,
            }
        }
        Some(())
    }

    /// Finishes the stopping tasks that have no operation in flight.
    fn finish_stopped_tasks(&mut self) {
        let is_finished = |state: &RunState| state.is_stopping && state.task.is_idle();
        while let Some(id) = self
            .tasks
            .iter()
            .find_map(|(id, state)| is_finished(state).then_some(*id))
        {
            if let Some(state) = self.tasks.remove(&id) {
                state.task.finish();
            }
        }
    }
}

/// A [`Task`] without its output type, so that the loop can run tasks of all types.
pub(super) trait ErasedTask: Send {
    /// See [`Task::run`].
    fn run(&mut self, wakeup: Wakeup) -> Progress;
    /// See [`Task::begin_stop`].
    fn begin_stop(&mut self);
    /// See [`Task::cancel_stop`].
    fn cancel_stop(&mut self);
    /// See [`Task::is_idle`].
    fn is_idle(&self) -> bool;
    /// Ends the task and sends its output.
    fn finish(self: Box<Self>);
}

/// A task with the channel for its output.
pub(super) struct TaskWithOutput<T: Task> {
    /// The task.
    task: T,
    /// The channel for its output.
    output: Sender<T::Output>,
}

impl<T: Task> TaskWithOutput<T> {
    /// Returns a task that sends its output to this channel.
    pub(super) fn new(task: T, output: Sender<T::Output>) -> Self {
        Self { task, output }
    }
}

impl<T: Task> ErasedTask for TaskWithOutput<T> {
    fn run(&mut self, wakeup: Wakeup) -> Progress {
        self.task.run(wakeup)
    }

    fn begin_stop(&mut self) {
        self.task.begin_stop();
    }

    fn cancel_stop(&mut self) {
        self.task.cancel_stop();
    }

    fn is_idle(&self) -> bool {
        self.task.is_idle()
    }

    fn finish(self: Box<Self>) {
        // The receiver may have been dropped, if the output is not needed.
        let _ = self.output.send(self.task.finish());
    }
}
