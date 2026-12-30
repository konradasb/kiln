//! The files and events that a worker waits for on Linux, with epoll.
//!
//! All files are registered as edge-triggered. An event then never has to be read: epoll reports
//! each of its signals once.

use std::io;
use std::num::NonZero;
use std::os::fd::{AsRawFd, RawFd};
use std::time::Duration;

use kiln_event::Event;
use rustix::thread::set_current_timer_slack;
use vmm_sys_util::epoll::{ControlOperation, Epoll, EpollEvent, EventSet};

use crate::sources::Interest;

#[expect(unsafe_code, reason = "waits for events with a precise timeout")]
mod precise_wait;

use precise_wait::precise_wait;

/// The maximum number of reports for each call of [`Poller::wait`].
const REPORTS_AT_ONCE: usize = 32;

/// The maximum delay of the end of a pause, in nanoseconds. The default is 50 µs, as long as the
/// shortest pauses.
const TIMER_SLACK: NonZero<u64> = NonZero::<u64>::MIN;

/// Makes the timeouts of the calling thread precise.
///
/// # Errors
///
/// Fails if the kernel refuses the change.
pub(crate) fn make_timeouts_precise() -> io::Result<()> {
    Ok(set_current_timer_slack(Some(TIMER_SLACK))?)
}

/// The reports of one call of [`Poller::wait`]. A worker reuses the buffer, because clearing it for
/// each call takes time.
pub(crate) struct Reports {
    /// The buffer for the kernel.
    buffer: [EpollEvent; REPORTS_AT_ONCE],
    /// The number of valid reports.
    count: usize,
}

impl Reports {
    /// Returns an empty buffer.
    pub(crate) fn new() -> Self {
        Self {
            buffer: [EpollEvent::default(); REPORTS_AT_ONCE],
            count: 0,
        }
    }

    /// Returns whether there is no report.
    pub(crate) fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Returns the data of each source that was reported.
    pub(crate) fn sources(&self) -> impl Iterator<Item = u64> {
        let reports = self.buffer.iter().take(self.count);
        reports.map(EpollEvent::data)
    }
}

/// An epoll instance, which any thread can change while its worker waits.
#[derive(Debug)]
pub(crate) struct Poller(Epoll);

impl Poller {
    /// Creates an instance that watches nothing.
    ///
    /// # Errors
    ///
    /// Fails if this process has reached its limit of files.
    pub(crate) fn new() -> io::Result<Self> {
        Epoll::new().map(Self)
    }

    /// Watches a file. Data or room that exists already counts as an arrival.
    ///
    /// # Errors
    ///
    /// Fails if the file does not support epoll, or if the user's limit of epoll watches is
    /// reached.
    pub(crate) fn add(&self, file: RawFd, interest: Interest, data: u64) -> io::Result<()> {
        let event = EpollEvent::new(event_set(interest), data);
        self.0.ctl(ControlOperation::Add, file, event)
    }

    /// Watches an event.
    ///
    /// # Errors
    ///
    /// Fails under the same conditions as [`Self::add`].
    pub(crate) fn add_event(&self, event: &Event, data: u64) -> io::Result<()> {
        self.add(event.as_raw_fd(), Interest::Data, data)
    }

    /// Changes what a watched file is watched for.
    ///
    /// # Errors
    ///
    /// Fails if the kernel has no memory.
    pub(crate) fn change(&self, file: RawFd, interest: Interest, data: u64) -> io::Result<()> {
        let event = EpollEvent::new(event_set(interest), data);
        self.0.ctl(ControlOperation::Modify, file, event)
    }

    /// Stops watching a file or an event with this data.
    ///
    /// # Errors
    ///
    /// Fails if it is not watched.
    pub(crate) fn remove(&self, file: RawFd, _data: u64) -> io::Result<()> {
        let operation = ControlOperation::Delete;
        self.0.ctl(operation, file, EpollEvent::default())
    }

    /// Waits for arrivals for at most this timeout, or without a limit if there is none.
    ///
    /// # Errors
    ///
    /// Fails if a signal interrupts the wait.
    pub(crate) fn wait(&self, timeout: Option<Duration>, reports: &mut Reports) -> io::Result<()> {
        reports.count = 0;
        let Self(epoll) = self;
        reports.count = match timeout {
            None => epoll.wait(-1, &mut reports.buffer),
            Some(Duration::ZERO) => epoll.wait(0, &mut reports.buffer),
            Some(timeout) => precise_wait(epoll, timeout, &mut reports.buffer),
        }?;
        Ok(())
    }
}

/// Returns the edge-triggered events of epoll for an interest.
fn event_set(interest: Interest) -> EventSet {
    let events = match interest {
        Interest::Data => EventSet::IN,
        Interest::Room => EventSet::OUT,
        Interest::DataAndRoom => EventSet::IN | EventSet::OUT,
    };
    events | EventSet::EDGE_TRIGGERED
}
