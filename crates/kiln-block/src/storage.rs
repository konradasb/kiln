//! A disk and its `io_uring` instances.

use std::io;
use std::os::fd::BorrowedFd;
use std::sync::Arc;

use kiln_overlay::MAX_STEPS;
use kiln_units::ByteSize;

use crate::disk::Disk;
use crate::disk_ring::DiskFile;
use crate::memory_files::{self, Executor, is_in_memory};
use crate::ring::Operation;
use crate::ring_supply::RingSupply;
use crate::spare_queues::SpareQueues;
use crate::{DiskError, IoMethod, QUEUE_SIZE};

/// The maximum size of a write that the worker executes itself. A larger write takes longer than the
/// switch to a thread of the kernel.
const MAX_SMALL_WRITE: ByteSize = ByteSize::from_kib(32);

/// A disk with its rings, which have the same lifetime.
///
/// The disk is locked while its file is open, and a ring keeps the file open. Linux destroys a ring
/// some time after its close, possibly after the end of the process, and the next user would find
/// the disk locked. This type therefore releases the lock explicitly, unless requests are in
/// flight, which need it.
#[derive(Debug)]
pub(crate) struct Storage {
    /// The disk.
    pub(crate) disk: Disk,
    /// The method for requests to the kernel.
    pub(crate) method: IoMethod,
    /// The source of rings for the successor of this disk.
    pub(crate) rings: Arc<RingSupply>,
    /// The rings, while no driver uses the disk.
    pub(crate) spare_queues: SpareQueues,
    /// The number of requests in flight that the rings of one queue allow.
    pub(crate) queue_size: u16,
    /// Whether each of the served files is in the memory of the host.
    are_in_memory: Vec<bool>,
}

impl Storage {
    /// Creates the rings for a disk with `queue_count` queues, if `method` requires them. If the
    /// supply has no rings any more, the disk uses synchronous system calls.
    pub(crate) fn new(
        disk: Disk,
        method: IoMethod,
        rings: Arc<RingSupply>,
        queue_count: usize,
    ) -> Result<Self, DiskError> {
        let method = if rings.has_rings() {
            method
        } else {
            IoMethod::Synchronous
        };
        // The guest can have as many requests in flight as its queue has entries. The task of any
        // queue can execute a commit, whose steps need additional slots.
        let queue_size = match disk.overlay() {
            Some(_) => QUEUE_SIZE.saturating_add(MAX_STEPS),
            None => QUEUE_SIZE,
        };
        let files: Vec<_> = disk.served_files().collect();
        let queues = (0..queue_count).map(|_| match method {
            IoMethod::IoUring | IoMethod::SynchronousWrites => {
                rings.create(&files, queue_size).map(Some)
            }
            IoMethod::Synchronous => Ok(None),
        });
        let queues: io::Result<_> = queues.collect();
        let queues = queues.map_err(DiskError::IoUring)?;
        Ok(Self {
            are_in_memory: disk.served_files().map(is_in_memory).collect(),
            disk,
            method,
            rings,
            spare_queues: SpareQueues::new(queues),
            queue_size,
        })
    }

    /// Creates the rings for a disk that replaces this one, with the same method and as many queues.
    pub(crate) fn successor(&self, disk: Disk) -> Result<Self, DiskError> {
        let queue_count = self.spare_queues.count();
        Self::new(disk, self.method, Arc::clone(&self.rings), queue_count)
    }

    /// Returns a file of the disk.
    pub(crate) fn file(&self, file: DiskFile) -> Option<BorrowedFd<'_>> {
        self.disk.served_files().nth(file.index())
    }

    /// Returns the executor of an operation.
    pub(crate) fn executor_of(&self, operation: &Operation<'_>) -> Executor {
        let is_in_memory = self.are_in_memory.get(operation.file().index());
        match self.method {
            IoMethod::Synchronous => Executor::Worker,
            _ if is_in_memory == Some(&true) => memory_files::executor_of(operation),
            IoMethod::SynchronousWrites if is_small_write(operation) => Executor::WorkerWhileFast,
            _ => Executor::Kernel,
        }
    }
}

/// Returns whether an operation is a write that normally only copies a few pages to the page cache.
fn is_small_write(operation: &Operation<'_>) -> bool {
    match operation {
        Operation::Write {
            buffers,
            is_durable,
            ..
        } => !is_durable && buffers.size() <= MAX_SMALL_WRITE,
        _ => false,
    }
}

impl Drop for Storage {
    fn drop(&mut self) {
        // The rings return only when no request is in flight.
        if !self.spare_queues.are_complete() {
            self.disk.keep_from_others();
        } else if let Err(error) = self.disk.release() {
            log::warn!("disk {} stays locked for a while: {error}", self.disk.id());
        }
    }
}
