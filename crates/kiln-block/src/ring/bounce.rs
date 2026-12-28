//! A transfer through an aligned buffer, for a request that direct I/O cannot execute itself.
//!
//! A write of a part of a block needs two system calls: the first reads the block, and the second
//! writes it with the changed part. The bytes of the guest are copied before the first call, so an
//! access to guest memory never fails in between.

use std::io::{self, ErrorKind, IoSlice, IoSliceMut};
use std::os::fd::BorrowedFd;
use std::ptr;

use io_uring::{opcode, squeue};
use kiln_direct_io::{AlignedBuffer, BlockTransfer};
use kiln_memory::IoBuffers;
use rustix::io::{ReadWriteFlags, preadv, pwritev2};

use crate::disk_ring::DiskFile;

/// The number of pages of a buffer.
const PAGE_COUNT: usize = 16;

/// The size of a buffer, which limits the size of a step.
pub(super) const CAPACITY: usize = PAGE_COUNT * 4096;

/// A buffer of [`CAPACITY`] bytes, and its description for the kernel. The description is on the
/// heap, because its address must not change during a request.
pub(super) struct BounceBuffer {
    /// The blocks of a transfer. For a part of a block, the bytes of the guest follow.
    blocks: AlignedBuffer,
    /// The part of `blocks` for the next system call.
    vector: Box<libc::iovec>,
}

// SAFETY: only the pointer in `vector` prevents the automatic implementation. It is an address in
// `blocks`, which moves to another thread together with it.
unsafe impl Send for BounceBuffer {}

impl BounceBuffer {
    /// Returns a buffer.
    pub(super) fn new() -> Self {
        Self {
            blocks: AlignedBuffer::new(PAGE_COUNT),
            vector: Box::new(libc::iovec {
                iov_base: ptr::null_mut(),
                iov_len: 0,
            }),
        }
    }
}

/// The next system call of a transfer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stage {
    /// Reads the blocks for the guest.
    Read,
    /// Reads the block of which the guest changes a part.
    ReadOld,
    /// Writes the blocks.
    Write,
}

/// A transfer through an aligned buffer.
pub(super) struct Bounce {
    /// The buffer.
    buffer: BounceBuffer,
    /// The blocks and the bytes of the request in them.
    transfer: BlockTransfer,
    /// The file.
    file: DiskFile,
    /// Whether a write must be durable at completion.
    is_durable: bool,
    /// The next system call, or the one in progress.
    stage: Stage,
}

impl Bounce {
    /// Returns a read. The buffer receives the blocks.
    pub(super) fn of_read(buffer: BounceBuffer, transfer: BlockTransfer, file: DiskFile) -> Self {
        Self {
            buffer,
            transfer,
            file,
            is_durable: false,
            stage: Stage::Read,
        }
    }

    /// Returns a write. `copy` fills a buffer with the first bytes of the request.
    ///
    /// # Errors
    ///
    /// Fails if `copy` fails, and returns the buffer.
    pub(super) fn of_write<E>(
        mut buffer: BounceBuffer,
        transfer: BlockTransfer,
        file: DiskFile,
        is_durable: bool,
        copy: impl FnOnce(&mut [u8]) -> Result<(), E>,
    ) -> Result<Self, (BounceBuffer, E)> {
        let (start, stage) = if transfer.needs_old_content() {
            (transfer.size(), Stage::ReadOld)
        } else {
            (0, Stage::Write)
        };
        // A block and its changed part are much smaller than the buffer.
        let end = start.saturating_add(transfer.wanted());
        let copied = buffer.blocks.as_mut_bytes().get_mut(start..end);
        if let Err(error) = copy(copied.unwrap_or_default()) {
            return Err((buffer, error));
        }
        Ok(Self {
            buffer,
            transfer,
            file,
            is_durable,
            stage,
        })
    }

    /// Returns the buffer after the end of the transfer.
    pub(super) fn into_buffer(self) -> BounceBuffer {
        self.buffer
    }

    /// Returns the entry for the next system call. It contains the address of the vector, which
    /// refers to the blocks.
    pub(super) fn entry(&mut self) -> squeue::Entry {
        let file = self.file.registered();
        let position = self.transfer.position();
        let flags = self.flags();
        let blocks = self.blocks();
        let vector = libc::iovec {
            iov_base: blocks.as_mut_ptr().cast(),
            iov_len: blocks.len(),
        };
        *self.buffer.vector = vector;
        let vector = &raw const *self.buffer.vector;
        match self.stage {
            Stage::Read | Stage::ReadOld => {
                opcode::Readv::new(file, vector, 1).offset(position).build()
            }
            Stage::Write => {
                let write = opcode::Writev::new(file, vector, 1).offset(position);
                write.rw_flags(flags.bits().cast_signed()).build()
            }
        }
    }

    /// Executes the transfer with synchronous system calls. Returns the number of bytes of the
    /// request that are complete. `guest` contains the buffers of a read.
    ///
    /// # Errors
    ///
    /// Fails like the system calls.
    pub(super) fn execute(&mut self, file: BorrowedFd<'_>, guest: &IoBuffers) -> io::Result<u32> {
        loop {
            let position = self.transfer.position();
            let flags = self.flags();
            let stage = self.stage;
            let blocks = self.blocks();
            let count = match stage {
                Stage::Read | Stage::ReadOld => {
                    preadv(file, &mut [IoSliceMut::new(blocks)], position)
                }
                Stage::Write => pwritev2(file, &[IoSlice::new(blocks)], position, flags),
            };
            // The buffer is much smaller than 4 GiB.
            let count = count.map(|count| u32::try_from(count).unwrap_or(0));
            if let Some(result) = self.end_stage(count.map_err(io::Error::from), guest) {
                return result;
            }
        }
    }

    /// Records the result of a system call. Returns the number of bytes of the request that are
    /// complete, or nothing if another system call is necessary. `guest` contains the buffers of a
    /// read.
    pub(super) fn end_stage(
        &mut self,
        result: io::Result<u32>,
        guest: &IoBuffers,
    ) -> Option<io::Result<u32>> {
        let count = match result {
            Ok(count) => usize::try_from(count).unwrap_or(0),
            Err(error) => return Some(Err(error)),
        };
        let result = match self.stage {
            Stage::Read => self.copy_to_guest(count, guest),
            Stage::ReadOld => {
                self.change_block(count);
                self.stage = Stage::Write;
                return None;
            }
            // The rest of a block that was written partially is not known to be on the disk.
            Stage::Write if count < self.transfer.size() && self.transfer.needs_old_content() => {
                Err(ErrorKind::WriteZero.into())
            }
            Stage::Write => Ok(self.transfer.completed(count)),
        };
        // The buffer is much smaller than 4 GiB.
        Some(result.map(|count| u32::try_from(count).unwrap_or(0)))
    }

    /// Copies the bytes of the request among the first `count` bytes to the guest. Returns their
    /// number.
    fn copy_to_guest(&self, count: usize, guest: &IoBuffers) -> io::Result<usize> {
        let completed = self.transfer.completed(count);
        let start = self.transfer.skipped();
        let end = start.saturating_add(completed);
        let content = self.buffer.blocks.as_bytes().get(start..end);
        let copied = guest.fill_from(content.unwrap_or_default(), &mut []);
        copied.map_err(io::Error::other)?;
        Ok(completed)
    }

    /// Changes the part of the block that belongs to the request, after a read of `count` bytes. If
    /// the file ends within the block, the rest contains zeros.
    fn change_block(&mut self, count: usize) {
        let (size, skipped) = (self.transfer.size(), self.transfer.skipped());
        let blocks = self.buffer.blocks.as_mut_bytes();
        let Some((block, changed)) = blocks.split_at_mut_checked(size) else {
            return;
        };
        if let Some(missing) = block.get_mut(count..) {
            missing.fill(0);
        }
        let places = block.iter_mut().skip(skipped).take(self.transfer.wanted());
        for (place, byte) in places.zip(changed) {
            *place = *byte;
        }
    }

    /// Returns the blocks for a system call.
    fn blocks(&mut self) -> &mut [u8] {
        let blocks = self.buffer.blocks.as_mut_bytes();
        // A transfer never exceeds the capacity.
        blocks.get_mut(..self.transfer.size()).unwrap_or_default()
    }

    /// Returns the flags of a write.
    fn flags(&self) -> ReadWriteFlags {
        if self.is_durable {
            ReadWriteFlags::DSYNC
        } else {
            ReadWriteFlags::empty()
        }
    }
}
