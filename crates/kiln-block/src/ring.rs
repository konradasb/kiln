//! Asynchronous requests to the host's kernel.
//!
//! The kernel receives addresses in guest memory or of a page of an overlay's map. A [`Ring`] keeps
//! the memory mapping, the page and the request alive for as long as the kernel may use them.
//!
//! The worker executes requests to files in memory itself, within a limit for each turn. It shares
//! large reads with the kernel, so that two threads copy at the same time. [`IoMethod`] determines
//! whether the worker also executes requests to other files.
//!
//! A disk can bypass the page cache of the host. Its requests need aligned buffers: see
//! [`direct_requests`].
//!
//! [`IoMethod`]: crate::IoMethod

mod bounce;
mod direct_requests;

use std::collections::VecDeque;
use std::io;
use std::mem;
use std::ops::Range;
use std::os::fd::{AsFd, OwnedFd};
use std::sync::Arc;
use std::time::Instant;

use io_uring::types::FsyncFlags;
use io_uring::{opcode, squeue};
use kiln_direct_io::BlockClaim;
use kiln_memory::{GuestMemory, IoBuffers, MemoryError};
use kiln_overlay::MapPage;
use kiln_units::ByteSize;
use kiln_virtio::{Buffers, QueueError};
use zerocopy::IntoBytes;

use crate::block_order::QueueClaims;
use crate::disk_ring::DiskFile;
use crate::kernel_queues::KernelQueues;
use crate::memory_files::Executor;
use crate::slow_writes::SlowWrites;
use crate::spare_queues::SpareRing;
use crate::storage::Storage;
use crate::system_calls::{execute, step_of};
use bounce::Bounce;
use direct_requests::DirectRequests;

/// The maximum number of bytes that the worker copies itself in one turn. It takes less than a
/// millisecond, so that other tasks of the worker are not delayed.
const COPIED_AT_ONCE: ByteSize = ByteSize::from_mib(1);

/// The maximum number of shared reads in the kernel. The kernel executes them one after another in
/// one thread. The second read keeps this thread busy when the first completes.
const SHARED_IN_KERNEL: usize = 2;

/// An operation for the kernel.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Operation<'request> {
    /// Reads from a file.
    Read {
        /// The file.
        file: DiskFile,
        /// The position in the file.
        position: u64,
        /// The destination.
        buffers: Buffers<'request>,
    },
    /// Writes to a file.
    Write {
        /// The file.
        file: DiskFile,
        /// The position in the file.
        position: u64,
        /// The source.
        buffers: Buffers<'request>,
        /// Whether the data must be durable at completion.
        is_durable: bool,
    },
    /// Writes a page of an overlay's map.
    WritePage {
        /// The overlay.
        file: DiskFile,
        /// The position in the file.
        position: u64,
        /// The page. Shared ownership prevents changes while the kernel uses it.
        page: &'request Arc<MapPage>,
    },
    /// Replaces a range of a file with zeros.
    Clear {
        /// The file.
        file: DiskFile,
        /// The position in the file.
        position: u64,
        /// The size of the range.
        size: ByteSize,
        /// The effect on the storage.
        clearing: Clearing,
    },
    /// Syncs a file.
    Flush {
        /// The file.
        file: DiskFile,
    },
}

/// The effect of [`Operation::Clear`] on the storage of the range.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Clearing {
    /// The range becomes a hole.
    Deallocate,
    /// The range keeps its storage.
    Keep,
}

impl Clearing {
    /// Returns the mode of `fallocate`.
    pub(crate) fn mode(self) -> i32 {
        let mode = match self {
            Self::Deallocate => libc::FALLOC_FL_PUNCH_HOLE,
            Self::Keep => libc::FALLOC_FL_ZERO_RANGE,
        };
        mode | libc::FALLOC_FL_KEEP_SIZE
    }
}

/// Work that a ring can submit.
pub(crate) trait Submission {
    /// Returns the operation for the kernel.
    fn operation(&self) -> Result<Operation<'_>, QueueError>;

    /// Returns whether the operation may continue after the end of the session. It must use no
    /// memory, and the next session must process its result.
    fn may_outlive_session(&self) -> bool;
}

impl Operation<'_> {
    /// Returns the file of the operation.
    pub(crate) fn file(&self) -> DiskFile {
        match self {
            Self::Read { file, .. }
            | Self::Write { file, .. }
            | Self::WritePage { file, .. }
            | Self::Clear { file, .. }
            | Self::Flush { file } => *file,
        }
    }
}

/// The requests of a disk to the kernel.
pub(crate) struct Ring<Request> {
    /// The disk.
    storage: Arc<Storage>,
    /// The queues shared with the kernel, unless the worker executes all requests.
    queues: Option<KernelQueues>,
    /// The requests that the worker executes itself.
    own: VecDeque<OwnRequest>,
    /// The large reads that neither the kernel nor the worker has begun.
    shared: VecDeque<SlotEntry>,
    /// The number of shared reads in the kernel.
    shared_in_kernel: usize,
    /// The number of bytes that the worker can still copy in this turn.
    copies_left: ByteSize,
    /// Decides whether the worker executes small writes.
    slow_writes: SlowWrites,
    /// The state of the requests, if the disk bypasses the page cache of the host.
    direct: Option<DirectRequests>,
    /// The requests in flight.
    requests: Requests<Request>,
}

/// An entry for the kernel. Only [`Ring::push`] creates entries, from the buffers in the slot.
struct SlotEntry {
    /// The slot of the request.
    index: usize,
    /// The entry.
    entry: squeue::Entry,
}

/// A request that the worker executes.
enum OwnRequest {
    /// The worker always executes the request in this slot.
    Always(usize),
    /// The kernel can execute this write too.
    WhileFast(SlotEntry),
}

/// The requests that the kernel may be processing.
struct Requests<Request> {
    /// The slots. The kernel receives the index of a slot as user data.
    slots: Vec<Slot<Request>>,
    /// The indices of the free slots.
    free: Vec<usize>,
}

/// A slot for a request.
struct Slot<Request> {
    /// The request, while it is in flight.
    request: Option<Request>,
    /// The buffers of the request. They keep the memory mapped, and do not change while a request
    /// is in flight.
    buffers: IoBuffers,
    /// The page of a map that is being written.
    page: Option<Arc<MapPage>>,
    /// Whether the kernel writes to the buffers.
    is_read: bool,
    /// Whether the request is a shared read in the kernel.
    is_shared: bool,
    /// The transfer through an aligned buffer, if the request needs one.
    bounce: Option<Bounce>,
    /// The claim of the blocks that the request changes, if one is necessary.
    claim: Option<BlockClaim>,
}

impl<Request> Requests<Request> {
    /// Returns the next free slot and its index.
    fn next_free(&mut self) -> Option<(usize, &mut Slot<Request>)> {
        let index = *self.free.last()?;
        Some((index, self.slots.get_mut(index)?))
    }
}

impl<Request: Submission> Ring<Request> {
    /// Returns a ring for the requests to a disk. If the previous session has left a sync in
    /// flight, `earlier_sync` represents it, and [`Self::take_completed`] returns both this value
    /// and the result. `claims` orders the writes of all queues, if the disk needs this.
    ///
    /// # Errors
    ///
    /// Fails if the previous driver of the disk still has requests in flight.
    pub(crate) fn new(
        storage: Arc<Storage>,
        memory: &GuestMemory,
        earlier_sync: Request,
        claims: Option<QueueClaims>,
    ) -> io::Result<Self> {
        let ring = storage.spare_queues.take()?;
        let size = storage.queue_size;
        let slots = (0..size).map(|_| Slot {
            request: None,
            buffers: IoBuffers::new(memory.clone()),
            page: None,
            is_read: false,
            is_shared: false,
            bounce: None,
            claim: None,
        });
        let mut requests = Requests {
            slots: slots.collect(),
            free: (0..usize::from(size)).collect(),
        };
        if let Some(index) = ring.earlier_sync
            && let Some(slot) = requests.slots.get_mut(index)
        {
            slot.request = Some(earlier_sync);
            requests.free.retain(|free| *free != index);
        }
        let alignment = storage.disk.alignment();
        Ok(Self {
            direct: alignment.map(|alignment| DirectRequests::new(alignment, claims)),
            storage,
            queues: ring.queues,
            own: VecDeque::new(),
            shared: VecDeque::new(),
            shared_in_kernel: 0,
            copies_left: COPIED_AT_ONCE,
            slow_writes: SlowWrites::default(),
            requests,
        })
    }

    /// Returns the queues for the next session. They are missing unless [`Self::can_rest`] returns
    /// true. The next driver would otherwise reuse buffers that the kernel still accesses.
    pub(crate) fn into_spare(mut self) -> SpareRing {
        let earlier_sync = self.outliving();
        if let Some(index) = earlier_sync
            && let Some(slot) = self.requests.slots.get_mut(index)
        {
            slot.request = None;
            self.requests.free.push(index);
        }
        let is_idle = self.is_idle();
        SpareRing {
            queues: self.queues.filter(|_| is_idle),
            earlier_sync,
        }
    }

    /// Returns a descriptor that becomes readable when the kernel completes a request, if it
    /// receives any.
    pub(crate) fn completions(&self) -> io::Result<Option<OwnedFd>> {
        let queues = self.queues.as_ref();
        let descriptor = queues.map(|queues| queues.as_fd().try_clone_to_owned());
        descriptor.transpose()
    }

    /// Returns whether no request is in flight.
    pub(crate) fn is_idle(&self) -> bool {
        self.requests.free.len() == self.requests.slots.len()
    }

    /// Returns whether the session can end: no request is in flight, except one that may outlive
    /// the session.
    pub(crate) fn can_rest(&self) -> bool {
        self.is_idle() || self.outliving().is_some()
    }

    /// Returns the slot of the only request in flight, if it may outlive the session.
    pub(crate) fn outliving(&self) -> Option<usize> {
        if self.has_unsubmitted() {
            return None;
        }
        let slots = self.requests.slots.iter().enumerate();
        let mut in_flight = slots.filter_map(|(index, slot)| Some((index, slot.request.as_ref()?)));
        let (index, request) = in_flight.next()?;
        let is_only_one = in_flight.next().is_none();
        (is_only_one && request.may_outlive_session()).then_some(index)
    }

    /// Returns whether requests remain for the next turn: the kernel has not accepted them yet, or
    /// the worker has reached its limit. The requests that wait for others do not count.
    pub(crate) fn has_unsubmitted(&self) -> bool {
        let has_failed = self.direct.as_ref().is_some_and(DirectRequests::has_failed);
        !self.own.is_empty() || !self.shared.is_empty() || self.has_new_entries() || has_failed
    }

    /// Returns whether the kernel has not accepted all entries yet.
    fn has_new_entries(&self) -> bool {
        let queues = self.queues.as_ref();
        queues.is_some_and(KernelQueues::has_waiting)
    }

    /// Begins a turn of the worker, with a new limit for its own copies.
    pub(crate) fn begin_turn(&mut self) {
        self.copies_left = COPIED_AT_ONCE;
        // The task of another queue may have completed a write.
        self.start_waiting();
    }

    /// Adds a request. The kernel receives it with the next [`Ring::submit`].
    ///
    /// Returns the request if all slots are in use, or if a part of the data to write was lost.
    ///
    /// # Errors
    ///
    /// Fails if a buffer is not in RAM.
    pub(crate) fn push(&mut self, request: Request) -> Result<Result<(), Request>, QueueError> {
        if self.direct.is_some() {
            return self.push_direct(request);
        }
        let Some((index, slot)) = self.requests.next_free() else {
            return Ok(Err(request));
        };
        let mut operation = request.operation()?;
        let executor = match self.storage.executor_of(&operation) {
            Executor::WorkerWhileFast if self.slow_writes.are_expected() => Executor::Kernel,
            executor => executor,
        };
        if executor == Executor::Worker {
            operation = step_of(operation)?;
        }
        let is_read = matches!(operation, Operation::Read { .. });
        slot.page = match operation {
            Operation::WritePage { page, .. } => Some(Arc::clone(page)),
            _ => None,
        };
        let entry = entry(&operation, &mut slot.buffers)?;
        // An index always fits.
        let entry = entry.user_data(u64::try_from(index).unwrap_or(u64::MAX));
        // The kernel would write zeros in place of the lost data.
        if matches!(operation, Operation::Write { .. })
            && let Err(error) = slot.buffers.wait_for_content()
        {
            log::debug!("a write to a disk was not submitted: {error}");
            return Ok(Err(request));
        }
        let entry = SlotEntry { index, entry };
        match executor {
            Executor::Worker => self.own.push_back(OwnRequest::Always(index)),
            Executor::WorkerWhileFast => self.own.push_back(OwnRequest::WhileFast(entry)),
            Executor::Either => self.shared.push_back(entry),
            Executor::Kernel => {
                if !pass_to_kernel(self.queues.as_mut(), &entry) {
                    return Ok(Err(request));
                }
            }
        }
        slot.is_read = is_read;
        slot.request = Some(request);
        self.requests.free.pop();
        self.share_with_kernel();
        Ok(Ok(()))
    }

    /// Tells the kernel that a range of a file will be read soon, so that it reads the range into
    /// the page cache. The kernel receives the hint with the next [`Ring::submit`].
    pub(crate) fn announce(&mut self, file: DiskFile, positions: &Range<u64>) {
        // Direct I/O does not use the page cache.
        if self.direct.is_none()
            && !self.storage.is_in_memory(file)
            && let Some(queues) = &mut self.queues
        {
            queues.push_hint(file, positions);
        }
    }

    /// Passes shared reads to the kernel, up to its limit. It receives them with the next
    /// [`Ring::submit`].
    fn share_with_kernel(&mut self) {
        while self.shared_in_kernel < SHARED_IN_KERNEL
            && let Some(read) = self.shared.front()
            && let Some(slot) = self.requests.slots.get_mut(read.index)
            && pass_to_kernel(self.queues.as_mut(), read)
        {
            slot.is_shared = true;
            self.shared_in_kernel = self.shared_in_kernel.saturating_add(1);
            self.shared.pop_front();
        }
    }

    /// Submits all new requests to the kernel. If the kernel cannot accept them now,
    /// [`Ring::has_unsubmitted`] returns true.
    pub(crate) fn submit(&mut self) {
        if self.has_new_entries()
            && let Some(Err(error)) = self.queues.as_ref().map(KernelQueues::submit)
        {
            // The kernel has a temporary lack of memory, or a signal interrupted the call.
            log::debug!("the kernel does not accept requests: {error}");
        }
    }

    /// Takes a completed request with the number of bytes read or written. If the kernel has
    /// completed none, the worker executes one of its own.
    pub(crate) fn take_completed(&mut self) -> Option<(Request, io::Result<u32>)> {
        let failed = self.direct.as_mut().and_then(DirectRequests::take_failed);
        let failed = failed.map(|(index, error)| (index, Err(error)));
        let completed = failed.or_else(|| self.completed_by_kernel());
        let (index, result) = completed.or_else(|| self.execute_own())?;
        let slot = self.requests.slots.get_mut(index)?;
        let request = slot.request.take()?;
        slot.page = None;
        self.requests.free.push(index);
        if let Ok(count) = result
            && slot.is_read
            && slot.bounce.is_none()
        {
            slot.buffers
                .mark_written(ByteSize::from_bytes(count.into()));
        }
        // An idle disk must not keep an attached file mapped.
        slot.buffers.clear();
        if let Some(direct) = &mut self.direct {
            direct.recycle(slot.bounce.take(), slot.claim.take());
            self.start_waiting();
        }
        Some((request, result))
    }

    /// Returns the slot and the result of a request that the kernel has completed.
    fn completed_by_kernel(&mut self) -> Option<(usize, io::Result<u32>)> {
        loop {
            let completion = self.queues.as_mut()?.next_completion()?;
            let index = usize::try_from(completion.user_data).ok()?;
            let slot = self.requests.slots.get_mut(index)?;
            if mem::take(&mut slot.is_shared) {
                self.shared_in_kernel = self.shared_in_kernel.saturating_sub(1);
                self.share_with_kernel();
                return Some((index, completion.outcome()));
            }
            let Some(bounce) = &mut slot.bounce else {
                return Some((index, completion.outcome()));
            };
            if let Some(result) = bounce.end_stage(completion.outcome(), &slot.buffers) {
                return Some((index, result));
            }
            if !pass_to_kernel(self.queues.as_mut(), &bounce.slot_entry(index)) {
                // The queue has an entry for each slot. The caller would repeat the request.
                return Some((index, Err(io::ErrorKind::WouldBlock.into())));
            }
        }
    }

    /// Executes a request in the worker, unless it has reached its limit. Returns the slot and the
    /// result.
    fn execute_own(&mut self) -> Option<(usize, io::Result<u32>)> {
        if self.copies_left == ByteSize::ZERO {
            return None;
        }
        let (index, may_wait) = match self.own.pop_front() {
            Some(OwnRequest::Always(index)) => (index, false),
            Some(OwnRequest::WhileFast(entry)) => (entry.index, true),
            None => (self.shared.pop_front()?.index, false),
        };
        // The kernel executes its share at the same time.
        self.submit();
        let slot = self.requests.slots.get_mut(index)?;
        let operation = slot.request.as_ref()?.operation().ok()?;
        let file = self.storage.file(operation.file())?;
        let started = may_wait.then(Instant::now);
        let result = match &mut slot.bounce {
            Some(bounce) => bounce.execute(file, &slot.buffers),
            None => execute(file, &operation, &slot.buffers),
        };
        let left = self.copies_left.checked_sub(slot.buffers.size());
        self.copies_left = left.unwrap_or(ByteSize::ZERO);
        if let Some(started) = started
            && self.slow_writes.record(started, Instant::now())
        {
            self.pass_writes_to_kernel();
        }
        Some((index, result))
    }

    /// Passes all writes to the kernel that the worker has not begun.
    fn pass_writes_to_kernel(&mut self) {
        let queues = &mut self.queues;
        self.own.retain(|request| match request {
            OwnRequest::Always(_) => true,
            OwnRequest::WhileFast(entry) => !pass_to_kernel(queues.as_mut(), entry),
        });
    }
}

impl<Request> Drop for Requests<Request> {
    fn drop(&mut self) {
        // A device stops only when no request is in flight. If one is, the kernel may still use
        // this memory, so it is leaked.
        if self.free.len() < self.slots.len() {
            log::error!("a disk was closed with requests in flight, and their memory is leaked");
            mem::forget(mem::take(&mut self.slots));
        }
    }
}

/// Adds an entry to the submission queue. Returns false if there is no space, or no queue.
fn pass_to_kernel(queues: Option<&mut KernelQueues>, entry: &SlotEntry) -> bool {
    // SAFETY: the entry contains the address of the vectors in the buffers of its slot, which
    // contain addresses in guest memory, or the address of the page in the slot. All of them stay
    // valid until the completion: the buffers and the page of a slot with a request never change, a
    // shared page is immutable, and `Requests` keeps them if it is dropped with a request in
    // flight. The guest expects changes of a device-writable buffer, and no reference to its memory
    // exists. Alternatively, the entry contains the address of the vector in the bounce of the
    // slot, which refers to the memory of the bounce. The same applies to both, and only the
    // completion ends in an access to this memory.
    queues.is_some_and(|queues| unsafe { queues.push(&entry.entry) })
}

/// Returns the submission queue entry of an operation. It contains the address of the page, or the
/// address of the vectors of `list`, which are filled with the buffers of the operation.
fn entry(operation: &Operation<'_>, list: &mut IoBuffers) -> Result<squeue::Entry, MemoryError> {
    list.clear();
    if let Operation::Read { buffers, .. } | Operation::Write { buffers, .. } = operation {
        for part in buffers.parts() {
            list.push(part.address, part.size)?;
        }
    }
    let vectors = list.vectors();
    let count = u32::try_from(vectors.len()).unwrap_or(u32::MAX);
    Ok(match operation {
        Operation::Read { file, position, .. } => {
            let read = opcode::Readv::new(file.registered(), vectors.as_ptr(), count);
            read.offset(*position).build()
        }
        Operation::Write {
            file,
            position,
            is_durable,
            ..
        } => {
            let flags = if *is_durable { libc::RWF_DSYNC } else { 0 };
            let write = opcode::Writev::new(file.registered(), vectors.as_ptr(), count);
            write.offset(*position).rw_flags(flags).build()
        }
        Operation::WritePage {
            file,
            position,
            page,
        } => {
            let bytes = page.as_bytes();
            let size = u32::try_from(bytes.len()).unwrap_or(0);
            let write = opcode::Write::new(file.registered(), bytes.as_ptr(), size);
            write.offset(*position).build()
        }
        Operation::Clear {
            file,
            position,
            size,
            clearing,
        } => {
            let clear = opcode::Fallocate::new(file.registered(), size.as_u64());
            clear.offset(*position).mode(clearing.mode()).build()
        }
        Operation::Flush { file } => {
            let flush = opcode::Fsync::new(file.registered());
            flush.flags(FsyncFlags::DATASYNC).build()
        }
    })
}
