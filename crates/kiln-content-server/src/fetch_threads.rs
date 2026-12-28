//! The threads that fetch content.
//!
//! A new thread for each fetch would delay a waiting guest, so the threads are reused. They start
//! on demand, because most VMs need only a few of them at the same time.

use std::collections::VecDeque;
use std::fmt::{self, Debug, Formatter};
use std::num::NonZeroUsize;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{Builder, JoinHandle};
use std::{io, mem};

use crate::lock;

/// A fetch. It must not panic.
type Job = Box<dyn FnOnce() + Send>;

/// A limited number of threads that run fetches.
#[derive(Debug)]
pub(crate) struct FetchThreads {
    /// The state that the threads share.
    shared: Arc<Shared>,
    /// The maximum number of threads.
    limit: usize,
}

/// The state that the threads share.
#[derive(Debug, Default)]
struct Shared {
    /// The jobs and the threads.
    state: Mutex<State>,
    /// Wakes idle threads.
    changed: Condvar,
}

/// The jobs and the threads.
#[derive(Default)]
struct State {
    /// The jobs that no thread has started, oldest first.
    jobs: VecDeque<Job>,
    /// The number of threads that wait for a job.
    idle: usize,
    /// The number of threads.
    count: usize,
    /// The handles of the threads, some of which can have ended.
    handles: Vec<JoinHandle<()>>,
    /// Whether idle threads wait for another job.
    is_open: bool,
}

impl FetchThreads {
    /// Creates no thread yet.
    pub(crate) fn new(limit: NonZeroUsize) -> Self {
        Self {
            shared: Arc::default(),
            limit: limit.get(),
        }
    }

    /// Runs a job in an idle thread, or in a new one. If all threads are busy, the job waits. Fails
    /// if there is no thread, and the host cannot create one. The job is then dropped.
    pub(crate) fn run(&self, job: Job) -> io::Result<()> {
        let mut state = lock(&self.shared.state);
        state.is_open = true;
        state.jobs.push_back(job);
        if state.jobs.len() > state.idle && state.count < self.limit {
            let shared = Arc::clone(&self.shared);
            let thread = Builder::new().name("fetch".to_owned());
            match thread.spawn(move || shared.work()) {
                Ok(handle) => {
                    state.count = state.count.saturating_add(1);
                    state.handles.retain(|handle| !handle.is_finished());
                    state.handles.push(handle);
                }
                Err(error) if state.count == 0 => {
                    state.jobs.pop_back();
                    return Err(error);
                }
                // The other threads run the job.
                Err(_) => {}
            }
        }
        drop(state);
        self.shared.changed.notify_one();
        Ok(())
    }

    /// Ends all threads without waiting for them. The next job starts new ones.
    pub(crate) fn retire(&self) {
        lock(&self.shared.state).is_open = false;
        self.shared.changed.notify_all();
    }

    /// Ends all threads, and waits for them.
    pub(crate) fn finish(self) {
        self.retire();
        let handles = mem::take(&mut lock(&self.shared.state).handles);
        for handle in handles {
            // The jobs do not panic.
            let _ = handle.join();
        }
    }
}

/// The threads end after their current jobs. The last owner can be one of them, so this does not
/// wait.
impl Drop for FetchThreads {
    fn drop(&mut self) {
        self.retire();
    }
}

impl Shared {
    /// Runs jobs until the threads are retired and no job is left.
    fn work(&self) {
        let mut state = lock(&self.state);
        loop {
            if let Some(job) = state.jobs.pop_front() {
                drop(state);
                job();
                state = lock(&self.state);
            } else if state.is_open {
                state.idle = state.idle.saturating_add(1);
                let waited = self.changed.wait(state);
                state = waited.unwrap_or_else(PoisonError::into_inner);
                state.idle = state.idle.saturating_sub(1);
            } else {
                state.count = state.count.saturating_sub(1);
                return;
            }
        }
    }
}

impl Debug for State {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let mut fields = formatter.debug_struct("State");
        fields.field("jobs", &self.jobs.len());
        fields.field("idle", &self.idle).field("count", &self.count);
        fields.finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;
    use std::sync::mpsc::channel;

    use super::*;

    #[test]
    fn jobs_run_concurrently_up_to_the_limit() {
        let threads = FetchThreads::new(NonZeroUsize::new(3).unwrap());
        let (sender, results) = channel();
        // Each job waits for two others.
        let barrier = Arc::new(Barrier::new(3));
        for number in 0..12 {
            let (sender, barrier) = (sender.clone(), Arc::clone(&barrier));
            let job = move || {
                barrier.wait();
                sender.send(number).unwrap();
            };
            threads.run(Box::new(job)).unwrap();
        }
        assert!(lock(&threads.shared.state).count <= 3);
        let mut numbers: Vec<_> = results.iter().take(12).collect();
        numbers.sort_unstable();
        assert_eq!(numbers, Vec::from_iter(0..12));
        threads.retire();
        let job = move || sender.send(12).unwrap();
        threads.run(Box::new(job)).unwrap();
        threads.finish();
        // All jobs were dropped with their senders.
        assert_eq!(results.iter().collect::<Vec<_>>(), [12]);
    }
}
