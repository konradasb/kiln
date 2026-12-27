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
use crate::size_on_network;
use offload_request::HEADER_SIZE;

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
    lease: Option<Lease>,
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
        lease: Option<Lease>,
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
    /// A frame is dropped if its virtio header is invalid, if the link does not accept it, or if the
    /// filter rejects it.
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
        let buffers = &mut self.buffers;
        let counters = &self.counters.sent;
        // The rules stay the same for the whole pass.
        let rules = self.filter.as_ref().and_then(|filter| filter.rules());
        let now = Instant::now();
        let start = &mut self.start;
        let (lease, answer) = (self.lease, &mut self.answer);
        let may_go_on = || {
            pause = limits.paused_until();
            pause.is_none() && can_send.get()
        };
        let mut is_served = false;
        let has_more = self
            .active
            .serve_while(FRAMES_AT_ONCE, may_go_on, |memory, chain| {
                is_served = true;
                buffers.clear();
                let mut readable = chain.readable();
                let size = size_on_network(readable.size());
                if size == ByteSize::ZERO {
                    // The chain has no frame, and the driver gets it back.
                    return Ok(0);
                }
                limits.spend(size);
                if let Some(lease) = lease
                    && let Some(response) = dhcp_response(&lease, readable, memory)?
                {
                    counters.frames.record(size);
                    *answer = Some(response);
                    return Ok(0);
                }
                // The guest can change its memory after the inspection. The inspected bytes are
                // therefore copied, and the copy is sent.
                let is_inspected = rules.is_some() || metadata.is_some() || link.is_stream();
                let inspected = if is_inspected { HEAD_SIZE } else { HEADER_SIZE };
                start.clear();
                start.extend_to(inspected, &mut readable, memory)?;
                let header = start.bytes().first_chunk();
                if !header.is_some_and(|header| offload_request::is_valid(header, size.as_usize()))
                {
                    log::debug!("a frame of the guest has an invalid virtio header");
                    counters.lost.increment();
                    return Ok(0);
                }
                if let Some(service) = metadata
                    && start
                        .bytes()
                        .get(WITHOUT_HEADER)
                        .is_some_and(MetadataService::is_for)
                {
                    let service = service.lock();
                    let mut service = service.unwrap_or_else(PoisonError::into_inner);
                    match ask(&mut service, start.bytes(), readable, memory)? {
                        Delivery::Received => counters.frames.record(size),
                        Delivery::TooLarge => counters.lost.increment(),
                    }
                    return Ok(0);
                }
                if let Some(rules) = &rules
                    && !is_permitted(rules, start, &mut readable, memory, now)?
                {
                    counters.refused.increment();
                    return Ok(0);
                }
                for part in readable.parts() {
                    buffers.push(part.address, part.size)?;
                }
                match link.send(start.bytes_mut(), buffers) {
                    Ok(()) => counters.frames.record(size),
                    Err(error) => {
                        log::debug!("a frame of the guest is lost: {error}");
                        counters.lost.increment();
                    }
                }
                can_send.set(link.can_send());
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

/// Returns the response to a frame if it contains a DHCP request. For almost all frames, only the MAC
/// address of the receiver is read. The guest can change its memory after that, but any frame is
/// allowed here, and the response is computed from a copy.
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

/// The outcome of a frame for the metadata service.
enum Delivery {
    /// The service has received the frame.
    Received,
    /// The frame exceeds the size limit and was dropped.
    TooLarge,
}

/// Passes a frame to the metadata service. `start` is the copied start of the frame, and `rest` is
/// still in guest memory.
fn ask(
    service: &mut MetadataService,
    start: &[u8],
    mut rest: Buffers<'_>,
    memory: &GuestMemory,
) -> Result<Delivery, QueueError> {
    let size = start.len().saturating_add(rest.size().as_usize());
    // The frame exceeds the receive window that the service has announced.
    if size > MAX_QUESTION_SIZE {
        return Ok(Delivery::TooLarge);
    }
    let mut frame = start.to_vec();
    frame.resize(size, 0);
    let (_, end) = frame.split_at_mut(start.len());
    rest.read_bytes(memory, end)?;
    service.receive(
        frame.get(WITHOUT_HEADER).unwrap_or_default(),
        Instant::now(),
    );
    Ok(Delivery::Received)
}

#[cfg(test)]
mod tests;
