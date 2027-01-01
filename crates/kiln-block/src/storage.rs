//! A disk and its `io_uring` instances.

use std::io;
use std::os::fd::BorrowedFd;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kiln_overlay::MAX_STEPS;
use kiln_units::ByteSize;

use crate::disk::Disk;
use crate::disk_file::DiskFile;
use crate::joint_flushes::SharedFlushes;
use crate::memory_files::{self, Executor};
use crate::ring::Operation;
use crate::spare_queues::SpareQueues;
use crate::system;
use crate::system::rings::{MAX_HINTS, RingSupply};
use crate::system_calls::is_temporary;
use crate::{DiskError, IoMethod, QUEUE_SIZE};

/// The maximum size of a write that the worker executes itself. A larger write takes longer than
/// the switch to a thread of the kernel.
const MAX_SMALL_WRITE: ByteSize = ByteSize::from_kib(32);

/// The maximum time for a sync that a session has left in flight, if a paused guest waits for it.
const MAX_SYNC_WAIT: Duration = Duration::from_secs(5);

/// A disk with its rings, which have the same lifetime.
///
/// The disk is locked while its file is open, and a ring keeps the file open. Linux destroys a ring
/// some time after its close, possibly after the end of the process, and the next user would find
/// the disk locked. This type therefore releases the lock explicitly, unless requests are in
/// flight, which need it. A sync does not: it changes nothing that another user could read.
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
    /// The flushes, if the disk has no overlay.
    pub(crate) flushes: Arc<SharedFlushes>,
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
        let (queue_size, hint_count) = match disk.overlay() {
            Some(_) => (QUEUE_SIZE.saturating_add(MAX_STEPS), MAX_HINTS),
            None => (QUEUE_SIZE, 0),
        };
        let files: Vec<_> = disk.served_files().collect();
        let queues = (0..queue_count).map(|_| match method {
            IoMethod::IoUring | IoMethod::SynchronousWrites => {
                let count = queue_size.saturating_add(hint_count);
                rings.create(&files, count).map(Some)
            }
            IoMethod::Synchronous => Ok(None),
        });
        let queues: io::Result<_> = queues.collect();
        let queues = queues.map_err(DiskError::IoUring)?;
        Ok(Self {
            are_in_memory: disk.served_files().map(system::is_in_memory).collect(),
            disk,
            method,
            rings,
            spare_queues: SpareQueues::new(queues),
            flushes: Arc::new(SharedFlushes::for_queues(queue_count)),
            queue_size,
        })
    }

    /// Creates the rings for a disk that replaces this one, with the same method and as many
    /// queues.
    pub(crate) fn successor(&self, disk: Disk) -> Result<Self, DiskError> {
        let queue_count = self.spare_queues.count();
        Self::new(disk, self.method, Arc::clone(&self.rings), queue_count)
    }

    /// Waits for the sync that the previous session has left in flight, if there is one. The device
    /// must be at rest. This is necessary before another disk uses the same overlay, because only
    /// the rings of this one receive the result.
    ///
    /// # Errors
    ///
    /// Fails if the storage takes longer than [`MAX_SYNC_WAIT`].
    pub(crate) fn finish_earlier_sync(&self) -> Result<(), DiskError> {
        let Some(overlay) = self.disk.overlay() else {
            return Ok(());
        };
        let started = Instant::now();
        let deadline = started.checked_add(MAX_SYNC_WAIT).unwrap_or(started);
        if let Some(result) = self.spare_queues.finish_earlier_sync(deadline) {
            // A temporary error is not one of the storage, and the next commit begins with a sync.
            let failure = result.err().filter(|error| !is_temporary(error));
            overlay.end_earlier_sync(failure.is_none());
        }
        if overlay.has_earlier_sync() {
            return Err(DiskError::Busy);
        }
        Ok(())
    }

    /// Returns a file of the disk.
    pub(crate) fn file(&self, file: DiskFile) -> Option<BorrowedFd<'_>> {
        self.disk.served_files().nth(file.index())
    }

    /// Returns whether a file is in the memory of the host.
    pub(crate) fn is_in_memory(&self, file: DiskFile) -> bool {
        self.are_in_memory.get(file.index()) == Some(&true)
    }

    /// Returns the executor of an operation.
    pub(crate) fn executor_of(&self, operation: &Operation<'_>) -> Executor {
        match self.method {
            IoMethod::Synchronous => Executor::Worker,
            _ if self.is_in_memory(operation.file()) => memory_files::executor_of(operation),
            IoMethod::SynchronousWrites if is_small_write(operation) => Executor::WorkerWhileFast,
            _ => Executor::Kernel,
        }
    }
}

/// Returns whether an operation is a write that normally only copies a few pages to the page cache.
fn is_small_write(operation: &Operation<'_>) -> bool {
    match operation {
        Operation::Write { buffers, .. } => buffers.size() <= MAX_SMALL_WRITE,
        _ => false,
    }
}

impl Drop for Storage {
    fn drop(&mut self) {
        // The rings return only when no request is in flight, except a sync.
        if !self.spare_queues.are_complete() {
            self.disk.keep_from_others();
        } else if let Err(error) = self.disk.release() {
            log::warn!("disk {} stays locked for a while: {error}", self.disk.id());
        }
    }
}

#[cfg(test)]
mod tests {
    use kiln_image::{Image, ImageAccess, ImageError};
    use kiln_test_files::TestDirectory;

    use super::*;

    #[test]
    fn a_disk_stays_locked_only_while_requests_are_in_flight() {
        let directory = TestDirectory::new("storage");
        let path = directory.join("image");
        std::fs::write(&path, [0; 512]).unwrap();
        let open = || Image::open(&path, ImageAccess::ReadWrite);
        for has_requests in [false, true] {
            let disk = Disk::from_image(open().unwrap(), "disk0").unwrap();
            let rings = Arc::new(RingSupply::until_confinement());
            let storage = Storage::new(disk, IoMethod::Synchronous, rings, 2).unwrap();
            // The kernel keeps a file open while it executes requests to it.
            let kept = storage.disk.served_files().next().unwrap();
            let kept = kept.try_clone_to_owned().unwrap();
            // The rings of a queue do not return before its requests have ended.
            let rings = has_requests.then(|| storage.spare_queues.take().unwrap());
            drop(storage);
            let is_locked = matches!(open(), Err(ImageError::InUse));
            assert_eq!(is_locked, has_requests);
            drop((kept, rings));
        }
    }

    /// The kernel keeps only the files of a disk open while it executes requests to it, but not the
    /// claim of a block device. A process that another test creates could keep the claim for a
    /// moment.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "needs root"]
    fn a_block_device_stays_claimed_only_while_requests_are_in_flight() {
        kiln_test_process::in_own_process(|| {
            use std::os::unix::fs::OpenOptionsExt;
            use std::path::Path;
            use std::process::Command;

            let directory = TestDirectory::new("claimed-storage");
            let path = directory.join("image");
            std::fs::write(&path, vec![0; 1 << 20]).unwrap();
            let attached = Command::new("losetup")
                .args(["--find", "--show"])
                .arg(&path)
                .output()
                .unwrap();
            assert!(attached.status.success(), "{attached:?}");
            let device = String::from_utf8(attached.stdout).unwrap();
            let device = Path::new(device.trim());
            let claim = || {
                let mut options = std::fs::File::options();
                options.read(true).custom_flags(libc::O_EXCL).open(device)
            };
            let are_claimed = [false, true].map(|has_requests| {
                let image = Image::open(device, ImageAccess::ReadWrite).unwrap();
                let disk = Disk::from_image(image, "disk0").unwrap();
                let rings = Arc::new(RingSupply::until_confinement());
                let storage = Storage::new(disk, IoMethod::Synchronous, rings, 1).unwrap();
                claim().unwrap_err();
                let _rings = has_requests.then(|| storage.spare_queues.take().unwrap());
                drop(storage);
                claim().is_err()
            });
            // The kernel detaches the device when the process closes its last file.
            let detached = Command::new("losetup").arg("--detach").arg(device).status();
            assert!(detached.unwrap().success());
            assert_eq!(are_claimed, [false, true]);
        });
    }
}
