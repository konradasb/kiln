//! The CPU on which the loader thread wakes up.
//!
//! After a restore, the control thread wakes both the loader, which reads the working set, and the
//! first vCPU, and then goes to sleep. Linux wakes a thread on the CPU that it used last. If this
//! is also the last CPU of the vCPU, one of the two threads waits for the other, although the CPU
//! of the control thread is idle. The loader is therefore restricted to the CPU of the control
//! thread until it wakes up.

use std::sync::{Mutex, OnceLock, PoisonError};

use rustix::io;
use rustix::thread::{CpuSet, Pid, gettid, sched_getaffinity, sched_getcpu, sched_setaffinity};

/// The restriction of a thread to one CPU, shared between this thread and the one that restricts
/// it.
#[derive(Debug, Default)]
pub(super) struct Placement {
    /// The ID of the restricted thread.
    thread: OnceLock<Pid>,
    /// The CPUs that the thread may use without the restriction, or `None` if it is not restricted.
    usual: Mutex<Option<CpuSet>>,
}

impl Placement {
    /// Sets the calling thread as the one to restrict.
    pub(super) fn of_this_thread(&self) {
        // This method is called only once.
        let _ = self.thread.set(gettid());
    }

    /// Restricts the thread to the CPU of the calling thread, until it calls [`Self::release`]. The
    /// calling thread must not be confined.
    pub(super) fn keep_here(&self) {
        let Some(thread) = self.thread.get() else {
            return;
        };
        let mut usual = self.usual.lock().unwrap_or_else(PoisonError::into_inner);
        match restrict(*thread) {
            Ok(before) => *usual = Some(before),
            Err(error) => log::debug!("cannot choose the CPU of the loader: {error}"),
        }
    }

    /// Removes the restriction of the calling thread, if there is one.
    pub(super) fn release(&self) {
        let usual = self
            .usual
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(usual) = usual
            && let Err(error) = sched_setaffinity(None, &usual)
        {
            log::warn!("the loader can use only one CPU: {error}");
        }
    }
}

/// Restricts a thread to the CPU of the calling thread. Returns the CPUs that the thread could use
/// before.
fn restrict(thread: Pid) -> io::Result<CpuSet> {
    let usual = sched_getaffinity(Some(thread))?;
    let here = sched_getcpu();
    if here >= CpuSet::MAX_CPU {
        return Err(io::Errno::RANGE);
    }
    let mut only = CpuSet::new();
    only.set(here);
    sched_setaffinity(Some(thread), &only)?;
    Ok(usual)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;
    use std::thread;

    use super::*;

    #[test]
    fn a_thread_is_restricted_until_it_releases_itself() {
        let placement = Placement::default();
        let usual = sched_getaffinity(None).unwrap();
        thread::scope(|scope| {
            let (started, is_started) = channel();
            let (restricted, is_restricted) = channel();
            let placement = &placement;
            let thread = scope.spawn(move || {
                placement.of_this_thread();
                started.send(()).unwrap();
                is_restricted.recv().unwrap();
                let during = sched_getaffinity(None).unwrap();
                placement.release();
                (during.count(), sched_getaffinity(None).unwrap())
            });
            is_started.recv().unwrap();
            placement.keep_here();
            restricted.send(()).unwrap();
            assert_eq!(thread.join().unwrap(), (1, usual));
        });
        assert_eq!(sched_getaffinity(None).unwrap(), usual);
    }
}
