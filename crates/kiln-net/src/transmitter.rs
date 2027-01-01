//! The transmit queue: frames from the guest to the link.

use std::cell::Cell;
use std::ops::RangeFrom;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use kiln_dhcp::{Lease, MAX_FRAME_SIZE};
use kiln_event_loop::Progress;
use kiln_memory::{GuestMemory, IoBuffers};
use kiln_metadata::MetadataService;
use kiln_packet_filter::{HEAD_SIZE, PacketFilter, QUESTION_SIZE, Rules, Verdict};
use kiln_rate_limit::RateLimits;
use kiln_units::ByteSize;
use kiln_virtio::{ActiveQueue, AdaptivePolling, Buffers, QueueError};

use crate::activity::NetworkCounters;
use crate::link::LinkAccess;
use crate::offered_lease::OfferedLease;
use crate::size_on_network;
use live_rules::LiveRules;
use offload_request::HEADER_SIZE;

mod live_rules;
mod offload_request;

/// The number of frames in one pass, after which other tasks get their turn.
const FRAMES_AT_ONCE: usize = 64;

/// The range of a frame without its virtio header.
const WITHOUT_HEADER: RangeFrom<usize> = 12..;

/// The size of the virtio header and the receiver's MAC address.
const RECEIVER_END: usize = 18;

/// The size limit of a frame for the metadata service, with the virtio header. The guest can send
/// unsegmented TCP packets, but the receive window of the service keeps them below this limit.
const MAX_QUESTION_SIZE: usize = 9 << 10;

/// Sends the frames of a queue.
#[derive(Debug)]
pub(crate) struct Transmitter {
    /// The queue.
    active: ActiveQueue,
    /// The buffers of the current frame. The list is reused, which saves an allocation for each
    /// frame.
    buffers: IoBuffers,
    /// The copied start of the current frame.
    start: CopiedStart,
    /// The egress filter, if there is one.
    filter: Option<Arc<PacketFilter>>,
    /// The configuration that the guest can request by DHCP.
    lease: Option<OfferedLease>,
    /// The response to the last DHCP request, for the receiver of this queue pair.
    answer: Option<Vec<u8>>,
    /// The traffic counters.
    counters: Arc<NetworkCounters>,
}

impl Transmitter {
    /// Returns a transmitter for this queue.
    pub(crate) fn new(
        active: ActiveQueue,
        filter: Option<Arc<PacketFilter>>,
        lease: Option<OfferedLease>,
        counters: Arc<NetworkCounters>,
    ) -> Self {
        let buffers = IoBuffers::new(active.queue.memory().clone());
        Self {
            active,
            buffers,
            start: CopiedStart::default(),
            filter,
            lease,
            answer: None,
            counters,
        }
    }

    /// Sends a bounded number of frames, as far as the rate limits allow. Further frames stay in
    /// the queue, so the guest slows down.
    ///
    /// A frame is dropped if its virtio header is invalid, if the link does not accept it, or if
    /// the filter rejects it.
    ///
    /// If the queue is empty, `polling` decides whether to look at it again at once. The driver
    /// sends no notifications meanwhile.
    ///
    /// # Errors
    ///
    /// Fails if the driver violates the protocol.
    pub(crate) fn serve(
        &mut self,
        link: &mut LinkAccess<'_>,
        limits: &RateLimits,
        metadata: Option<&Mutex<MetadataService>>,
        polling: &mut AdaptivePolling,
    ) -> Result<Progress, QueueError> {
        // The unsent part of the previous frame goes first.
        let can_send = Cell::new(link.can_send());
        let mut pause = None;
        let counters = &self.counters.sent;
        let now = Instant::now();
        let rules = self.filter.as_deref().map(LiveRules::of);
        let is_filtered = rules.as_ref().is_some_and(|rules| rules.get().is_some());
        let mut pass = Pass {
            buffers: &mut self.buffers,
            start: &mut self.start,
            lease: self.lease.and_then(|lease| lease.current(is_filtered)),
            rules,
            answer: &mut self.answer,
            metadata,
            link,
            now,
        };
        let may_go_on = || {
            pause = limits.paused_until();
            pause.is_none() && can_send.get()
        };
        let mut is_served = false;
        let has_more = self
            .active
            .serve_while(FRAMES_AT_ONCE, may_go_on, |memory, chain| {
                is_served = true;
                let frame = chain.readable();
                let size = size_on_network(frame.size());
                if size == ByteSize::ZERO {
                    // The chain has no frame, and the driver gets it back.
                    return Ok(0);
                }
                limits.spend(size);
                match pass.handle(frame, size, memory)? {
                    Outcome::Accepted => counters.frames.record(size),
                    Outcome::Lost => counters.lost.increment(),
                    Outcome::Refused => counters.refused.increment(),
                }
                can_send.set(pass.link.can_send());
                Ok(0)
            })?;
        if !can_send.get() && pause.is_none() {
            // The link wakes the task up when it accepts frames again.
            return Ok(Progress::Waiting);
        }
        if is_served {
            polling.record_requests(now);
        }
        if let Some(end) = pause {
            return Ok(Progress::Paused(end));
        }
        let has_more =
            has_more || polling.continues(now) || self.active.queue.resume_notifications()?;
        Ok(Progress::with(has_more))
    }

    /// Takes the DHCP response that the last pass has produced.
    pub(crate) fn take_answer(&mut self) -> Option<Vec<u8>> {
        self.answer.take()
    }

    /// Returns the queue, which is at rest between two passes.
    pub(crate) fn active(&self) -> &ActiveQueue {
        &self.active
    }

    /// Continues at the position that the kernel has reached.
    pub(crate) fn continue_at(&mut self, position: u16) {
        self.active.queue.continue_at(position);
    }

    /// Returns the queue.
    pub(crate) fn into_queue(self) -> ActiveQueue {
        self.active
    }
}

/// The state of the transmitter that one pass uses for each of its frames.
struct Pass<'pass, 'link> {
    /// The buffers of the current frame.
    buffers: &'pass mut IoBuffers,
    /// The copied start of the current frame.
    start: &'pass mut CopiedStart,
    /// The rules of the egress filter, if there is one.
    rules: Option<LiveRules<'pass>>,
    /// The configuration that the guest can request by DHCP during this pass.
    lease: Option<Lease>,
    /// The response to the last DHCP request.
    answer: &'pass mut Option<Vec<u8>>,
    /// The metadata service, if there is one.
    metadata: Option<&'pass Mutex<MetadataService>>,
    /// The link.
    link: &'pass mut LinkAccess<'link>,
    /// The start of the pass.
    now: Instant,
}

/// The outcome of a frame of the guest.
enum Outcome {
    /// The link, the DHCP server or the metadata service has received the frame.
    Accepted,
    /// The frame was dropped, because it is invalid or the receiver does not accept it.
    Lost,
    /// The egress filter rejected the frame.
    Refused,
}

impl Pass<'_, '_> {
    /// Passes a frame to its receiver: the DHCP server, the metadata service, or the link if the
    /// filter permits it. `size` is the size of the frame without its virtio header.
    fn handle(
        &mut self,
        mut frame: Buffers<'_>,
        size: ByteSize,
        memory: &GuestMemory,
    ) -> Result<Outcome, QueueError> {
        if let Some(lease) = &self.lease
            && let Some(response) = dhcp_response(lease, frame, memory)?
        {
            *self.answer = Some(response);
            return Ok(Outcome::Accepted);
        }
        if let Some(rules) = &mut self.rules {
            rules.update();
        }
        let rules = self.rules.as_ref().and_then(LiveRules::get);
        // The guest can change its memory after the inspection. The inspected bytes are therefore
        // copied, and the copy is sent.
        let is_inspected = rules.is_some() || self.metadata.is_some() || self.link.is_stream();
        let inspected = if is_inspected { HEAD_SIZE } else { HEADER_SIZE };
        self.start.clear();
        self.start.extend_to(inspected, &mut frame, memory)?;
        let header = self.start.bytes().first_chunk();
        if !header.is_some_and(|header| offload_request::is_valid(header, size.as_usize())) {
            log::debug!("a frame of the guest has an invalid virtio header");
            return Ok(Outcome::Lost);
        }
        let without_header = self.start.bytes().get(WITHOUT_HEADER);
        if let Some(service) = self.metadata
            && without_header.is_some_and(MetadataService::is_for)
        {
            return ask(service, self.start.bytes(), frame, memory);
        }
        if let Some(rules) = rules
            && !is_permitted(rules, self.start, &mut frame, memory, self.now)?
        {
            return Ok(Outcome::Refused);
        }
        self.send(frame)
    }

    /// Sends a frame to the link. `rest` is the part after the copied start.
    fn send(&mut self, rest: Buffers<'_>) -> Result<Outcome, QueueError> {
        self.buffers.clear();
        for part in rest.parts() {
            self.buffers.push(part.address, part.size)?;
        }
        let sent = self.link.send(self.start.bytes_mut(), self.buffers);
        self.buffers.clear();
        match sent {
            Ok(()) => Ok(Outcome::Accepted),
            Err(error) => {
                log::debug!("a frame of the guest is lost: {error}");
                Ok(Outcome::Lost)
            }
        }
    }
}

/// The copied start of a frame, if the frame is inspected. The array is reused, because clearing it
/// for each frame takes time.
#[derive(Debug)]
struct CopiedStart {
    /// The bytes, of which only the first `size` belong to the current frame.
    bytes: [u8; QUESTION_SIZE],
    /// The number of copied bytes.
    size: usize,
}

impl Default for CopiedStart {
    fn default() -> Self {
        Self {
            bytes: [0; QUESTION_SIZE],
            size: 0,
        }
    }
}

impl CopiedStart {
    /// Returns the copied bytes.
    fn bytes(&self) -> &[u8] {
        self.bytes.get(..self.size).unwrap_or_default()
    }

    /// Returns the copied bytes for a change.
    fn bytes_mut(&mut self) -> &mut [u8] {
        self.bytes.get_mut(..self.size).unwrap_or_default()
    }

    /// Prepares for the next frame.
    fn clear(&mut self) {
        self.size = 0;
    }

    /// Moves bytes from `rest` to the copy until it has `size` bytes, or until `rest` is empty.
    fn extend_to(
        &mut self,
        size: usize,
        rest: &mut Buffers<'_>,
        memory: &GuestMemory,
    ) -> Result<(), QueueError> {
        let end = self.size.saturating_add(rest.size().as_usize()).min(size);
        if let Some(part) = self.bytes.get_mut(self.size..end) {
            rest.read_bytes(memory, part)?;
            self.size = end;
        }
        Ok(())
    }
}

/// Returns the response to a frame if it contains a DHCP request. For almost all frames, only the
/// MAC address of the receiver is read. The guest can change its memory after that, but any frame
/// is allowed here, and the response is computed from a copy.
fn dhcp_response(
    lease: &Lease,
    mut frame: Buffers<'_>,
    memory: &GuestMemory,
) -> Result<Option<Vec<u8>>, QueueError> {
    let size = frame.size().as_usize();
    let mut start = [0; RECEIVER_END];
    if size < start.len() || size > MAX_FRAME_SIZE.saturating_add(WITHOUT_HEADER.start) {
        return Ok(None);
    }
    let mut whole = frame;
    frame.read_bytes(memory, &mut start)?;
    if !start.get(WITHOUT_HEADER).is_some_and(Lease::is_candidate) {
        return Ok(None);
    }
    let mut copy = vec![0; size];
    whole.read_bytes(memory, &mut copy)?;
    let frame = copy.get(WITHOUT_HEADER);
    Ok(frame.and_then(|frame| lease.response_to(frame)))
}

/// Returns whether the filter permits a frame. `start` is the copied start of the frame, and `rest`
/// is still in guest memory. A question to the name server is copied entirely.
fn is_permitted(
    rules: &Rules<'_>,
    start: &mut CopiedStart,
    rest: &mut Buffers<'_>,
    memory: &GuestMemory,
    now: Instant,
) -> Result<bool, QueueError> {
    Ok(match rules.check(start.bytes(), now) {
        Verdict::Permitted => true,
        Verdict::Refused => false,
        Verdict::Question => {
            start.extend_to(QUESTION_SIZE, rest, memory)?;
            rules.permit_question(start.bytes(), now)
        }
    })
}

/// Passes a frame to the metadata service, unless the frame exceeds the size limit. `start` is the
/// copied start of the frame, and `rest` is still in guest memory.
fn ask(
    service: &Mutex<MetadataService>,
    start: &[u8],
    mut rest: Buffers<'_>,
    memory: &GuestMemory,
) -> Result<Outcome, QueueError> {
    let size = start.len().saturating_add(rest.size().as_usize());
    // The frame exceeds the receive window that the service has announced.
    if size > MAX_QUESTION_SIZE {
        return Ok(Outcome::Lost);
    }
    let mut frame = start.to_vec();
    frame.resize(size, 0);
    let (_, end) = frame.split_at_mut(start.len());
    // The memory can be missing after a restore. A change of the metadata must not wait for it, so
    // the lock is taken only afterwards.
    rest.read_bytes(memory, end)?;
    let mut service = service.lock().unwrap_or_else(PoisonError::into_inner);
    service.receive(
        frame.get(WITHOUT_HEADER).unwrap_or_default(),
        Instant::now(),
    );
    Ok(Outcome::Accepted)
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests;
