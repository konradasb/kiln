//! The files and events that a worker waits for on macOS, with a kernel queue (`kqueue`).
//!
//! The queue has the behaviour that the tasks expect from epoll with edge-triggered events: it
//! reports a file once for each arrival of data, whether or not the task reads it.
//!
//! An [`Event`] is a kernel queue itself, and needs special care. The outer queue reports only its
//! first signal until somebody takes it, but no task takes the events of its queues. [`wait`]
//! therefore takes each reported event before it returns. A signal that arrives before the take
//! belongs to the run of the task that follows, and a later one is reported by the next wait.
//!
//! [`wait`]: KernelQueue::wait
#![expect(unsafe_code, reason = "`rustix` has no immediate `kevent` call")]

use std::collections::BTreeMap;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::ptr;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kiln_event::Event;
use libc::{
    EV_ADD, EV_CLEAR, EV_DELETE, EVFILT_READ, EVFILT_WRITE, F_SETFD, FD_CLOEXEC,
    KEVENT_FLAG_IMMEDIATE, kevent64_s, timespec,
};

/// The maximum number of reports for each call of [`KernelQueue::wait`].
const REPORTS_AT_ONCE: usize = 32;

/// The arrival for which a worker waits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Arrival {
    /// New data in a file, or its end.
    Data,
    /// Room for new data in a file that was full.
    Room,
}

impl Arrival {
    /// Returns the filter of the kernel.
    fn filter(self) -> i16 {
        match self {
            Self::Data => EVFILT_READ,
            Self::Room => EVFILT_WRITE,
        }
    }
}

/// The reports of one call of [`KernelQueue::wait`]. A worker reuses the buffer, because clearing
/// it for each call takes time.
#[derive(Debug)]
pub(crate) struct Reports {
    /// The buffer for the kernel.
    buffer: [kevent64_s; REPORTS_AT_ONCE],
    /// The number of valid reports.
    count: usize,
}

impl Reports {
    /// Returns an empty buffer.
    pub(crate) fn new() -> Self {
        Self {
            buffer: [change(0, EVFILT_READ, 0, 0); REPORTS_AT_ONCE],
            count: 0,
        }
    }

    /// Returns the data of each source that was reported. A source can occur twice, once for each
    /// [`Arrival`].
    pub(crate) fn sources(&self) -> impl Iterator<Item = u64> {
        let reports = self.buffer.iter().take(self.count);
        reports.map(|report| report.udata)
    }
}

/// A kernel queue, which any thread can change while its worker waits.
#[derive(Debug)]
pub(crate) struct KernelQueue {
    /// The file descriptor.
    queue: OwnedFd,
    /// The watched events by their data. The queue has file descriptors of its own for them, so it
    /// never takes a signal from another event whose file descriptor has the same number later.
    events: Mutex<BTreeMap<u64, Event>>,
}

impl KernelQueue {
    /// Creates a queue that watches nothing.
    ///
    /// # Errors
    ///
    /// Fails if this process has reached its limit of files.
    pub(crate) fn new() -> io::Result<Self> {
        // SAFETY: the call takes no arguments.
        let queue = unsafe { libc::kqueue() };
        if queue < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call returned a new file descriptor, which nothing else owns.
        let queue = unsafe { OwnedFd::from_raw_fd(queue) };
        // SAFETY: the file descriptor is open, and the call takes no pointers.
        if unsafe { libc::fcntl(queue.as_raw_fd(), F_SETFD, FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            queue,
            events: Mutex::default(),
        })
    }

    /// Watches a file for an arrival. Data or room that exists already counts as one.
    ///
    /// # Errors
    ///
    /// Fails if the file does not support this.
    pub(crate) fn add(&self, file: &impl AsRawFd, arrival: Arrival, data: u64) -> io::Result<()> {
        let flags = EV_ADD | EV_CLEAR;
        self.apply(file.as_raw_fd(), arrival.filter(), flags, data)
    }

    /// Stops to watch a file for an arrival.
    ///
    /// # Errors
    ///
    /// Fails if the queue does not watch the file for this arrival.
    pub(crate) fn remove(&self, file: &impl AsRawFd, arrival: Arrival) -> io::Result<()> {
        self.apply(file.as_raw_fd(), arrival.filter(), EV_DELETE, 0)
    }

    /// Watches an event. The data must differ from those of all other events. The queue takes each
    /// signal, so nothing else can wait for the event.
    ///
    /// # Errors
    ///
    /// Fails if this process has reached its limit of files.
    pub(crate) fn add_event(&self, event: &Event, data: u64) -> io::Result<()> {
        let event = event.try_clone()?;
        // The lock is held during the change. A report can therefore never precede the entry.
        let mut events = self.events();
        self.add(&event, Arrival::Data, data)?;
        events.insert(data, event);
        Ok(())
    }

    /// Stops to watch the event with this data. Later signals remain in the event.
    pub(crate) fn remove_event(&self, data: u64) {
        // The kernel removes the event when its file descriptor is closed.
        self.events().remove(&data);
    }

    /// Waits for arrivals for at most this timeout, or without a limit if there is none.
    ///
    /// # Errors
    ///
    /// Fails if a signal interrupts the wait.
    pub(crate) fn wait(&self, timeout: Option<Duration>, reports: &mut Reports) -> io::Result<()> {
        reports.count = 0;
        let is_immediate = timeout == Some(Duration::ZERO);
        // The kernel takes a slower path for a timeout of zero than for the flag.
        let flags = if is_immediate {
            KEVENT_FLAG_IMMEDIATE
        } else {
            0
        };
        let timeout = timeout.filter(|_| !is_immediate).and_then(timespec_of);
        // SAFETY: the kernel writes at most `REPORTS_AT_ONCE` elements to the buffer, which is
        // borrowed mutably. `timeout` lives until the end of the call, and a null pointer denotes
        // the absence of a limit.
        let count = unsafe {
            libc::kevent64(
                self.queue.as_raw_fd(),
                ptr::null(),
                0,
                reports.buffer.as_mut_ptr(),
                i32::try_from(REPORTS_AT_ONCE).unwrap_or(i32::MAX),
                flags,
                timeout.as_ref().map_or(ptr::null(), ptr::from_ref),
            )
        };
        reports.count = usize::try_from(count).map_err(|_| io::Error::last_os_error())?;
        self.take_events(reports)
    }

    /// Takes the signals of the reported events.
    fn take_events(&self, reports: &Reports) -> io::Result<()> {
        if reports.count == 0 {
            return Ok(());
        }
        let events = self.events();
        for source in reports.sources() {
            if let Some(event) = events.get(&source) {
                event.take()?;
            }
        }
        Ok(())
    }

    /// Changes what the queue watches.
    fn apply(&self, file: RawFd, filter: i16, flags: u16, data: u64) -> io::Result<()> {
        let file = u64::try_from(file).map_err(io::Error::other)?;
        let change = change(file, filter, flags, data);
        // SAFETY: the kernel reads one element of the list. The other pointers are null, which the
        // call permits.
        let result = unsafe {
            libc::kevent64(
                self.queue.as_raw_fd(),
                &raw const change,
                1,
                ptr::null_mut(),
                0,
                0,
                ptr::null(),
            )
        };
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Locks the events. They are consistent even after a panic of another thread, because each
    /// change is one step.
    fn events(&self) -> MutexGuard<'_, BTreeMap<u64, Event>> {
        self.events.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Returns the description of a change for the kernel.
fn change(file: u64, filter: i16, flags: u16, data: u64) -> kevent64_s {
    kevent64_s {
        ident: file,
        filter,
        flags,
        fflags: 0,
        data: 0,
        udata: data,
        ext: [0; 2],
    }
}

/// Converts a timeout, or returns `None` for one of more than 292 billion years.
fn timespec_of(time: Duration) -> Option<timespec> {
    Some(timespec {
        tv_sec: time.as_secs().try_into().ok()?,
        tv_nsec: time.subsec_nanos().into(),
    })
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;
    use std::time::Instant;

    use super::*;

    /// Returns the sources that are reported within a timeout.
    fn reported(queue: &KernelQueue, timeout: Duration) -> Vec<u64> {
        let mut reports = Reports::new();
        queue.wait(Some(timeout), &mut reports).unwrap();
        reports.sources().collect()
    }

    /// Returns the sources that are reported immediately.
    fn reported_now(queue: &KernelQueue) -> Vec<u64> {
        reported(queue, Duration::ZERO)
    }

    #[test]
    fn an_event_is_reported_for_each_signal_without_a_take_by_the_task() {
        let queue = KernelQueue::new().unwrap();
        let (first, second) = (Event::new().unwrap(), Event::new().unwrap());
        // A signal before the registration counts.
        first.signal().unwrap();
        queue.add_event(&first, 1).unwrap();
        queue.add_event(&second, u64::MAX).unwrap();
        assert_eq!(reported_now(&queue), [1]);
        for _ in 0..3 {
            assert_eq!(reported_now(&queue), []);
            second.signal().unwrap();
            second.signal().unwrap();
            assert_eq!(reported_now(&queue), [u64::MAX]);
        }
    }

    #[test]
    fn a_removed_event_keeps_its_signals() {
        let queue = KernelQueue::new().unwrap();
        let event = Event::new().unwrap();
        queue.add_event(&event, 1).unwrap();
        queue.remove_event(1);
        event.signal().unwrap();
        assert_eq!(reported_now(&queue), []);
        assert!(event.take().unwrap());
        event.signal().unwrap();
        queue.add_event(&event, 2).unwrap();
        assert_eq!(reported_now(&queue), [2]);
    }

    #[test]
    fn no_signal_of_another_thread_is_lost() {
        const SIGNALS: usize = 50_000;

        let queue = KernelQueue::new().unwrap();
        let event = Event::new().unwrap();
        queue.add_event(&event, 1).unwrap();
        let sent = AtomicUsize::new(0);
        thread::scope(|scope| {
            scope.spawn(|| {
                for _ in 0..SIGNALS {
                    sent.fetch_add(1, Ordering::SeqCst);
                    event.signal().unwrap();
                }
            });
            // As a task does, the loop looks for work only after a report.
            let mut seen = 0;
            while seen < SIGNALS {
                assert_eq!(reported(&queue, Duration::from_secs(10)), [1]);
                seen = sent.load(Ordering::SeqCst);
            }
        });
    }

    #[test]
    fn a_socket_is_reported_for_each_arrival() {
        let queue = KernelQueue::new().unwrap();
        let (mut local, mut peer) = UnixStream::pair().unwrap();
        queue.add(&local, Arrival::Data, 7).unwrap();
        assert_eq!(reported_now(&queue), []);
        for _ in 0..2 {
            peer.write_all(b"data").unwrap();
            assert_eq!(reported_now(&queue), [7]);
            assert_eq!(reported_now(&queue), []);
        }
        local.read_exact(&mut [0; 8]).unwrap();
        drop(peer);
        assert_eq!(reported_now(&queue), [7]);
    }

    #[test]
    fn a_full_socket_is_reported_once_it_has_room() {
        let queue = KernelQueue::new().unwrap();
        let (mut local, mut peer) = UnixStream::pair().unwrap();
        local.set_nonblocking(true).unwrap();
        queue.add(&local, Arrival::Room, 7).unwrap();
        assert_eq!(reported_now(&queue), [7]);
        let mut written = 0;
        while let Ok(count) = local.write(&[0; 4096]) {
            written += count;
        }
        assert_eq!(reported_now(&queue), []);
        peer.read_exact(&mut vec![0; written]).unwrap();
        assert_eq!(reported_now(&queue), [7]);
        queue.remove(&local, Arrival::Room).unwrap();
        assert!(queue.remove(&local, Arrival::Room).is_err());
        queue.add(&local, Arrival::Room, 8).unwrap();
        assert_eq!(reported_now(&queue), [8]);
    }

    #[test]
    fn a_wait_ends_after_its_timeout() {
        let queue = KernelQueue::new().unwrap();
        let start = Instant::now();
        let timeout = Duration::from_millis(5);
        assert_eq!(reported(&queue, timeout), []);
        assert!(start.elapsed() >= timeout);
    }
}
