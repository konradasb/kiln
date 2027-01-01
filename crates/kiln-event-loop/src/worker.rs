//! The thread that runs tasks.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::thread::JoinHandle;

use kiln_confinement::{Confinement, ThreadKind};
use kiln_event::Event;
use kiln_thread::thread;

#[cfg(any(test, feature = "stepped"))]
use crate::sources::SourceLimit;
use crate::sources::TaskId;
use crate::system::{Poller, make_timeouts_precise};
use crate::{Source, Sources, Task, Token};

mod event_loop;
mod handles;
#[cfg(any(test, feature = "stepped"))]
mod stepped;

use event_loop::EventLoop;
use handles::{Command, Commands};
pub use handles::{PreparedTask, RunningTask, StoppingTask, TaskWaker};
#[cfg(any(test, feature = "stepped"))]
pub use stepped::Step;

/// A thread that runs tasks.
///
/// Dropping it ends the thread. Idle tasks are finished first. Tasks with operations in flight are
/// dropped, and return no output.
#[derive(Debug)]
pub struct Worker {
    /// The files that the thread watches.
    poller: Arc<Poller>,
    /// The channel for commands to the thread.
    commands: Arc<Commands>,
    /// The identifier of the most recent task.
    last_task: AtomicU64,
    /// The thread, or `None` for a stepped or detached worker.
    thread: Option<JoinHandle<()>>,
    /// The event loop of a stepped worker.
    #[cfg(any(test, feature = "stepped"))]
    stepped: Option<Box<std::sync::Mutex<EventLoop>>>,
    /// The number of sources that new tasks can add.
    #[cfg(any(test, feature = "stepped"))]
    source_limit: SourceLimit,
}

/// A worker whose thread may not be confined yet.
#[derive(Debug)]
#[must_use = "the worker cannot be used before `wait`"]
pub struct StartingWorker {
    /// The worker.
    worker: Worker,
    /// The result of the confinement.
    confined: Receiver<io::Result<()>>,
}

impl StartingWorker {
    /// Waits until the thread is confined.
    ///
    /// # Errors
    ///
    /// Fails if the host does not support the confinement.
    pub fn wait(self) -> io::Result<Worker> {
        self.confined.recv().map_err(io::Error::other)??;
        Ok(self.worker)
    }
}

impl Worker {
    /// Starts a thread with this name, which is confined to what a worker needs.
    ///
    /// # Errors
    ///
    /// Fails if this process has reached its limit of files or threads, or if the host does not
    /// support the confinement.
    pub fn start(name: &str) -> io::Result<Self> {
        Self::start_as(ThreadKind::Worker, name)
    }

    /// Like [`Self::start`], with the confinement of another kind of thread.
    ///
    /// # Errors
    ///
    /// Fails under the same conditions as [`Self::start`].
    pub fn start_as(kind: ThreadKind, name: &str) -> io::Result<Self> {
        Self::begin(Confinement::new(kind)?, name)?.wait()
    }

    /// Like [`Self::start_as`], but the thread can also connect to Unix sockets of the host.
    ///
    /// # Errors
    ///
    /// Fails under the same conditions as [`Self::start`].
    pub fn start_with_host_sockets(kind: ThreadKind, name: &str) -> io::Result<Self> {
        Self::begin(Confinement::with_host_sockets(kind)?, name)?.wait()
    }

    /// Like [`Self::start`], without waiting until the thread is confined. This takes about 0.4 ms,
    /// during which the caller can work.
    ///
    /// # Errors
    ///
    /// Fails if this process has reached its limit of files or threads.
    pub fn start_in_background(name: &str) -> io::Result<StartingWorker> {
        Self::begin(Confinement::new(ThreadKind::Worker)?, name)
    }

    /// Starts a thread with this confinement.
    fn begin(confinement: Confinement, name: &str) -> io::Result<StartingWorker> {
        let (mut worker, event_loop) = Self::without_thread()?;
        let (confined_sender, confined) = channel();
        let thread = thread(name).spawn(move || {
            let result = make_timeouts_precise().and_then(|()| Ok(confinement.apply()?));
            let is_confined = result.is_ok();
            // There is no receiver if the worker was dropped without a wait.
            let _ = confined_sender.send(result);
            if is_confined {
                event_loop.run();
            }
        })?;
        worker.thread = Some(thread);
        Ok(StartingWorker { worker, confined })
    }

    /// Returns a worker without a thread, and the event loop that the caller has to run.
    fn without_thread() -> io::Result<(Self, EventLoop)> {
        let poller = Arc::new(Poller::new()?);
        let event = Arc::new(Event::new()?);
        let own_sources = Sources::new(Arc::clone(&poller), TaskId::WORKER);
        let wakeups: Source<_> = own_sources.add_event(Arc::clone(&event), Token(0))?;
        let (sender, receiver) = channel();
        let event_loop = EventLoop::new(Arc::clone(&poller), receiver, wakeups);
        let worker = Self {
            poller,
            commands: Arc::new(Commands::new(sender, event)),
            last_task: AtomicU64::new(TaskId::WORKER.0),
            thread: None,
            #[cfg(any(test, feature = "stepped"))]
            stepped: None,
            #[cfg(any(test, feature = "stepped"))]
            source_limit: SourceLimit::default(),
        };
        Ok((worker, event_loop))
    }

    /// Runs a task. `create` returns the task after it has registered the sources.
    ///
    /// # Errors
    ///
    /// Fails if `create` does.
    pub fn run<T: Task>(
        &self,
        create: impl FnOnce(&Sources) -> io::Result<T>,
    ) -> io::Result<RunningTask<T::Output>> {
        self.prepare(create).map(PreparedTask::run)
    }

    /// Creates a task without running it, so that a caller with several tasks can run either all of
    /// them or none. `create` returns the task after it has registered the sources.
    ///
    /// # Errors
    ///
    /// Fails if `create` does.
    pub fn prepare<T: Task>(
        &self,
        create: impl FnOnce(&Sources) -> io::Result<T>,
    ) -> io::Result<PreparedTask<T>> {
        let previous = self.last_task.fetch_add(1, Ordering::Relaxed);
        let id = TaskId(previous.wrapping_add(1));
        let sources = Sources::new(Arc::clone(&self.poller), id);
        #[cfg(any(test, feature = "stepped"))]
        let sources = sources.with_limit(self.source_limit.clone());
        let task = create(&sources)?;
        Ok(PreparedTask::new(id, task, Arc::clone(&self.commands)))
    }

    /// Lets the drop of the worker end the thread without waiting for it. This is for a thread that
    /// a blocking system call may delay forever. The thread ends after this call, or with the
    /// process.
    pub fn detach(&mut self) {
        self.thread = None;
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.commands.send(Command::Quit);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            log::error!("a worker panicked");
        }
    }
}

#[cfg(test)]
mod tests;
