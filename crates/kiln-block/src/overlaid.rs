//! The serving of a disk with an overlay.
//!
//! A read may need several files, one after the other. A write is entered in the map only after its
//! completion, because the overlay does not contain the data before. A discard only affects sectors
//! that the overlay contains, so that it never grows the overlay.
//!
//! The queues of the disk share the overlay, because all of them read and extend its map. A flush
//! is a commit of several steps, which the task of one queue executes. The commit covers the
//! completed writes of all queues, and completes the waiting flushes of all of them. Flushes that
//! arrive during a commit share the next.
//!
//! A session can end while requests wait for a commit. The next session repeats them, in this
//! process or in another one. The sync of an unfinished commit continues, and no commit begins
//! before its result is known.
//!
//! During the copy of the overlay for a snapshot, writes to uncopied sectors are held.

use std::io;
use std::mem;
use std::ops::Range;
use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kiln_event::Event;
use kiln_memory::GuestMemory;
use kiln_overlay::{CommitOutcome, Overlay, Step, StepOutcome};
use kiln_units::ByteSize;
use kiln_virtio::QueueError;

use crate::copy_guard::{CopyGuard, WriteOrder};
use crate::disk_file::DiskFile;
use crate::overlay_file::{Lifetime, OverlayFile, record_failed_sync};
use crate::request::{Located, Request, Status};
use crate::settling::{Settlement, Settling};

/// The overlay of a disk, as one of its queues uses it.
pub(crate) struct Overlaid {
    /// The state that all queues share.
    shared: Arc<SharedOverlay>,
    /// The position of the queue in the shared state.
    index: usize,
    /// The writes that wait for the copy of their sectors.
    held: Vec<Request>,
}

/// The state that all queues of a disk share.
pub(crate) struct SharedOverlay {
    /// The state that changes.
    state: Mutex<State>,
    /// The lifetime of the overlay.
    lifetime: Lifetime,
    /// Wakes the task of each queue after a commit that another task executed, and when held writes
    /// may be submitted. Empty for a single queue.
    wakeups: Vec<Arc<Event>>,
}

/// The state of an overlay that is in use.
struct State {
    /// The overlay.
    overlay: Overlay,
    /// The state of the layer below, until it is durable. The overlay cannot be durable before the
    /// layer.
    below: Option<Settling>,
    /// Orders writes and the copy of the overlay for a snapshot.
    guard: Option<CopyGuard>,
    /// The queue whose task executes the current commit.
    committer: Option<usize>,
    /// Whether a sync of an earlier session is in flight, whose error would be missing from the
    /// next sync.
    has_earlier_sync: bool,
    /// The requests of each queue that depend on commits.
    queues: Vec<DurableRequests>,
}

/// The requests of a queue that complete when all earlier writes are durable.
#[derive(Default)]
struct DurableRequests {
    /// The requests that the current commit completes.
    committing: Vec<Request>,
    /// Later requests. The current commit may not include their data.
    waiting: Vec<Request>,
    /// The requests whose commit has ended, with its result.
    ended: Vec<(Vec<Request>, Status)>,
}

/// The next action for the requests that depend on commits.
pub(crate) enum Next {
    /// Submit this step.
    Step(Step),
    /// Complete these requests.
    Answer(Vec<Request>, Status),
    /// None until a step or request completes, a commit of another task ends, or the layer below
    /// becomes durable.
    Nothing,
}

impl DurableRequests {
    /// Returns whether there is no request.
    fn is_empty(&self) -> bool {
        self.committing.is_empty() && self.waiting.is_empty() && self.ended.is_empty()
    }

    /// Ends the current commit with this result.
    fn end_commit(&mut self, status: Status) {
        if !self.committing.is_empty() {
            let requests = mem::take(&mut self.committing);
            self.ended.push((requests, status));
        }
    }

    /// Returns all requests.
    fn into_requests(self) -> Vec<Request> {
        let ended = self.ended.into_iter().flat_map(|(requests, _)| requests);
        let open = self.committing.into_iter().chain(self.waiting);
        open.chain(ended).collect()
    }
}

impl State {
    /// Starts a commit for the waiting requests of all queues, if the overlay permits one. The task
    /// of queue `index` executes it. Returns whether requests of any queue have ended instead.
    fn begin_commit(&mut self, index: usize) -> bool {
        let is_wanted = self.queues.iter().any(|queue| !queue.waiting.is_empty());
        if self.committer.is_some() || self.has_earlier_sync || !is_wanted {
            return false;
        }
        let settlement = self.below.as_ref().map(Settling::settlement);
        if settlement == Some(Settlement::Pending) {
            return false;
        }
        for queue in &mut self.queues {
            queue.committing = mem::take(&mut queue.waiting);
        }
        if settlement == Some(Settlement::Failed) || self.overlay.begin_commit().is_err() {
            self.end_commit(Status::Failed);
            return true;
        }
        self.below = None;
        self.committer = Some(index);
        false
    }

    /// Takes requests of queue `index` whose commit has ended, with its result.
    fn pop_ended(&mut self, index: usize) -> Option<(Vec<Request>, Status)> {
        self.queues.get_mut(index)?.ended.pop()
    }

    /// Ends the current commit with this result.
    fn end_commit(&mut self, status: Status) {
        self.committer = None;
        for queue in &mut self.queues {
            queue.end_commit(status);
        }
    }

    /// Ends the current commit without a result. The next one completes its requests.
    fn abandon_commit(&mut self) {
        self.overlay.abandon_commit();
        self.committer = None;
        for queue in &mut self.queues {
            queue.waiting.append(&mut queue.committing);
        }
    }

    /// Records discarded sectors. The overlay contains zeros for those that it contained before,
    /// and the others keep their location.
    fn record_discard(&mut self, mut sectors: Range<u64>) {
        while let Some(own) = self.overlay.next_own(sectors.clone()) {
            sectors.start = own.end;
            self.overlay.insert(own);
        }
    }
}

impl SharedOverlay {
    /// Calls `access` with the overlay.
    pub(crate) fn with_overlay<T>(&self, access: impl FnOnce(&mut Overlay) -> T) -> T {
        access(&mut self.state().overlay)
    }

    /// Returns the state that changes.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wakes the tasks of all queues except `index`.
    fn wake_others(&self, index: usize) {
        let wakeups = self.wakeups.iter().enumerate();
        for (_, wakeup) in wakeups.filter(|(other, _)| *other != index) {
            wakeup.signal();
        }
    }
}

impl Overlaid {
    /// Takes the overlay from its file, for each of `count` queues. `wakeups` contains an event for
    /// each queue, or none for a single one.
    ///
    /// # Errors
    ///
    /// Fails if the previous driver still has requests in flight.
    pub(crate) fn for_queues(
        file: &OverlayFile,
        count: usize,
        wakeups: &[Arc<Event>],
    ) -> io::Result<Vec<Self>> {
        let mut in_use = file.in_use();
        let guard = file.copy_guard();
        if let Some(guard) = &guard {
            guard.wake_tasks(wakeups);
        }
        let state = State {
            overlay: file.take()?,
            // Flushes of a temporary overlay wait for nothing.
            below: file
                .below()
                .filter(|_| file.lifetime() == Lifetime::Kept)
                .cloned(),
            guard,
            committer: None,
            has_earlier_sync: file.has_earlier_sync(),
            queues: (0..count).map(|_| DurableRequests::default()).collect(),
        };
        let shared = Arc::new(SharedOverlay {
            state: Mutex::new(state),
            lifetime: file.lifetime(),
            wakeups: wakeups.to_vec(),
        });
        *in_use = Arc::downgrade(&shared);
        let queues = (0..count).map(|index| Self {
            shared: Arc::clone(&shared),
            index,
            held: Vec::new(),
        });
        Ok(queues.collect())
    }

    /// Returns another reference to the overlay, which belongs to no queue.
    pub(crate) fn without_queue(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
            index: usize::MAX,
            held: Vec::new(),
        }
    }

    /// Returns the event that another task signals at the end of its commit, and a snapshot when
    /// held writes may be submitted, if there are other tasks.
    pub(crate) fn wakeup(&self) -> Option<Arc<Event>> {
        self.shared.wakeups.get(self.index).cloned()
    }

    /// Returns a descriptor that becomes readable when the layer below is durable, or never will
    /// be. Each task needs its own descriptor, because an epoll instance accepts each only once.
    pub(crate) fn settlement(&self) -> io::Result<Option<OwnedFd>> {
        let state = self.shared.state();
        state.below.as_ref().map(Settling::duplicate).transpose()
    }

    /// Returns a descriptor that becomes readable when held writes may be submitted. If there are
    /// other tasks, [`Self::wakeup`] is signalled instead.
    pub(crate) fn copy_progress(&self) -> io::Result<Option<Event>> {
        if !self.shared.wakeups.is_empty() {
            return Ok(None);
        }
        let state = self.shared.state();
        state.guard.as_ref().map(CopyGuard::duplicate).transpose()
    }

    /// Returns the request if it can be submitted now. A write to uncopied sectors is held instead.
    pub(crate) fn admit(&mut self, request: Request) -> Option<Request> {
        let sectors = request.changed_sectors();
        let mut state = self.shared.state();
        if let Some(guard) = &state.guard
            && let Some(sectors) = sectors
        {
            match guard.order_write(sectors) {
                WriteOrder::AfterCopy => {
                    drop(state);
                    self.held.push(request);
                    return None;
                }
                WriteOrder::Now => {}
                WriteOrder::CopyEnded => state.guard = None,
            }
        }
        Some(request)
    }

    /// Takes the held writes, to submit them again.
    pub(crate) fn take_held(&mut self) -> Vec<Request> {
        mem::take(&mut self.held)
    }

    /// Determines the location of the next part of a request; see [`Request::locate`].
    pub(crate) fn locate(
        &self,
        request: &mut Request,
        memory: &GuestMemory,
        bytes_left: &mut ByteSize,
    ) -> Result<Located, QueueError> {
        request.locate(Some(&self.shared.state().overlay), memory, bytes_left)
    }

    /// Returns the location of the parts after the located one; see [`Request::parts_ahead`].
    pub(crate) fn parts_ahead(&self, request: &mut Request) -> Vec<(DiskFile, Range<u64>)> {
        request.parts_ahead(&self.shared.state().overlay)
    }

    /// Queues a request until all earlier writes are durable. Returns the request if it can be
    /// completed immediately, because the overlay is temporary.
    pub(crate) fn wait(&mut self, request: Request) -> Option<Request> {
        if self.shared.lifetime == Lifetime::Temporary {
            return Some(request);
        }
        if let Some(own) = self.shared.state().queues.get_mut(self.index) {
            own.waiting.push(request);
        }
        None
    }

    /// Records a completed read or write. Returns the request if it can be completed, or queues it
    /// if its data must be durable first.
    pub(crate) fn finish(&mut self, request: Request) -> Option<Request> {
        if let Some(sectors) = request.changed_sectors() {
            let mut state = self.shared.state();
            if request.is_discard() {
                state.record_discard(sectors);
            } else {
                state.overlay.insert(sectors);
            }
        }
        if request.is_durable_write() {
            return self.wait(request);
        }
        Some(request)
    }

    /// Records a failed request.
    pub(crate) fn note_failure(&mut self, request: &Request) {
        if let Some(sectors) = request.changed_sectors() {
            self.note_failed_write(sectors);
        }
    }

    /// Records that a failed request may have changed sectors.
    pub(crate) fn note_failed_write(&mut self, sectors: Range<u64>) {
        self.shared.state().overlay.note_failed_write(sectors);
    }

    /// Returns the next action.
    pub(crate) fn next(&mut self) -> Next {
        let mut state = self.shared.state();
        if state.begin_commit(self.index) {
            self.shared.wake_others(self.index);
        }
        if let Some((requests, status)) = state.pop_ended(self.index) {
            return Next::Answer(requests, status);
        }
        if state.committer != Some(self.index) {
            return Next::Nothing;
        }
        state.overlay.next_step().map_or(Next::Nothing, Next::Step)
    }

    /// Returns the next requests to complete, without a step of a commit.
    pub(crate) fn next_ended(&mut self) -> Next {
        let ended = self.shared.state().pop_ended(self.index);
        ended.map_or(Next::Nothing, |(requests, status)| {
            Next::Answer(requests, status)
        })
    }

    /// Records the end of the sync that an earlier session has left in flight. After a failure, no
    /// commit succeeds.
    pub(crate) fn end_earlier_sync(&mut self, is_done: bool) {
        let mut state = self.shared.state();
        state.has_earlier_sync = false;
        if !is_done {
            record_failed_sync(&mut state.overlay);
        }
        self.shared.wake_others(self.index);
    }

    /// Records the outcome of a step. After the last step, [`Self::next`] returns the requests that
    /// can be completed.
    pub(crate) fn end_step(&mut self, outcome: StepOutcome) {
        let mut state = self.shared.state();
        let status = match state.overlay.end_step(outcome) {
            None => return,
            Some(CommitOutcome::Durable) => Status::Done,
            Some(CommitOutcome::Failed) => Status::Failed,
        };
        state.end_commit(status);
        self.shared.wake_others(self.index);
    }

    /// Drops the requests of this queue, which are never completed. If its task executes a commit,
    /// another queue begins a new one. No step may be in progress.
    pub(crate) fn give_up(&mut self) {
        self.held.clear();
        let mut state = self.shared.state();
        if let Some(own) = state.queues.get_mut(self.index) {
            *own = DurableRequests::default();
        }
        if state.committer == Some(self.index) {
            state.abandon_commit();
            self.shared.wake_others(self.index);
        }
    }

    /// Returns whether [`Self::withdraw`] can end the use of the overlay by this queue.
    pub(crate) fn can_withdraw(&self) -> bool {
        self.held.is_empty()
    }

    /// Takes the requests of this queue that wait for a commit, or whose commit has just ended.
    /// They must be repeated. If the task of this queue executes a commit, the commit ends without
    /// a result, and its sync can still be in flight.
    pub(crate) fn withdraw(&mut self, has_sync_in_flight: bool) -> Vec<Request> {
        let mut state = self.shared.state();
        // The sync can also be one of an earlier session.
        state.has_earlier_sync |= has_sync_in_flight;
        if state.committer == Some(self.index) {
            state.abandon_commit();
            self.shared.wake_others(self.index);
        }
        let own = state.queues.get_mut(self.index);
        own.map_or_default(mem::take).into_requests()
    }

    /// Returns whether no request of this queue waits, and its task executes no commit.
    pub(crate) fn is_idle(&self) -> bool {
        let state = self.shared.state();
        let own = state.queues.get(self.index);
        self.held.is_empty()
            && state.committer != Some(self.index)
            && own.is_none_or(DurableRequests::is_empty)
    }

    /// Returns the overlay to its file, if this is the last reference. The queue must be idle.
    pub(crate) fn put_back(self, file: &OverlayFile) {
        // Another thread that accesses the state has a reference to it, but only with this lock.
        let _in_use = file.in_use();
        if let Some(shared) = Arc::into_inner(self.shared) {
            let state = shared.state.into_inner();
            let state = state.unwrap_or_else(PoisonError::into_inner);
            file.put_back(state.overlay, state.has_earlier_sync);
        }
    }
}
