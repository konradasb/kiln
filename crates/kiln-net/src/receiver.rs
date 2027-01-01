//! The receive queue: frames from the link to the guest.
//!
//! The driver adds descriptor chains long before frames arrive for them. The receiver therefore
//! prepares chains in advance, enough for the largest frame, and one system call reads a frame
//! directly into them. If the queue has too few chains, the tail of the frame goes to an overflow
//! buffer in Kiln, and the frame waits for more chains. No frame is truncated, and no frame is read
//! from the link while the receiver has no chain.
//!
//! While the egress filter expects a response from the name server, whole frames go to the overflow
//! buffer. The guest could otherwise modify a response before the filter has read it.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use kiln_event_loop::Progress;
use kiln_memory::IoBuffers;
use kiln_metadata::MetadataService;
use kiln_packet_filter::{PacketFilter, Reception};
use kiln_rate_limit::RateLimits;
use kiln_units::ByteSize;
use kiln_virtio::{ActiveQueue, AdaptivePolling, Chain, QueueError};

use crate::activity::NetworkCounters;
use crate::link::LinkAccess;
use crate::{HEADER_SIZE, size_on_network};

/// The number of frames in one pass, after which other tasks get their turn.
const FRAMES_AT_ONCE: usize = 64;

/// The number of completed chains that are published within a pass. The guest then handles them
/// while Kiln receives further frames. The value has the highest throughput of 16, 32, 64, 96 and
/// 128 (decision 0133).
const CHAINS_AT_ONCE: u16 = 96;

/// The size of the largest frame: a 64 KiB packet with a virtio header, an Ethernet header and a
/// VLAN tag.
const MAX_FRAME_SIZE: usize = 65_536 + 12 + 18;

/// The number of buffers from which on no more chains are prepared, even if the buffers are small.
/// `readv` accepts at most 1024 buffers, and the last chain can add as many as the queue has
/// descriptors.
const ENOUGH_BUFFERS: usize = 512;

/// The number of consecutive small frames after which another one is expected. The link then gets
/// only the first chain, because the kernel validates the buffers of all others for each frame. If
/// a large frame arrives instead, its tail is copied from the overflow buffer.
const MANY_SMALL_FRAMES: u32 = 16;

/// The offset of the number of chains (`num_buffers`) in the virtio header.
const CHAIN_COUNT_OFFSET: ByteSize = ByteSize::from_bytes(10);

/// Whether a frame can span several chains.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FrameLayout {
    /// A frame must fit into one chain.
    OneChain,
    /// A frame can span as many chains as it needs (`VIRTIO_NET_F_MRG_RXBUF`).
    ManyChains,
}

/// Writes frames into the chains of a queue.
#[derive(Debug)]
pub(crate) struct Receiver {
    /// The queue.
    active: ActiveQueue,
    /// Whether a frame can span several chains.
    layout: FrameLayout,
    /// The prepared chains, in queue order.
    chains: VecDeque<PreparedChain>,
    /// The buffers of all prepared chains.
    buffers: IoBuffers,
    /// An empty list, for frames that go to the overflow buffer entirely.
    no_buffers: IoBuffers,
    /// The total size of the buffers of all prepared chains.
    room: ByteSize,
    /// The tail of a frame that does not fit into the offered chains.
    overflow: Box<[u8]>,
    /// The number of consecutive frames that fitted into their first chain.
    small_frames: u32,
    /// The frame that waits for more chains, if there is one. Its tail is in `overflow`.
    waiting: Option<WaitingFrame>,
    /// The DHCP response that the guest receives next, if there is one.
    answer: Option<Vec<u8>>,
    /// The egress filter, if there is one.
    filter: Option<Arc<PacketFilter>>,
    /// The traffic counters.
    counters: Arc<NetworkCounters>,
}

/// A chain that was taken from the queue and has no complete frame yet.
#[derive(Debug)]
struct PreparedChain {
    /// The chain.
    chain: Chain,
    /// The number of buffers in the chain.
    buffer_count: usize,
    /// The total size of the buffers.
    size: ByteSize,
}

/// The number of successive failed reads after which a pass ends. A failed read discards its frame,
/// so the next one can succeed. If the link itself has failed, every read fails.
const MAX_FAILURES: usize = 16;

/// The prepared chains that the link can use for the next frame.
#[derive(Clone, Copy, Debug)]
struct Offer {
    /// The number of chains.
    chains: usize,
    /// The number of buffers in these chains.
    buffers: usize,
    /// The total size of these buffers.
    size: ByteSize,
}

/// A frame that waits for more chains. Its start is in guest memory, unless there was no chain for
/// it.
#[derive(Clone, Copy, Debug)]
struct WaitingFrame {
    /// The size of the whole frame.
    size: ByteSize,
    /// The number of chains that the start of the frame fills.
    full_chains: usize,
}

/// What a pass does after it has handled the waiting frame.
#[derive(Clone, Copy, Debug)]
enum NextStep {
    /// The waiting frame was delivered, and the next frame may already wait.
    ContinuePass,
    /// The receiver needs further chains from the driver.
    AwaitChains,
    /// No frame waits, so the link can supply one.
    ReceiveFrame,
}

impl Receiver {
    /// Returns a receiver for this queue.
    pub(crate) fn new(
        active: ActiveQueue,
        layout: FrameLayout,
        filter: Option<Arc<PacketFilter>>,
        counters: Arc<NetworkCounters>,
    ) -> Self {
        Self {
            buffers: IoBuffers::new(active.queue.memory().clone()),
            no_buffers: IoBuffers::new(active.queue.memory().clone()),
            active,
            layout,
            chains: VecDeque::new(),
            room: ByteSize::ZERO,
            overflow: vec![0; MAX_FRAME_SIZE].into_boxed_slice(),
            small_frames: 0,
            waiting: None,
            answer: None,
            filter,
            counters,
        }
    }

    /// Delivers a DHCP response before all other frames. A response that still waits is replaced,
    /// because the guest has repeated its request.
    pub(crate) fn deliver_next(&mut self, answer: Vec<u8>) {
        self.answer = Some(answer);
    }

    /// Returns whether a DHCP response waits for its delivery.
    pub(crate) fn has_answer(&self) -> bool {
        self.answer.is_some()
    }

    /// Receives a bounded number of frames, as far as the rate limits allow. The result is
    /// [`Progress::More`] if more frames may be ready. If the queue has too few chains, the driver
    /// sends a notification with the next one.
    ///
    /// The driver may respond to a received frame soon, so each pass with frames is recorded in
    /// `polling`.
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
        let now = Instant::now();
        let filter = self.filter.clone();
        // Held for the whole pass, because a lock for each frame costs throughput.
        let reception = filter.as_ref().map(|filter| filter.begin_reception());
        let expects = |reception: &Reception<'_>| reception.awaits_response(now);
        let mut awaits_response = reception.as_ref().is_some_and(expects);
        let mut failures: usize = 0;
        for turn in 0..FRAMES_AT_ONCE {
            self.prepare_chains()?;
            // Without a chain, the frame remains at its source, where it survives a pause. The
            // metadata service has no timer and would not repeat a lost frame.
            if self.waiting.is_none() && !self.chains.is_empty() {
                self.waiting = self.take_answer(metadata);
            }
            match self.deliver_waiting()? {
                NextStep::ContinuePass => continue,
                NextStep::AwaitChains => {
                    self.active.publish()?;
                    let has_more = self.active.queue.resume_notifications()?;
                    return Ok(Progress::with(has_more));
                }
                NextStep::ReceiveFrame => {}
            }
            // Further frames stay with the host. A tap device drops frames once its own queue is
            // full.
            if let Some(time) = limits.paused_until() {
                self.active.publish()?;
                return Ok(Progress::Paused(time));
            }
            let offer = (!awaits_response).then(|| self.offer(link));
            match self.receive(link, offer) {
                Ok(size) => {
                    failures = 0;
                    if turn == 0 {
                        polling.record_requests(now);
                    }
                    limits.spend(size_on_network(size));
                    if let Some(offer) = offer {
                        self.place(size, offer)?;
                    } else {
                        self.inspect(size, now);
                        awaits_response = reception.as_ref().is_some_and(expects);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => {
                    if error.kind() != io::ErrorKind::WouldBlock {
                        log::debug!("cannot receive a frame: {error}");
                        failures = failures.saturating_add(1);
                        // The link announces only new frames, and not those that it has already.
                        if failures < MAX_FAILURES {
                            continue;
                        }
                    }
                    self.active.publish()?;
                    return Ok(Progress::Waiting);
                }
            }
        }
        self.active.publish()?;
        Ok(Progress::More)
    }

    /// Delivers the waiting frame, if there is one and the prepared chains have room for it. The
    /// frame is dropped if the driver cannot supply enough room.
    fn deliver_waiting(&mut self) -> Result<NextStep, QueueError> {
        let lacks_room = self.waiting.is_some_and(|frame| self.room < frame.size);
        if lacks_room && self.has_enough_chains() {
            // Even the whole queue has too little room for this frame.
            self.waiting = None;
            self.counters.received.lost.increment();
        } else if lacks_room || self.chains.is_empty() {
            return Ok(NextStep::AwaitChains);
        }
        let Some(frame) = self.waiting.take() else {
            return Ok(NextStep::ReceiveFrame);
        };
        self.write_rest(frame)?;
        self.deliver(frame.size)?;
        Ok(NextStep::ContinuePass)
    }

    /// Reads a frame from the link into the offered chains, or entirely into the overflow buffer if
    /// no chains are offered. Returns the size of the frame.
    fn receive(&mut self, link: &mut LinkAccess<'_>, offer: Option<Offer>) -> io::Result<ByteSize> {
        match offer {
            Some(offer) => link.receive(&mut self.buffers, offer.buffers, &mut self.overflow),
            None => link.receive(&mut self.no_buffers, 0, &mut self.overflow),
        }
    }

    /// Passes a frame to the egress filter that is entirely in the overflow buffer, and has the
    /// frame wait for its chains. The frame is dropped if it is too large.
    fn inspect(&mut self, size: ByteSize, now: Instant) {
        // A frame that fills the whole buffer may be incomplete.
        if size >= ByteSize::from_usize(self.overflow.len()) {
            self.counters.received.lost.increment();
            return;
        }
        if let (Some(filter), Some(frame)) = (&self.filter, self.overflow.get(..size.as_usize())) {
            filter.note_response(frame, now);
        }
        self.waiting = Some(WaitingFrame {
            size,
            full_chains: 0,
        });
    }

    /// Takes the next frame of the DHCP server, the metadata service or the egress filter, and
    /// treats it like a received frame that waits for chains. Rate limits do not apply, because the
    /// frame does not use the host's network.
    fn take_answer(&mut self, service: Option<&Mutex<MetadataService>>) -> Option<WaitingFrame> {
        let denial = || self.filter.as_ref()?.take_denial();
        let service = service.map(|service| service.lock().unwrap_or_else(PoisonError::into_inner));
        let answer = self.answer.take();
        let frame = answer.or_else(|| service?.next_frame());
        let frame = frame.or_else(denial)?;
        let (header, rest) = self.overflow.split_at_mut_checked(HEADER_SIZE.as_usize())?;
        // The frame is complete, so it needs no offloads.
        header.fill(0);
        rest.get_mut(..frame.len())?.copy_from_slice(&frame);
        Some(WaitingFrame {
            size: HEADER_SIZE.checked_add(ByteSize::from_usize(frame.len()))?,
            full_chains: 0,
        })
    }

    /// Prepares chains until there are enough for any frame, or until the queue is empty.
    fn prepare_chains(&mut self) -> Result<(), QueueError> {
        while !self.has_enough_chains()
            && let Some(chain) = self.active.queue.pop()?
        {
            let writable = chain.writable();
            let size = writable.size();
            if size < HEADER_SIZE {
                return Err(QueueError::BuffersTooShort {
                    needed: HEADER_SIZE,
                    size,
                });
            }
            let mut buffer_count = 0_usize;
            for part in writable.parts() {
                self.buffers.push(part.address, part.size)?;
                buffer_count = buffer_count.saturating_add(1);
            }
            self.room = self.room.checked_add(size).unwrap_or(self.room);
            self.chains.push_back(PreparedChain {
                chain,
                buffer_count,
                size,
            });
        }
        Ok(())
    }

    /// Returns whether no more chains are to be prepared: the prepared ones have room for any
    /// frame, there are as many as the receiver can use, or a frame must fit into one chain.
    fn has_enough_chains(&self) -> bool {
        match self.layout {
            FrameLayout::OneChain => !self.chains.is_empty(),
            FrameLayout::ManyChains => {
                self.room >= ByteSize::from_usize(MAX_FRAME_SIZE)
                    || self.buffers.vectors().len() >= ENOUGH_BUFFERS
                    || self.chains.len() >= self.active.queue.size().into()
            }
        }
    }

    /// Returns the chains for the next frame: all of them, or only the first one if a small frame
    /// is expected.
    fn offer(&self, link: &LinkAccess<'_>) -> Offer {
        if self.small_frames >= MANY_SMALL_FRAMES
            && !link.is_stream()
            && let Some(first) = self.chains.front()
        {
            return Offer {
                chains: 1,
                buffers: first.buffer_count,
                size: first.size,
            };
        }
        Offer {
            chains: self.chains.len(),
            buffers: self.buffers.vectors().len(),
            size: self.room,
        }
    }

    /// Handles a frame of this size that was just read from the link into the offered chains:
    /// delivers it, has it wait for more chains, or drops it.
    fn place(&mut self, size: ByteSize, offer: Offer) -> Result<(), QueueError> {
        let first = self.chains.front();
        let is_small = first.is_some_and(|first| size <= first.size);
        self.small_frames = if is_small {
            self.small_frames.saturating_add(1)
        } else {
            0
        };
        if size <= offer.size {
            return self.deliver(size);
        }
        // The frame is dropped if more chains cannot help. The next frame then reuses the chains.
        let is_whole = offer
            .size
            .checked_add(ByteSize::from_usize(self.overflow.len()))
            .is_some_and(|room| size < room);
        if is_whole && (size <= self.room || !self.has_enough_chains()) {
            self.waiting = Some(WaitingFrame {
                size,
                full_chains: offer.chains,
            });
        } else {
            self.counters.received.lost.increment();
        }
        Ok(())
    }

    /// Copies the tail of a frame from the overflow buffer to the chains that were prepared later.
    fn write_rest(&self, frame: WaitingFrame) -> Result<(), QueueError> {
        let full = self.chains.iter().take(frame.full_chains);
        let mut rest = full.fold(frame.size, |left, prepared| {
            left.checked_sub(prepared.size).unwrap_or(ByteSize::ZERO)
        });
        let mut bytes = &*self.overflow;
        for prepared in self.chains.iter().skip(frame.full_chains) {
            let mut writable = prepared.chain.writable();
            let part = writable.take(rest.min(writable.size()))?;
            rest = rest.checked_sub(part.size()).unwrap_or(ByteSize::ZERO);
            for buffer in part.parts() {
                // The overflow buffer holds the whole tail, so the split always succeeds.
                let Some((front, others)) = bytes.split_at_checked(buffer.size.as_usize()) else {
                    return Ok(());
                };
                self.active
                    .queue
                    .memory()
                    .write_bytes(buffer.address, front)?;
                bytes = others;
            }
        }
        Ok(())
    }

    /// Returns the chains of a frame of this size to the driver.
    fn deliver(&mut self, size: ByteSize) -> Result<(), QueueError> {
        let mut left = size;
        let mut frame_chains = 0_u16;
        for prepared in &self.chains {
            if left == ByteSize::ZERO {
                break;
            }
            left = left.checked_sub(prepared.size).unwrap_or(ByteSize::ZERO);
            frame_chains = frame_chains.saturating_add(1);
        }
        if let Some(first) = self.chains.front() {
            let mut header = first.chain.writable();
            header.take(CHAIN_COUNT_OFFSET)?;
            header.write(self.active.queue.memory(), &frame_chains.to_le_bytes())?;
        }
        let mut left = size;
        let mut buffer_count = 0_usize;
        for prepared in self.chains.drain(..usize::from(frame_chains)) {
            let written = left.min(prepared.size);
            left = left.checked_sub(written).unwrap_or(ByteSize::ZERO);
            self.room = self
                .room
                .checked_sub(prepared.size)
                .unwrap_or(ByteSize::ZERO);
            buffer_count = buffer_count.saturating_add(prepared.buffer_count);
            // The conversion cannot fail, because no frame reaches 4 GiB.
            let written = u32::try_from(written.as_u64()).unwrap_or(u32::MAX);
            self.active.queue.complete(prepared.chain, written)?;
        }
        self.buffers.remove_front(buffer_count);
        if self.active.queue.unpublished_count() >= CHAINS_AT_ONCE {
            self.active.publish()?;
        }
        let frames = &self.counters.received.frames;
        frames.record(size_on_network(size));
        Ok(())
    }

    /// Returns the queue, after all chains without a frame were put back.
    pub(crate) fn into_queue(mut self) -> ActiveQueue {
        // A frame that waits for more chains is lost.
        if self.waiting.is_some() {
            self.counters.received.lost.increment();
        }
        self.put_chains_back();
        self.active
    }

    /// Returns the queue.
    pub(crate) fn active(&self) -> &ActiveQueue {
        &self.active
    }

    /// Brings the queue to rest, so that the kernel can serve it. Returns `None` if a frame waits
    /// for more chains.
    pub(crate) fn rest(&mut self) -> Option<&ActiveQueue> {
        if self.waiting.is_some() {
            return None;
        }
        self.put_chains_back();
        Some(&self.active)
    }

    /// Continues at the position that the kernel has reached.
    pub(crate) fn continue_at(&mut self, position: u16) {
        self.active.queue.continue_at(position);
    }

    /// Returns all prepared chains to the queue.
    fn put_chains_back(&mut self) {
        while let Some(prepared) = self.chains.pop_back() {
            self.active.queue.put_back(prepared.chain);
        }
        self.buffers.clear();
        self.room = ByteSize::ZERO;
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests;
