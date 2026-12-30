//! The memory statistics of the guest.
//!
//! The driver writes the statistics to a buffer at its start, and again each time the device
//! returns the buffer. The device therefore keeps the buffer until a client requests statistics.
//! The guest does no work for statistics that no client reads.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kiln_event::Event;
use kiln_memory::GuestMemory;
use kiln_units::ByteSize;
use kiln_virtio::{ActiveQueue, Chain, Queue, QueueError};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

/// The maximum number of entries per buffer. Linux writes 16 or fewer.
const MAX_ENTRIES: usize = 64;

/// An entry in the format of the driver.
#[derive(Clone, Copy, Debug, FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C, packed)]
struct Entry {
    /// The tag, which identifies the statistic.
    tag: u16,
    /// The value.
    value: u64,
}

/// The memory statistics of a guest. A driver can omit any of them, and the values are untrusted.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GuestStatistics {
    /// The total memory, without the memory that the kernel reserved at boot. Linux includes the
    /// balloon only if the guest can deflate it before it runs out of memory.
    pub total: Option<ByteSize>,
    /// The unused memory.
    pub free: Option<ByteSize>,
    /// The memory available to programs without swapping.
    pub available: Option<ByteSize>,
    /// The page cache, which can be read again from files.
    pub file_caches: Option<ByteSize>,
    /// The amount of data swapped in since boot.
    pub swapped_in: Option<ByteSize>,
    /// The amount of data swapped out since boot.
    pub swapped_out: Option<ByteSize>,
    /// The number of major page faults since boot.
    pub major_faults: Option<u64>,
    /// The number of minor page faults since boot.
    pub minor_faults: Option<u64>,
    /// The number of invocations of the OOM killer since boot.
    pub out_of_memory_kills: Option<u64>,
}

impl GuestStatistics {
    /// Parses the buffer of a driver.
    ///
    /// # Errors
    ///
    /// Fails if the buffer is not in RAM.
    pub(crate) fn read(memory: &GuestMemory, chain: &Chain) -> Result<Self, QueueError> {
        let mut statistics = Self::default();
        let mut readable = chain.readable();
        let entry_size = ByteSize::from_usize(size_of::<Entry>());
        for _ in 0..MAX_ENTRIES {
            if readable.size() < entry_size {
                break;
            }
            let Entry { tag, value } = readable.read(memory)?;
            statistics.set(u16::from_le(tag), u64::from_le(value));
        }
        Ok(statistics)
    }

    /// Stores an entry. Unknown tags are ignored.
    fn set(&mut self, tag: u16, value: u64) {
        let size = Some(ByteSize::from_bytes(value));
        let count = Some(value);
        match tag {
            0 => self.swapped_in = size,
            1 => self.swapped_out = size,
            2 => self.major_faults = count,
            3 => self.minor_faults = count,
            4 => self.free = size,
            5 => self.total = size,
            6 => self.available = size,
            7 => self.file_caches = size,
            10 => self.out_of_memory_kills = count,
            _ => {}
        }
    }
}

/// The requests for statistics from clients, and the responses from the task that serves the queue.
#[derive(Debug)]
pub(crate) struct StatisticsRequests {
    /// Wakes up the task after each request.
    event: Arc<Event>,
    /// Whether a request has arrived that the task has not taken yet.
    is_requested: AtomicBool,
    /// The responses of the driver.
    responses: Mutex<Responses>,
    /// Signalled for each response.
    has_responded: Condvar,
}

/// The responses of a driver.
#[derive(Debug, Default)]
struct Responses {
    /// The number of responses.
    count: u64,
    /// The last response.
    last: GuestStatistics,
}

impl StatisticsRequests {
    /// Returns an object without requests.
    pub(crate) fn new() -> io::Result<Self> {
        Ok(Self {
            event: Arc::new(Event::new()?),
            is_requested: AtomicBool::new(false),
            responses: Mutex::default(),
            has_responded: Condvar::new(),
        })
    }

    /// Returns the event that is signalled for each request.
    pub(crate) fn event(&self) -> &Arc<Event> {
        &self.event
    }

    /// Requests statistics, and waits for a response for at most this time.
    pub(crate) fn request(&self, timeout: Duration) -> Option<GuestStatistics> {
        let responses = self.responses();
        let before = responses.count;
        self.is_requested.store(true, Ordering::Release);
        // `signal` cannot fail for an event.
        let _ = self.event.signal();
        let is_waiting = |responses: &mut Responses| responses.count == before;
        let waited = self
            .has_responded
            .wait_timeout_while(responses, timeout, is_waiting);
        let (responses, waited) = waited.unwrap_or_else(PoisonError::into_inner);
        (!waited.timed_out()).then_some(responses.last)
    }

    /// Returns whether a request has arrived since the last call.
    pub(crate) fn take_request(&self) -> bool {
        self.is_requested.swap(false, Ordering::Acquire)
    }

    /// Completes all pending requests.
    fn respond(&self, statistics: GuestStatistics) {
        let mut responses = self.responses();
        responses.count = responses.count.wrapping_add(1);
        responses.last = statistics;
        self.has_responded.notify_all();
    }

    /// Returns the responses. No thread panics while it holds the lock.
    fn responses(&self) -> MutexGuard<'_, Responses> {
        self.responses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// The progress of a request to the driver.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Progress {
    /// No request is pending.
    #[default]
    Idle,
    /// A request is pending, and the driver has not been notified.
    Pending,
    /// The driver has its buffer, and will return it with a response.
    Sent,
}

/// The exchange of the single statistics buffer with the driver.
#[derive(Debug, Default)]
pub(crate) struct Exchange {
    /// The buffer, unless the driver owns it.
    kept: Option<Chain>,
    /// The progress of the current request.
    progress: Progress,
}

impl Exchange {
    /// Records a request.
    pub(crate) fn request(&mut self) {
        if self.progress == Progress::Idle {
            self.progress = Progress::Pending;
        }
    }

    /// Receives the buffer from the driver, and returns it if a request is pending. Returns whether
    /// more work may be available.
    ///
    /// # Errors
    ///
    /// Fails if the driver violates the protocol.
    pub(crate) fn advance(
        &mut self,
        active: &mut ActiveQueue,
        requests: &StatisticsRequests,
    ) -> Result<bool, QueueError> {
        if self.kept.is_none()
            && let Some(chain) = active.queue.pop()?
        {
            // Statistics from before the request can be out of date, so they are ignored.
            if self.progress == Progress::Sent {
                requests.respond(GuestStatistics::read(active.queue.memory(), &chain)?);
                self.progress = Progress::Idle;
            }
            self.kept = Some(chain);
        }
        if self.progress == Progress::Pending
            && let Some(chain) = self.kept.take()
        {
            active.queue.complete(chain, 0)?;
            active.publish()?;
            self.progress = Progress::Sent;
        }
        if self.kept.is_some() {
            return Ok(false);
        }
        active.queue.resume_notifications()
    }

    /// Ends the exchange, and leaves the buffer to the next session, in this process or another
    /// one.
    pub(crate) fn end(self, queue: &mut Queue) {
        if let Some(chain) = self.kept {
            queue.put_back(chain);
        }
    }
}
