//! Long time slices for the threads of a VM that boots.
//!
//! When there are more runnable threads than CPUs, Linux switches between them about every 3 ms.
//! Each switch fills the CPU caches with the data of another thread. Short time slices suit threads
//! that answer requests. A VM that boots answers none, and only benefits from warm caches.
//!
//! Since Linux 6.12, a thread can request a longer time slice. Its share of CPU time stays the
//! same, but other threads may wait longer to be scheduled. Older kernels accept the request and
//! ignore it.

use std::fs;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use libc::{SYS_sched_getattr, SYS_sched_setattr, c_long, pid_t, sched_attr, syscall};
use rustix::fs::{RawDir, SeekFrom, seek};
use rustix::thread::gettid;

/// The length of a long time slice. Longer ones brought no further gain (decision 0035).
const LONG: Duration = Duration::from_millis(12);

/// Long time slices of threads of this process, until [`Self::end`].
#[derive(Debug)]
pub struct LongTimeSlices {
    /// The threads.
    threads: Threads,
}

/// The threads that may have long time slices.
#[derive(Debug)]
enum Threads {
    /// All threads, which are the entries of the directory `/proc/self/task`.
    All(OwnedFd),
    /// Only these threads.
    Chosen(ChosenThreads),
}

/// Threads that have requested long time slices for themselves. Clones share the same threads.
///
/// This needs no `/proc`, which a jail does not have.
#[derive(Clone, Debug, Default)]
pub struct ChosenThreads(Arc<Mutex<Vec<pid_t>>>);

impl ChosenThreads {
    /// Requests long time slices for this thread. The threads that it starts later inherit them, and
    /// keep them after [`LongTimeSlices::end`].
    ///
    /// # Errors
    ///
    /// Fails if the scheduling attributes of the thread cannot be read or changed.
    pub fn add_current(&self) -> io::Result<()> {
        set_time_slice(0, LONG)?;
        let thread = gettid().as_raw_pid();
        let mut threads = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        threads.push(thread);
        Ok(())
    }
}

impl From<ChosenThreads> for LongTimeSlices {
    fn from(threads: ChosenThreads) -> Self {
        Self {
            threads: Threads::Chosen(threads),
        }
    }
}

impl LongTimeSlices {
    /// Requests long time slices for this thread, unless nothing could restore normal ones because
    /// there is no `/proc`. The threads that it starts from now on inherit the long ones.
    ///
    /// # Errors
    ///
    /// Fails if the scheduling attributes of the thread cannot be read or changed, or
    /// `/proc/self/task` cannot be opened.
    pub fn begin() -> io::Result<Self> {
        let threads = fs::File::open("/proc/self/task")?.into();
        set_time_slice(0, LONG)?;
        Ok(Self {
            threads: Threads::All(threads),
        })
    }

    /// Restores normal time slices for the threads. No file is opened, so a confined thread can
    /// call this.
    ///
    /// # Errors
    ///
    /// Fails if the scheduling attributes of a running thread cannot be changed.
    pub fn end(self) -> io::Result<()> {
        match self.threads {
            Threads::All(directory) => restore_all(&directory),
            Threads::Chosen(ChosenThreads(threads)) => {
                let threads = threads.lock().unwrap_or_else(PoisonError::into_inner);
                threads.iter().copied().try_for_each(restore)
            }
        }
    }
}

/// Restores the normal time slices of all threads in a directory of `/proc`.
fn restore_all(directory: &OwnedFd) -> io::Result<()> {
    seek(directory, SeekFrom::Start(0))?;
    let mut entries = Vec::with_capacity(4096);
    let mut directory = RawDir::new(directory.as_fd(), entries.spare_capacity_mut());
    while let Some(entry) = directory.next() {
        let entry = entry?;
        // `.` and `..` are not numbers.
        let name = entry.file_name().to_str().unwrap_or_default();
        if let Ok(thread) = name.parse() {
            restore(thread)?;
        }
    }
    Ok(())
}

/// Restores the normal time slices of a thread, unless the thread has ended.
fn restore(thread: pid_t) -> io::Result<()> {
    match set_time_slice(thread, Duration::ZERO) {
        // With `EPERM`, a thread of another user has the ID now.
        Err(error) if matches!(error.raw_os_error(), Some(libc::ESRCH | libc::EPERM)) => Ok(()),
        result => result,
    }
}

/// Requests normal time slices for this thread and the threads that it starts from now on. A process
/// that was forked while its parent booted needs this, because [`LongTimeSlices::end`] in the parent
/// does not affect it.
///
/// # Errors
///
/// Fails if the host does not say or change how it schedules the thread.
pub fn request_normal_time_slices() -> io::Result<()> {
    set_time_slice(0, Duration::ZERO)
}

/// Sets only the time slice of a thread. A `thread` of zero is the calling thread, and a
/// `time_slice` of zero is the host's default.
fn set_time_slice(thread: pid_t, time_slice: Duration) -> io::Result<()> {
    let mut attributes = attributes(thread)?;
    let has_time_slice = [libc::SCHED_OTHER, libc::SCHED_BATCH]
        .map(i32::cast_unsigned)
        .contains(&attributes.sched_policy);
    if !has_time_slice {
        return Ok(());
    }
    attributes.sched_runtime = time_slice.as_nanos().try_into().unwrap_or(u64::MAX);
    // SAFETY: the kernel reads `attributes.size` bytes, which `sched_getattr` has set to at most the
    // size of the structure.
    let result = unsafe { syscall(SYS_sched_setattr, thread, &raw const attributes, 0) };
    check(result)
}

/// Returns the scheduling attributes of a thread.
fn attributes(thread: pid_t) -> io::Result<sched_attr> {
    let mut attributes = sched_attr {
        size: 0,
        sched_policy: 0,
        sched_flags: 0,
        sched_nice: 0,
        sched_priority: 0,
        sched_runtime: 0,
        sched_deadline: 0,
        sched_period: 0,
    };
    // SAFETY: the kernel writes at most the given number of bytes, which is the size of the
    // structure, and any bytes are a valid value of it.
    let result = unsafe {
        syscall(
            SYS_sched_getattr,
            thread,
            &raw mut attributes,
            size_of::<sched_attr>(),
            0,
        )
    };
    check(result)?;
    Ok(attributes)
}

/// Returns the error of a system call that failed.
fn check(result: c_long) -> io::Result<()> {
    if result == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;
    use std::thread;

    use super::*;

    /// Returns the policy, the niceness and the time slice of this thread.
    fn schedule() -> (u32, i32, u64) {
        let attributes = attributes(0).unwrap();
        (
            attributes.sched_policy,
            attributes.sched_nice,
            attributes.sched_runtime,
        )
    }

    #[test]
    #[ignore = "needs a lab host"]
    fn all_threads_have_long_time_slices_until_the_end() {
        // The test has a thread of its own, because other tests would inherit its time slices.
        let test = thread::spawn(|| {
            let (policy, nice, normal) = schedule();
            let long = LONG.as_nanos().try_into().unwrap();
            let time_slices = LongTimeSlices::begin().unwrap();
            assert_eq!(schedule(), (policy, nice, long));
            let (go_on, wait) = channel();
            let inherits = thread::spawn(move || {
                let before = schedule();
                wait.recv().unwrap();
                (before, schedule())
            });
            // The other thread must have read its attributes by then.
            thread::sleep(Duration::from_millis(50));
            time_slices.end().unwrap();
            assert_eq!(schedule(), (policy, nice, normal));
            go_on.send(()).unwrap();
            let expected = ((policy, nice, long), (policy, nice, normal));
            assert_eq!(inherits.join().unwrap(), expected);
        });
        test.join().unwrap();
    }

    #[test]
    #[ignore = "needs a lab host"]
    fn only_chosen_threads_change() {
        let chosen = ChosenThreads::default();
        let long = LONG.as_nanos().try_into().unwrap();
        let (go_on, wait) = channel();
        let (begun, begins) = channel();
        let thread = {
            let chosen = chosen.clone();
            thread::spawn(move || {
                let normal = schedule();
                chosen.add_current().unwrap();
                begun.send(schedule()).unwrap();
                wait.recv().unwrap();
                (normal, schedule())
            })
        };
        let own = schedule();
        assert_eq!(begins.recv().unwrap(), (own.0, own.1, long));
        assert_eq!(schedule(), own);
        LongTimeSlices::from(chosen.clone()).end().unwrap();
        go_on.send(()).unwrap();
        let (before, after) = thread.join().unwrap();
        assert_eq!(before, after);
        // A thread that has ended is not an error.
        LongTimeSlices::from(chosen).end().unwrap();
    }

    #[test]
    fn a_missing_thread_is_an_error() {
        let error = set_time_slice(pid_t::MAX, LONG).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::ESRCH));
    }
}
