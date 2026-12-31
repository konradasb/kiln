//! Runs a device in workers, with one or more tasks per session.

mod common_end;
mod request_task;

use std::collections::BTreeMap;
use std::io;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, PoisonError};

use kiln_event_loop::{RunningTask, Sources, StoppingTask, Task, Worker};
use kiln_memory::GuestMemory;

use crate::{ActiveQueue, Chain, DeviceKind, QueueError, ReturningQueues, Session};

use common_end::CommonEnd;
use request_task::RequestTask;

/// Runs the tasks for each session of a device: one for all queues, or one for each. Most devices
/// implement [`Device::start`](crate::Device::start), [`Device::stop`](crate::Device::stop) and
/// [`Device::cancel_stop`](crate::Device::cancel_stop) with it.
#[derive(Debug)]
pub struct SessionRunner {
    /// The tasks that own the queues during a session. This field is dropped before the workers, so
    /// that they still finish the tasks.
    tasks: Mutex<SessionTasks>,
    /// The worker for the task of all queues, or the worker for each queue.
    workers: Vec<Arc<Worker>>,
}

/// The tasks of a session.
#[derive(Debug, Default)]
struct SessionTasks {
    /// The state of the tasks.
    stage: Stage,
    /// Lets the tasks end together.
    end: Arc<CommonEnd>,
}

/// State of the tasks of a session.
#[derive(Debug)]
enum Stage {
    /// The tasks serve the driver.
    Running(Vec<RunningTask<Vec<ActiveQueue>>>),
    /// The tasks were requested to stop.
    Stopping(Vec<StoppingTask>),
}

impl Default for Stage {
    fn default() -> Self {
        Self::Running(Vec::new())
    }
}

impl SessionTasks {
    /// Returns running tasks, which belong to `end`.
    fn running(tasks: Vec<RunningTask<Vec<ActiveQueue>>>, end: Arc<CommonEnd>) -> Self {
        end.set_wakers(tasks.iter().map(RunningTask::waker).collect());
        Self {
            stage: Stage::Running(tasks),
            end,
        }
    }
}

impl Drop for SessionTasks {
    fn drop(&mut self) {
        self.end.release();
    }
}

impl SessionRunner {
    /// Returns a runner that starts its tasks in `worker`.
    #[must_use]
    pub fn new(worker: Arc<Worker>) -> Self {
        Self::with_workers(vec![worker])
    }

    /// Returns a runner that starts the task of each queue, or of each group of queues, in the
    /// worker with the same index.
    #[must_use]
    pub fn with_workers(workers: Vec<Arc<Worker>>) -> Self {
        Self {
            tasks: Mutex::default(),
            workers,
        }
    }

    /// Starts the task that `create` returns for a session. If `create` fails, the device needs a
    /// reset by the driver.
    pub fn start<T: Task<Output = Vec<ActiveQueue>>>(
        &self,
        session: Session,
        create: impl FnOnce(Session, &Sources) -> io::Result<T>,
    ) {
        self.replace_tasks(|| {
            let end = Arc::default();
            let task = self.workers.first();
            let task = task.and_then(|worker| start_in(worker, session, &end, create));
            SessionTasks::running(task.into_iter().collect(), end)
        });
    }

    /// Starts a task that answers each request of a session with `answer`, in the order of arrival.
    /// `answer` returns the number of bytes that it wrote to the chain, and must not block.
    ///
    /// Other tasks of the worker run after `batch` requests of each queue. A protocol violation by
    /// the driver, which is an error of `answer`, ends the processing until the driver resets the
    /// device.
    pub fn start_answering(
        &self,
        kind: DeviceKind,
        session: Session,
        batch: usize,
        answer: impl FnMut(&GuestMemory, &Chain) -> Result<u32, QueueError> + Send + 'static,
    ) {
        self.start(session, |session, sources| {
            RequestTask::new(kind, session, batch, answer, sources)
        });
    }

    /// Starts one task for each queue of a session. `create` receives a session with one queue. If
    /// it fails, the device needs a reset by the driver.
    pub fn start_each<T: Task<Output = Vec<ActiveQueue>>>(
        &self,
        session: Session,
        create: impl FnMut(Session, &Sources) -> io::Result<T>,
    ) {
        self.start_groups(session, |queue| queue, create);
    }

    /// Starts one task for each group of queues. `group_of` returns the number of the group for the
    /// index of a queue, which is also the index of the worker. `create` receives a session with
    /// the queues of a group. If it fails, the device needs a reset by the driver.
    pub fn start_groups<T: Task<Output = Vec<ActiveQueue>>>(
        &self,
        session: Session,
        group_of: impl Fn(usize) -> usize,
        mut create: impl FnMut(Session, &Sources) -> io::Result<T>,
    ) {
        let mut groups = BTreeMap::<usize, Vec<ActiveQueue>>::new();
        for queue in session.queues {
            groups.entry(group_of(queue.index)).or_default().push(queue);
        }
        self.replace_tasks(|| {
            let end = Arc::default();
            let tasks = groups.into_iter().filter_map(|(group, queues)| {
                let worker = self.workers.get(group)?;
                let part = Session {
                    origin: session.origin,
                    features: session.features,
                    queues,
                    signal: Arc::clone(&session.signal),
                };
                start_in(worker, part, &end, &mut create)
            });
            let tasks = tasks.collect();
            SessionTasks::running(tasks, end)
        });
    }

    /// Requests the tasks to stop, and returns their queues, which arrive later. No task ends
    /// before all of them have completed their requests in flight.
    pub fn stop(&self) -> ReturningQueues {
        let mut tasks = self.lock();
        let SessionTasks { stage, end } = &mut *tasks;
        let Stage::Running(running) = stage else {
            return ReturningQueues::default();
        };
        end.begin();
        let (stopping, queues) = running.drain(..).map(RunningTask::begin_stop).unzip();
        *stage = Stage::Stopping(stopping);
        ReturningQueues::new(queues)
    }

    /// Wakes the tasks so that they check all their sources, if they are running. A stopping task
    /// does so anyway when the stop is cancelled.
    pub fn wake(&self) {
        if let Stage::Running(tasks) = &self.lock().stage {
            tasks.iter().for_each(RunningTask::wake);
        }
    }

    /// Continues the tasks after [`Self::stop`]. `queues` is the value that [`Self::stop`]
    /// returned.
    ///
    /// # Errors
    ///
    /// Fails if no task has requests in flight any more, or if there is no task. The queues then
    /// arrive soon.
    pub fn cancel_stop(&self, queues: ReturningQueues) -> Result<(), ReturningQueues> {
        let channels = queues.into_channels()?;
        let mut tasks = self.lock();
        let SessionTasks { stage, end } = &mut *tasks;
        let stopping = match stage {
            Stage::Stopping(stopping)
                if !channels.is_empty() && stopping.len() == channels.len() && end.cancel() =>
            {
                stopping
            }
            _ => return Err(ReturningQueues::new(channels)),
        };
        let results = stopping.drain(..).zip(channels);
        let results: Vec<_> = results.map(|(task, queues)| task.go_on(queues)).collect();
        if results.iter().all(Result::is_ok) {
            *stage = Stage::Running(results.into_iter().filter_map(Result::ok).collect());
            return Ok(());
        }
        // A worker has ended, and its queues are lost.
        end.release();
        let stop = |result: Result<RunningTask<_>, Receiver<_>>| match result {
            Ok(task) => task.stop(),
            Err(queues) => queues,
        };
        Err(ReturningQueues::new(
            results.into_iter().map(stop).collect(),
        ))
    }

    /// Replaces the tasks with those that `start` returns, and ends the previous ones.
    fn replace_tasks(&self, start: impl FnOnce() -> SessionTasks) {
        // A new task can run before `start` returns. The lock lets `wake` wait until it finds this
        // task.
        let mut current = self.lock();
        let previous = std::mem::replace(&mut *current, start());
        drop(current);
        // The lock is free while the previous tasks end.
        drop(previous);
    }

    /// Returns the tasks.
    fn lock(&self) -> std::sync::MutexGuard<'_, SessionTasks> {
        self.tasks.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Starts a task in a worker, which ends together with the others of `end`. If `create` fails, the
/// device needs a reset by the driver.
fn start_in<T: Task<Output = Vec<ActiveQueue>>>(
    worker: &Worker,
    session: Session,
    end: &Arc<CommonEnd>,
    create: impl FnOnce(Session, &Sources) -> io::Result<T>,
) -> Option<RunningTask<Vec<ActiveQueue>>> {
    let signal = Arc::clone(&session.signal);
    let task = worker.run(|sources| Ok(end.add(create(session, sources)?)));
    task.inspect_err(|error| {
        log::error!("cannot start a device session: {error}");
        signal.report_broken();
    })
    .ok()
}

#[cfg(test)]
mod tests;
