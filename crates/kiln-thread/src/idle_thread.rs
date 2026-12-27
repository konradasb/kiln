//! Threads that are started before their work is known.
//!
//! The start of a thread takes 0.1 ms. It takes longer while other threads modify the address space,
//! because the new stack needs the same lock. A server can start its threads before a request
//! arrives.

use std::io;
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;

use crate::thread;

/// The work of a thread.
type Job = Box<dyn FnOnce() + Send>;

/// A thread that waits for a job. The thread ends when this value is dropped.
#[derive(Debug)]
pub struct IdleThread {
    /// Passes the job to the thread.
    job: Sender<Job>,
    /// The thread.
    handle: JoinHandle<()>,
}

impl IdleThread {
    /// Starts a thread with this name. The thread calls `prepare`, and then waits.
    ///
    /// # Errors
    ///
    /// Fails if the host has no more threads.
    pub fn start(
        name: impl Into<String>,
        prepare: impl FnOnce() + Send + 'static,
    ) -> io::Result<Self> {
        let (job, jobs) = channel::<Job>();
        let handle = thread(name).spawn(move || {
            prepare();
            if let Ok(job) = jobs.recv() {
                job();
            }
        })?;
        Ok(Self { job, handle })
    }

    /// Runs the job in the thread, which ends after it.
    #[must_use]
    pub fn run(self, job: impl FnOnce() + Send + 'static) -> JoinHandle<()> {
        // This cannot fail: the thread waits until the sender is dropped.
        let _ = self.job.send(Box::new(job));
        self.handle
    }
}

#[cfg(test)]
mod tests {
    use std::thread::current;

    use super::*;

    #[test]
    fn an_idle_thread_runs_its_job_under_its_name() {
        let (names, name) = channel();
        let send_name = move || names.send(current().name().map(str::to_owned)).unwrap();
        let idle = IdleThread::start("loader", send_name.clone()).unwrap();
        idle.run(send_name).join().unwrap();
        // `prepare` sends the name once, and the job sends it again.
        let names: Vec<_> = name.iter().flatten().collect();
        assert_eq!(names, ["loader", "loader"]);
    }

    #[test]
    fn an_idle_thread_without_a_job_ends() {
        let IdleThread { job, handle } = IdleThread::start("loader", || {}).unwrap();
        drop(job);
        handle.join().unwrap();
    }
}
