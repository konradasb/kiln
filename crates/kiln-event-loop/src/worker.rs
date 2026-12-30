//! The thread that runs tasks, and the handles with which other threads control them.

use std::io;
use std::num::NonZero;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

use kiln_confinement::{Confinement, ThreadKind};
use kiln_thread::thread;
use rustix::thread::set_current_timer_slack;
use vmm_sys_util::epoll::Epoll;
use vmm_sys_util::eventfd::{EFD_NONBLOCK, EventFd};

use crate::sources::TaskId;
use crate::{Source, Sources, Task, Token};

#[expect(unsafe_code, reason = "waits for events with a precise timeout")]
mod epoll_wait;
mod event_loop;
#[cfg(any(test, feature = "stepped"))]
mod stepped;

use event_loop::{EventLoop, TaskWithOutput};
#[cfg(any(test, feature = "stepped"))]
pub use stepped::Step;

/// The maximum delay of the end of a pause, in nanoseconds. The default is 50 µs, as long as the
/// shortest pauses.
const TIMER_SLACK: NonZero<u64> = NonZero::<u64>::MIN;

/// A thread that runs tasks.
///
/// Dropping it ends the thread. Idle tasks are finished first. Tasks with operations in flight are
/// dropped, and return no output.
#[derive(Debug)]
pub struct Worker {
    /// The epoll instance of the thread.
    epoll: Arc<Epoll>,
    /// The channel for commands to the thread.
    commands: Arc<Commands>,
    /// The identifier of the most recent task.
    last_task: AtomicU64,
    /// The thread, or `None` for a stepped or detached worker.
    thread: Option<JoinHandle<()>>,
    /// The event loop of a stepped worker.
    #[cfg(any(test, feature = "stepped"))]
    stepped: Option<Box<std::sync::Mutex<EventLoop>>>,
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

/// A command from another thread to a worker.
enum Command {
    /// Run a new task.
    Run(TaskId, Box<dyn event_loop::ErasedTask>),
    /// Stop a task.
    Stop(TaskId),
    /// Cancel the stop of a task, and report whether the task still exists.
    GoOn(TaskId, Sender<bool>),
    /// Run a task, which then checks all its sources.
    Wake(TaskId),
    /// End the thread.
    Quit,
}

/// The channel for commands to a worker.
#[derive(Debug)]
struct Commands {
    /// The queue of commands.
    sender: Sender<Command>,
    /// The event that wakes up the worker after each command.
    event: Arc<EventFd>,
}

impl Commands {
    /// Sends a command. It has no effect if the thread has ended.
    fn send(&self, command: Command) {
        if self.sender.send(command).is_ok() {
            // The write fails only if 2^64 - 1 commands are pending.
            let _ = self.event.write(1);
        }
    }
}

impl Worker {
    /// Starts a thread with this name. A seccomp filter restricts it to the system calls that a
    /// worker needs.
    ///
    /// # Errors
    ///
    /// Fails if this process has reached its limit of files or threads, or if the host does not
    /// support the confinement.
    pub fn start(name: &str) -> io::Result<Self> {
        Self::start_as(ThreadKind::Worker, name)
    }

    /// Like [`Self::start`], with the system calls of another kind of thread.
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
            let result = set_current_timer_slack(Some(TIMER_SLACK)).map_err(io::Error::from);
            let result = result.and_then(|()| Ok(confinement.apply()?));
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
        let epoll = Arc::new(Epoll::new()?);
        let event = Arc::new(EventFd::new(EFD_NONBLOCK)?);
        let own_sources = Sources::new(Arc::clone(&epoll), TaskId::WORKER);
        let wakeups: Source<_> = own_sources.add(Arc::clone(&event), Token(0))?;
        let (sender, receiver) = channel();
        let event_loop = EventLoop::new(Arc::clone(&epoll), receiver, wakeups);
        let worker = Self {
            epoll,
            commands: Arc::new(Commands { sender, event }),
            last_task: AtomicU64::new(TaskId::WORKER.0),
            thread: None,
            #[cfg(any(test, feature = "stepped"))]
            stepped: None,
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
        let previous = self.last_task.fetch_add(1, Ordering::Relaxed);
        let id = TaskId(previous.wrapping_add(1));
        let task = create(&Sources::new(Arc::clone(&self.epoll), id))?;
        let (sender, output) = channel();
        let task = Box::new(TaskWithOutput::new(task, sender));
        self.commands.send(Command::Run(id, task));
        Ok(RunningTask {
            stop: StopWhenDropped {
                id,
                commands: Arc::clone(&self.commands),
            },
            output,
        })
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
    /// Cancels the stop. This waits for the answer of the worker, which takes no longer than one
    /// run of each task.
    ///
    /// # Errors
    ///
    /// Fails if the task has already stopped. Its output is then in the returned channel, unless
    /// the worker ended first.
    pub fn go_on<Output>(
        self,
        output: Receiver<Output>,
    ) -> Result<RunningTask<Output>, Receiver<Output>> {
        let Self { id, commands } = self;
        let (sender, is_there) = channel();
        commands.send(Command::GoOn(id, sender));
        // If the worker has ended, the sender is dropped and `recv` fails.
        if !is_there.recv().unwrap_or(false) {
            return Err(output);
        }
        let stop = StopWhenDropped { id, commands };
        Ok(RunningTask { stop, output })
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

#[cfg(test)]
mod tests;
