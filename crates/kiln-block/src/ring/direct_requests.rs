//! Requests to a disk that bypasses the page cache of the host.
//!
//! The kernel receives the buffers of the guest if they are aligned, which is the rule for Linux
//! guests. Other requests proceed in steps through a [`Bounce`]. The number of buffers for them is
//! limited, so a guest cannot occupy more memory with unaligned requests.
//!
//! A request waits if no buffer is free, or if another write uses one of its blocks. The end of the
//! other request starts it.

use std::collections::VecDeque;
use std::io::{self, ErrorKind};
use std::mem;

use kiln_direct_io::{Alignment, BlockClaim, BlockTransfer, Segment};
use kiln_memory::IoBuffers;
use kiln_units::ByteSize;
use kiln_virtio::QueueError;
use zerocopy::IntoBytes;

use super::bounce::{Bounce, BounceBuffer, CAPACITY};
use super::{Operation, OwnRequest, Ring, SlotEntry, Submission, entry, pass_to_kernel};
use crate::IoMethod;
use crate::block_order::QueueClaims;
use crate::disk_ring::DiskFile;

/// The maximum number of buffers of a queue. They need 1 MiB together.
const MAX_BUFFERS: usize = 16;

/// The state of the requests to a disk that bypasses the page cache.
pub(super) struct DirectRequests {
    /// The alignment that suits all files of the disk.
    alignment: Alignment,
    /// The order of writes to the same block, if a block is larger than a sector.
    claims: Option<QueueClaims>,
    /// The requests that wait for a buffer or for another write.
    waiting: VecDeque<SlotEntry>,
    /// The requests that have failed without a system call.
    failed: VecDeque<(usize, io::Error)>,
    /// The free buffers.
    buffers: Vec<BounceBuffer>,
    /// The number of buffers that do not exist yet.
    missing_buffers: usize,
}

/// The way in which a request can start.
enum Start {
    /// The kernel receives the buffers of the guest.
    Unchanged(Option<BlockClaim>),
    /// The data passes through an aligned buffer.
    Bounced(Bounce, Option<BlockClaim>),
    /// The request has to wait.
    Later,
    /// The data of the guest is lost.
    Failed(io::Error),
}

impl DirectRequests {
    /// Returns the state without requests.
    pub(super) fn new(alignment: Alignment, claims: Option<QueueClaims>) -> Self {
        Self {
            alignment,
            claims,
            waiting: VecDeque::new(),
            failed: VecDeque::new(),
            buffers: Vec::new(),
            missing_buffers: MAX_BUFFERS,
        }
    }

    /// Returns whether a request has failed that [`Self::take_failed`] has not returned yet.
    pub(super) fn has_failed(&self) -> bool {
        !self.failed.is_empty()
    }

    /// Returns the slot and the error of a request that has failed without a system call.
    pub(super) fn take_failed(&mut self) -> Option<(usize, io::Error)> {
        self.failed.pop_front()
    }

    /// Takes back what a completed request has used.
    pub(super) fn recycle(&mut self, bounce: Option<Bounce>, claim: Option<BlockClaim>) {
        self.buffers.extend(bounce.map(Bounce::into_buffer));
        if let (Some(claims), Some(claim)) = (&self.claims, claim) {
            claims.release(claim);
        }
    }

    /// Prepares an operation. `guest` contains its buffers.
    fn prepare(&mut self, operation: &Operation<'_>, guest: &IoBuffers) -> Start {
        let (file, position, size, is_durable) = match *operation {
            Operation::Flush { .. } => return Start::Unchanged(None),
            Operation::Clear { position, size, .. } => {
                let claim = self.claim(position, size);
                return claim.map_or(Start::Later, Start::Unchanged);
            }
            // A page of the map consists of whole blocks that contain no data of the guest.
            Operation::WritePage {
                file,
                position,
                page,
            } => {
                let bytes = page.as_bytes();
                let transfer =
                    BlockTransfer::of_write(position, bytes.len(), self.alignment, CAPACITY);
                return self.write_through_buffer(transfer, file, false, None, |place| {
                    place.copy_from_slice(bytes);
                    Ok(())
                });
            }
            Operation::Read {
                file,
                position,
                buffers,
            } => (file, position, buffers.size(), None),
            Operation::Write {
                file,
                position,
                buffers,
                is_durable,
            } => (file, position, buffers.size(), Some(is_durable)),
        };
        let segments = guest.vectors().iter().map(|vector| Segment {
            address: vector.iov_base.addr(),
            size: vector.iov_len,
        });
        let is_aligned = self.alignment.accepts(position, segments);
        let Some(is_durable) = is_durable else {
            if is_aligned {
                return Start::Unchanged(None);
            }
            let size = size.as_usize();
            let transfer = BlockTransfer::of_read(position, size, self.alignment, CAPACITY);
            let buffer = self.take_buffer();
            return buffer.map_or(Start::Later, |buffer| {
                Start::Bounced(Bounce::of_read(buffer, transfer, file), None)
            });
        };
        if is_aligned {
            let claim = self.claim(position, size);
            return claim.map_or(Start::Later, Start::Unchanged);
        }
        if self.buffers.is_empty() && self.missing_buffers == 0 {
            return Start::Later;
        }
        let transfer = BlockTransfer::of_write(position, size.as_usize(), self.alignment, CAPACITY);
        let blocks = ByteSize::from_usize(transfer.size());
        let Some(claim) = self.claim(transfer.position(), blocks) else {
            return Start::Later;
        };
        self.write_through_buffer(transfer, file, is_durable, claim, |place| {
            guest.read_front(place).map_err(io::Error::other)
        })
    }

    /// Prepares a write through a buffer, which `copy` fills with the bytes of the request.
    fn write_through_buffer(
        &mut self,
        transfer: BlockTransfer,
        file: DiskFile,
        is_durable: bool,
        claim: Option<BlockClaim>,
        copy: impl FnOnce(&mut [u8]) -> io::Result<()>,
    ) -> Start {
        let Some(buffer) = self.take_buffer() else {
            self.recycle(None, claim);
            return Start::Later;
        };
        match Bounce::of_write(buffer, transfer, file, is_durable, copy) {
            Ok(bounce) => Start::Bounced(bounce, claim),
            Err((buffer, error)) => {
                self.buffers.push(buffer);
                self.recycle(None, claim);
                Start::Failed(error)
            }
        }
    }

    /// Returns a free buffer. Buffers are created when they are first needed.
    fn take_buffer(&mut self) -> Option<BounceBuffer> {
        if let Some(buffer) = self.buffers.pop() {
            return Some(buffer);
        }
        self.missing_buffers = self.missing_buffers.checked_sub(1)?;
        Some(BounceBuffer::new())
    }

    /// Claims the blocks in this range, if claims are necessary. Returns `None` if another write
    /// uses one of them.
    #[expect(
        clippy::option_option,
        reason = "the two levels have different meanings"
    )]
    fn claim(&self, position: u64, size: ByteSize) -> Option<Option<BlockClaim>> {
        let Some(claims) = &self.claims else {
            return Some(None);
        };
        let end = position.saturating_add(size.as_u64());
        claims.claim(position..end).map(Some)
    }
}

impl<Request: Submission> Ring<Request> {
    /// Adds a request to a disk that bypasses the page cache: see [`Ring::push`].
    pub(super) fn push_direct(
        &mut self,
        request: Request,
    ) -> Result<Result<(), Request>, QueueError> {
        let Some((index, slot)) = self.requests.next_free() else {
            return Ok(Err(request));
        };
        let operation = request.operation()?;
        // This also validates the buffers.
        let entry = entry(&operation, &mut slot.buffers)?;
        let entry = entry.user_data(u64::try_from(index).unwrap_or(u64::MAX));
        // The disk would receive zeros in place of the lost data.
        if matches!(operation, Operation::Write { .. })
            && let Err(error) = slot.buffers.wait_for_content()
        {
            log::debug!("a write to a disk was not submitted: {error}");
            return Ok(Err(request));
        }
        slot.is_read = matches!(operation, Operation::Read { .. });
        slot.request = Some(request);
        self.requests.free.pop();
        if let Err(entry) = self.start(SlotEntry { index, entry })
            && let Some(direct) = &mut self.direct
        {
            direct.waiting.push_back(entry);
        }
        Ok(Ok(()))
    }

    /// Starts the waiting requests that no longer have to wait.
    pub(super) fn start_waiting(&mut self) {
        let Some(direct) = &mut self.direct else {
            return;
        };
        if direct.waiting.is_empty() {
            return;
        }
        let mut waiting = mem::take(&mut direct.waiting);
        waiting = waiting
            .into_iter()
            .filter_map(|entry| self.start(entry).err())
            .collect();
        if let Some(direct) = &mut self.direct {
            direct.waiting = waiting;
        }
    }

    /// Starts a request, or returns its entry if it has to wait.
    fn start(&mut self, unchanged: SlotEntry) -> Result<(), SlotEntry> {
        let index = unchanged.index;
        let (Some(direct), Some(slot)) = (&mut self.direct, self.requests.slots.get_mut(index))
        else {
            return Ok(());
        };
        let operation = slot.request.as_ref().map(Submission::operation);
        // The operation was valid when the request was added.
        let Some(Ok(operation)) = operation else {
            direct
                .failed
                .push_back((index, ErrorKind::InvalidData.into()));
            return Ok(());
        };
        let entry = match direct.prepare(&operation, &slot.buffers) {
            Start::Unchanged(claim) => {
                slot.claim = claim;
                unchanged
            }
            Start::Bounced(bounce, claim) => {
                slot.claim = claim;
                slot.bounce.insert(bounce).slot_entry(index)
            }
            Start::Later => return Err(unchanged),
            Start::Failed(error) => {
                direct.failed.push_back((index, error));
                return Ok(());
            }
        };
        if self.storage.method == IoMethod::Synchronous {
            self.own.push_back(OwnRequest::Always(index));
        } else if !pass_to_kernel(self.queues.as_mut(), &entry) {
            // The queue has an entry for each slot. The caller would repeat the request.
            direct
                .failed
                .push_back((index, ErrorKind::WouldBlock.into()));
        }
        Ok(())
    }
}

impl Bounce {
    /// Returns the entry for the next system call of the request in this slot.
    pub(super) fn slot_entry(&mut self, index: usize) -> SlotEntry {
        // An index always fits.
        let user_data = u64::try_from(index).unwrap_or(u64::MAX);
        SlotEntry {
            index,
            entry: self.entry().user_data(user_data),
        }
    }
}
