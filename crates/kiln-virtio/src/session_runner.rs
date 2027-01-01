//! Runs a device in workers, with one or more tasks per session.

mod common_end;
mod request_task;

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use kiln_event_loop::{PreparedTask, RunningTask, Sources, StoppingTask, Task, Worker};
use kiln_memory::GuestMemory;

use crate::{ActiveQueue, Chain, DeviceKind, QueueError, ReturningQueues, Session};

use common_end::{CommonEnd, Member};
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
    /// Runs tasks, which belong to `end`.
    fn run<T: Task<Output = Vec<ActiveQueue>>>(
        tasks: Vec<PreparedTask<T>>,
        end: Arc<CommonEnd>,
    ) -> Self {
        let tasks: Vec<_> = tasks.into_iter().map(PreparedTask::run).collect();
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

    /// Starts the task that `create` returns for a session.
    ///
    /// # Errors
    ///
    /// Fails if `create` does. No task runs then, and the caller can start the same session again.
    pub fn start<T: Task<Output = Vec<ActiveQueue>>>(
        &self,
        session: Session,
        create: impl FnOnce(Session, &Sources) -> io::Result<T>,
    ) -> io::Result<()> {
        self.replace_tasks(|| {
            let end = Arc::default();
            let prepared = self.workers.first();
            let prepared = prepared.map(|worker| prepare_in(worker, session, &end, create));
            let prepared = prepared.transpose()?;
            Ok(SessionTasks::run(prepared.into_iter().collect(), end))
        })
    }

    /// Starts a task that answers each request of a session with `answer`, in the order of arrival.
    /// `answer` returns the number of bytes that it wrote to the chain, and must not block.
    ///
    /// Other tasks of the worker run after `batch` requests of each queue. A protocol violation by
    /// the driver, which is an error of `answer`, ends the processing until the driver resets the
    /// device.
    ///
    /// # Errors
    ///
    /// Fails if the host has no resources for the task, as [`Self::start`] does.
    pub fn start_answering(
        &self,
        kind: DeviceKind,
        session: Session,
        batch: usize,
        answer: impl FnMut(&GuestMemory, &Chain) -> Result<u32, QueueError> + Send + 'static,
    ) -> io::Result<()> {
        self.start(session, |session, sources| {
            RequestTask::new(kind, session, batch, answer, sources)
        })
    }

    /// Starts one task for each queue of a session. `create` receives a session with one queue.
    ///
    /// # Errors
    ///
    /// Fails under the same conditions as [`Self::start_groups`].
    pub fn start_each<T: Task<Output = Vec<ActiveQueue>>>(
        &self,
        session: Session,
        create: impl FnMut(Session, &Sources) -> io::Result<T>,
    ) -> io::Result<()> {
        self.start_groups(session, |queue| queue, create)
    }

    /// Starts one task for each group of queues. `group_of` returns the number of the group for the
    /// index of a queue, which is also the index of the worker. `create` receives a session with
    /// the queues of a group.
    ///
    /// # Errors
    ///
    /// Fails if `create` does for any group. No task runs then: those that exist already are
    /// [finished](Task::finish) without a run. The caller can start the same session again.
    pub fn start_groups<T: Task<Output = Vec<ActiveQueue>>>(
        &self,
        session: Session,
        group_of: impl Fn(usize) -> usize,
        mut create: impl FnMut(Session, &Sources) -> io::Result<T>,
    ) -> io::Result<()> {
        let mut groups = BTreeMap::<usize, Vec<ActiveQueue>>::new();
        for queue in session.queues {
            groups.entry(group_of(queue.index)).or_default().push(queue);
        }
        self.replace_tasks(|| {
            let end = Arc::default();
            let mut prepared = Vec::new();
            for (group, queues) in groups {
                let Some(worker) = self.workers.get(group) else {
                    continue;
                };
                let part = Session {
                    origin: session.origin,
                    features: session.features,
                    queues,
                    signal: Arc::clone(&session.signal),
                };
                match prepare_in(worker, part, &end, &mut create) {
                    Ok(task) => prepared.push(task),
                    Err(error) => {
                        // The tasks return what they have taken from the device. The state of their
                        // queues has not changed.
                        prepared
                            .into_iter()
                            .map(PreparedTask::finish)
                            .for_each(drop);
                        return Err(error);
                    }
                }
            }
            Ok(SessionTasks::run(prepared, end))
        })
    }

    /// Lets the tasks register only `count` further event sources in each worker, or any number.
    #[cfg(any(test, feature = "driver"))]
    pub(crate) fn limit_sources(&self, count: Option<usize>) {
        self.workers
            .iter()
            .for_each(|worker| worker.limit_sources(count));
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
    /// returned. This method does not wait for the workers, which slow storage may block.
    ///
    /// # Errors
    ///
    /// Fails if a task has already returned its queues, because no task has requests in flight any
    /// more, or if there is no task. The other queues then arrive as soon as their workers run.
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
        // No task can have stopped, because `end` was still open. If a worker has ended, its queues
        // are missing after the next stop.
        let tasks = stopping.drain(..).zip(channels);
        *stage = Stage::Running(tasks.map(|(task, queues)| task.go_on(queues)).collect());
        Ok(())
    }

    /// Replaces the tasks with those that `start` returns, or with none after an error, and ends
    /// the previous ones.
    fn replace_tasks(&self, start: impl FnOnce() -> io::Result<SessionTasks>) -> io::Result<()> {
        // A new task can run before `start` returns. The lock lets `wake` wait until it finds this
        // task.
        let mut current = self.lock();
        let (tasks, result) = match start() {
            Ok(tasks) => (tasks, Ok(())),
            Err(error) => (SessionTasks::default(), Err(error)),
        };
        let previous = std::mem::replace(&mut *current, tasks);
        drop(current);
        // The lock is free while the previous tasks end.
        drop(previous);
        result
    }

    /// Returns the tasks.
    fn lock(&self) -> std::sync::MutexGuard<'_, SessionTasks> {
        self.tasks.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Creates a task for a worker, which ends together with the others of `end`.
fn prepare_in<T: Task<Output = Vec<ActiveQueue>>>(
    worker: &Worker,
    session: Session,
    end: &Arc<CommonEnd>,
    create: impl FnOnce(Session, &Sources) -> io::Result<T>,
) -> io::Result<PreparedTask<Member<T>>> {
    worker.prepare(|sources| Ok(end.add(create(session, sources)?)))
}

#[cfg(test)]
mod tests;
